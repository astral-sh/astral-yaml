use super::ResolvedScalar;
use super::input::{Entry, Input, Kind as NodeKind, Node, Parsed, Scalar, ScalarOf};
use crate::tagged::is_core_tag;
use crate::with::yaml_tag;
use crate::{AttachedComment, CommentPlacement, Error, commented, spanned, tagged, value};
use astral_yaml::keys;
use astral_yaml::schema::{self, ScalarType};
use astral_yaml::{Budget, NodeId, ParseOptions, ScalarStyle, Span, Stream};
use serde::de::{
    self, Deserialize, DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};
use std::borrow::Cow;

mod streaming;

pub use streaming::{documents, documents_with_options};

type Result<T> = std::result::Result<T, Error>;

const DEFAULT_WORK_LIMIT: usize = 1_000_000;

/// Deserialize `source` as a YAML 1.2 document using the core schema.
///
/// A stream with no documents, such as an empty or comment-only input,
/// deserializes as null.
///
/// Plain and quoted scalars can borrow from the source when they need no escape
/// decoding or line folding.
///
/// Node visits and comment processing share a default budget of 1,000,000 units.
/// Expanded scalar text, enum names, and mapping key tags share a 64 MiB limit.
/// Nesting is limited to 64 levels, counting the root. Newtypes and non-null
/// options can add levels even when they wrap a scalar.
///
/// Use [`crate::Value`] or [`crate::Tagged`] to capture application tags, or
/// [`crate::with::yaml_tag`] to interpret local tags as enum variant names.
/// Core tags must match the destination type, although integer tags also allow
/// floating-point destinations. Strings, characters, scalar bytes, and enum names
/// accept untagged scalar text, but require a string tag when explicitly tagged.
///
/// The [parser](astral_yaml::parse) checks numeric limits even for fields
/// that `T` ignores or deserializes as strings.
///
/// Deserialization starts before parsing finishes. A syntax error anywhere
/// in the stream takes precedence over a deserialization error. To validate
/// all input before invoking `T`, call [`astral_yaml::parse`] and [`from_stream`].
///
/// # Errors
/// Returns an error if `source` is invalid YAML, contains more than one
/// document, cannot be deserialized as `T`, or exceeds a resource limit.
pub fn from_str<'de, T: Deserialize<'de>>(source: &'de str) -> Result<T> {
    from_str_with_options(source, ParseOptions::default())
}

/// Like [`from_str`], with the given parser options.
///
/// [`ParseOptions::max_nodes`] applies separately to parsing and deserialization.
/// The example below has three nodes but takes four visits because Serde reads
/// the alias target twice. Serde's depth and byte limits are fixed.
///
/// To set the work budget independently, parse first and call
/// [`from_stream_with_work_budget`].
///
/// ```
/// use astral_yaml_serde::{ParseOptions, from_str_with_options};
///
/// let options = ParseOptions { max_nodes: 4, ..ParseOptions::default() };
/// let ports: Vec<u16> = from_str_with_options("[&port 80, *port]", options)?;
/// assert_eq!(ports, [80, 80]);
/// # Ok::<(), astral_yaml_serde::Error>(())
/// ```
///
/// # Errors
/// Returns the same kinds of errors as [`from_str`], or an error if the
/// parser options are invalid.
pub fn from_str_with_options<'de, T: Deserialize<'de>>(
    source: &'de str,
    options: ParseOptions,
) -> Result<T> {
    streaming::single(source, options).map_err(|error| error.with_source(source))
}

/// Deserialize a single value from a parsed stream.
/// A stream with no documents deserializes as null.
///
/// Uses the default work limit regardless of the options used to parse `stream`.
///
/// # Errors
/// Returns an error if the stream contains more than one document,
/// the value cannot be deserialized as `T`, or a resource limit is exceeded.
pub fn from_stream<'de, T: Deserialize<'de>>(stream: &Stream<'de>) -> Result<T> {
    from_stream_with_work_budget(stream, &Budget::new(DEFAULT_WORK_LIMIT))
}

/// Like [`from_stream`], charging work to `budget` as in
/// [`from_document_with_work_budget`].
///
/// # Errors
/// Returns the same kinds of errors as [`from_stream`].
pub fn from_stream_with_work_budget<'de, T: Deserialize<'de>>(
    stream: &Stream<'de>,
    budget: &Budget,
) -> Result<T> {
    match stream.documents() {
        [] => T::deserialize(value::Value::Null.deserializer(Some(budget)))
            .map_err(|error| error.located(stream.span())),
        [_] => return from_document_with_work_budget(stream, 0, budget),
        _ => Err(Error::at("expected at most one document", stream.span())),
    }
    .map_err(|error| error.with_source(stream.source()))
}

/// Deserialize the document at zero-based `index` in `stream`.
///
/// Uses the default work limit regardless of the options used to parse `stream`.
///
/// # Errors
/// Returns an error if `index` is out of bounds, the value cannot be deserialized
/// as `T`, or a resource limit is exceeded.
pub fn from_document<'de, T: Deserialize<'de>>(stream: &Stream<'de>, index: usize) -> Result<T> {
    from_document_with_work_budget(stream, index, &Budget::new(DEFAULT_WORK_LIMIT))
}

/// Like [`from_document`], charging work to `budget`.
///
/// Reuse `budget` to share an allowance across calls. Work depends on the
/// destination type and can change between releases. Charges made before
/// an error remain in effect.
///
/// # Errors
/// Returns the same kinds of errors as [`from_document`].
pub fn from_document_with_work_budget<'de, T: Deserialize<'de>>(
    stream: &Stream<'de>,
    index: usize,
    budget: &Budget,
) -> Result<T> {
    let doc = stream.documents().get(index).ok_or_else(|| {
        Error::at("document index out of bounds", stream.span()).with_source(stream.source())
    })?;

    Context::new(Parsed::new(stream, index), budget, &scalar_budget())
        .deserialize(doc.root)
        .map_err(|error| error.with_source(stream.source()))
}

/// Scalar IDs interpreted as enum payloads when reading a proposed edit.
#[cfg(feature = "editable")]
#[derive(Default)]
pub(crate) struct BufferedVariants(std::cell::RefCell<std::collections::HashSet<NodeId>>);

#[cfg(feature = "editable")]
impl BufferedVariants {
    pub(crate) fn contains(&self, id: NodeId) -> bool {
        self.0.borrow().contains(&id)
    }
}

#[cfg(feature = "editable")]
pub(crate) fn read_edit<T: de::DeserializeOwned>(
    stream: &Stream<'_>,
    buffered: Option<&BufferedVariants>,
) -> Result<T> {
    let budget = Budget::new(DEFAULT_WORK_LIMIT);
    let scalar_budget = scalar_budget();
    let context = Context {
        buffered,
        ..Context::new(Parsed::new(stream, 0), &budget, &scalar_budget)
    };
    context
        .deserialize(stream.documents()[0].root)
        .map_err(|error| error.with_source(stream.source()))
}

#[cfg(feature = "editable")]
impl<'de> crate::syntax::ValueRef<'de> {
    pub(crate) fn deserialize<T: Deserialize<'de>>(self) -> Result<T> {
        Context::new(self, &Budget::new(DEFAULT_WORK_LIMIT), &scalar_budget())
            .deserialize(self.root())
    }
}

// Shared by expanded scalar text, enum names, and tags used as mapping keys.
fn scalar_budget() -> Budget {
    Budget::new(64 * 1024 * 1024)
}

struct Context<'budget, I> {
    #[cfg(feature = "editable")]
    buffered: Option<&'budget BufferedVariants>,
    input: I,
    budget: &'budget Budget,
    scalar_budget: &'budget Budget,
}

impl<'budget, I> Context<'budget, I> {
    fn new(input: I, budget: &'budget Budget, scalar_budget: &'budget Budget) -> Self {
        Self {
            input,
            budget,
            scalar_budget,
            #[cfg(feature = "editable")]
            buffered: None,
        }
    }

    fn deserialize<'de, T: Deserialize<'de>>(&self, id: NodeId) -> Result<T>
    where
        I: Input<'de>,
    {
        let de = self.deserializer(id, 0);
        T::deserialize(de).map_err(|error| root_error(de.locate(error)))
    }

    fn deserializer(&self, id: NodeId, depth: usize) -> Deserializer<&Self> {
        Deserializer {
            context: self,
            id,
            depth,
            tag_state: TagState::Unconsumed,
            yaml_tag: false,
        }
    }
}

fn root_error(mut error: Error) -> Error {
    error.path.get_or_insert_with(|| "$".to_owned());
    error
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TagState {
    Unconsumed,
    // Core tags still determine the payload's type after capture.
    ConsumedCore,
    // An explicit application tag gives the scalar its type regardless of style.
    ConsumedApplication,
    // Serde buffers a local enum tag as a mapping with an implicitly typed payload.
    BufferedVariant,
}

#[derive(Clone, Copy)]
struct Deserializer<C> {
    context: C,
    id: NodeId,
    depth: usize,
    tag_state: TagState,
    // Enable local tags as enum names for this value only.
    yaml_tag: bool,
}

impl<'input, 'de: 'input, I: Input<'de>> Deserializer<&'input Context<'input, I>> {
    #[inline]
    fn raw_node(self) -> Result<I::Node<'input>> {
        let node = self.context.input.node(self.id)?;
        super::charge_visit(self.depth, Some(self.context.budget))
            .map_err(|error| error.located(node.span()))?;

        if let NodeKind::Scalar(scalar) = node.kind() {
            self.context
                .scalar_budget
                .try_charge(scalar.value().len())
                .ok_or_else(|| Error::at("expanded scalar byte limit exceeded", node.span()))?;
        }

        Ok(node)
    }

    #[inline]
    fn node(mut self) -> Result<I::Node<'input>> {
        loop {
            let node = self.raw_node()?;
            let NodeKind::Alias { target } = node.kind() else {
                return Ok(node);
            };
            self.id = target;
            self.depth += 1;
        }
    }

    fn child(self, id: NodeId) -> Self {
        self.context.deserializer(id, self.depth + 1)
    }

    fn locate(self, error: Error) -> Error {
        if error.location.is_none() {
            return error.located(self.context.input.node(self.id).ok().and_then(Node::span));
        }
        error
    }

    fn deserialize_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self).map_err(|error| self.locate(error))
    }

    fn tagged<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let node = self.node()?;
        let tag = node
            .tag()
            .filter(|_| self.tag_state == TagState::Unconsumed)
            .ok_or_else(|| Error::at("expected an explicit YAML tag", node.span()))?;

        visitor.visit_enum(Enumeration {
            de: self,
            variant: tag,
            value: if is_core_tag(tag) {
                VariantValue::CoreTag
            } else {
                VariantValue::ApplicationTag(None)
            },
        })
    }

    fn tagged_mapping<V: Visitor<'de>>(
        self,
        node: I::Node<'input>,
        variant: &'input str,
        visitor: V,
    ) -> Result<V::Value> {
        #[cfg(feature = "editable")]
        if let Some(variants) = self.context.buffered
            && matches!(node.kind(), NodeKind::Scalar(_))
        {
            // visit_any has already followed aliases to the target.
            variants.0.borrow_mut().insert(self.id);
        }

        // Serde's untagged-enum buffer accepts maps but rejects enum input.
        // Keep this conversion confined to the explicitly opted-in node.
        let payload = Self {
            tag_state: TagState::BufferedVariant,
            yaml_tag: false,
            ..self
        };
        TagMapping::new(variant, payload, self.context.scalar_budget)
            .visit(visitor)
            .map_err(|error| error.located(node.span()))
    }

    fn comments<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        let mut comments = self.context.input.comments(self.id, self.context.budget)?;
        self.context
            .budget
            .try_charge(comments.len())
            .ok_or_else(|| {
                Error::at(
                    "deserialization resource limit exceeded",
                    self.context.input.node(self.id).ok().and_then(Node::span),
                )
            })?;

        comments.sort_unstable_by_key(|comment| comment.comment.span.start());
        let records = comments.iter().map(|comment| {
            de::value::SeqAccessDeserializer::new(CommentAccess { comment, index: 0 })
        });

        seed.deserialize(de::value::SeqDeserializer::new(records))
    }

    fn scalar(self, expected: ScalarType) -> Result<(ScalarOf<'input, 'de, I>, ScalarType)> {
        self.scalar_node(self.node()?, expected)
    }

    fn scalar_node(
        self,
        node: I::Node<'input>,
        expected: ScalarType,
    ) -> Result<(ScalarOf<'input, 'de, I>, ScalarType)> {
        self.reject_tag(node)?;
        let (scalar, kind) = self.scalar_value(node)?;

        // An explicit core tag constrains the destination. Untagged scalars
        // can also be read as text, and floats accept integer inputs.
        if matches!(
            self.tag_state,
            TagState::Unconsumed | TagState::ConsumedCore
        ) && node.tag().is_some_and(|tag| tag != "!")
            && kind != expected
            && !(expected == ScalarType::Float && kind == ScalarType::Int)
        {
            return Err(Error::at("tag does not match requested type", node.span()));
        }
        Ok((scalar, kind))
    }

    fn reject_tag(self, node: I::Node<'input>) -> Result<()> {
        if self.tag_state == TagState::Unconsumed && node.tag().is_some_and(|tag| !is_core_tag(tag))
        {
            return Err(Error::at(
                "non-core YAML tags require Tagged<T> or with::yaml_tag",
                node.span(),
            ));
        }

        Ok(())
    }

    fn enum_tag(self, node: I::Node<'input>) -> Option<&'input str> {
        node.tag()
            .filter(|_| self.yaml_tag && self.tag_state == TagState::Unconsumed)
            .and_then(yaml_tag::local_name)
    }

    #[inline]
    fn scalar_value(self, node: I::Node<'input>) -> Result<(ScalarOf<'input, 'de, I>, ScalarType)> {
        let NodeKind::Scalar(s) = node.kind() else {
            return Err(Error::at("expected a scalar", node.span()));
        };

        let kind = match self.tag_state {
            TagState::Unconsumed | TagState::ConsumedCore => s.resolved_type(),
            TagState::ConsumedApplication => schema::classify(s.value()),
            TagState::BufferedVariant if s.style() == ScalarStyle::Plain => {
                schema::classify(s.value())
            }
            TagState::BufferedVariant => ScalarType::String,
        };
        Ok((s, kind))
    }

    #[inline]
    fn text<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let node = self.node()?;
        // Untagged scalars can always be read as text, regardless of their
        // implicit type. Only an explicit tag can constrain the destination.
        if node.tag().is_none()
            && let NodeKind::Scalar(scalar) = node.kind()
        {
            return Self::visit_text(scalar, visitor);
        }
        let (scalar, _) = self.scalar_node(node, ScalarType::String)?;
        Self::visit_text(scalar, visitor)
    }

    fn visit_text<V: Visitor<'de>>(
        scalar: ScalarOf<'input, 'de, I>,
        visitor: V,
    ) -> Result<V::Value> {
        match scalar.borrowed() {
            Some(text) => visitor.visit_borrowed_str(text),
            None => visitor.visit_str(scalar.value()),
        }
    }

    fn resolved(self, expected: ScalarType) -> Result<ResolvedScalar<'input>> {
        let (scalar, kind) = self.scalar(expected)?;
        Ok(ResolvedScalar::new(scalar.value(), kind, scalar.span()))
    }

    fn map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.map_node(self.node()?, visitor)
    }

    fn map_node<V: Visitor<'de>>(self, node: I::Node<'input>, visitor: V) -> Result<V::Value> {
        self.reject_tag(node)?;
        let NodeKind::Mapping { entries, .. } = node.kind() else {
            return Err(Error::at("expected a mapping", node.span()));
        };

        if !I::UNIQUE_KEYS {
            keys::check_draft(&self, entries)
                .map_err(|(index, error)| error.in_path(format_args!(".key_at({index})")))?;
        }

        super::mapping::visit(self, entries, visitor).map_err(|error| error.located(node.span()))
    }

    fn seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.seq_node(self.node()?, visitor)
    }

    fn seq_node<V: Visitor<'de>>(self, node: I::Node<'input>, visitor: V) -> Result<V::Value> {
        self.reject_tag(node)?;
        let NodeKind::Sequence { items, .. } = node.kind() else {
            return Err(Error::at("expected a sequence", node.span()));
        };

        let mut access = Sequence {
            de: self,
            items,
            index: 0,
        };

        let result = visitor
            .visit_seq(&mut access)
            .map_err(|error: Error| error.located(node.span()))?;
        if access.index != items.len() {
            return Err(Error::at("sequence was not fully consumed", node.span()));
        }

        Ok(result)
    }

    fn visit_number<V: Visitor<'de>>(
        s: ScalarOf<'input, 'de, I>,
        kind: ScalarType,
        visitor: V,
    ) -> Result<V::Value> {
        let resolved = ResolvedScalar::new(s.value(), kind, s.span());
        if kind == ScalarType::Float {
            return visitor.visit_f64(resolved.float64()?);
        }

        super::visit_integer(resolved.parsed_integer()?, visitor)
    }

    fn visit_any<const CAPTURE_TAGS: bool, V: Visitor<'de>>(
        self,
        visitor: V,
        visit_number: impl FnOnce(ScalarOf<'input, 'de, I>, ScalarType, V) -> Result<V::Value>,
    ) -> Result<V::Value> {
        let node = self.raw_node()?;

        if node.tag().is_none()
            && let NodeKind::Scalar(scalar) = node.kind()
            && scalar.resolved_type() == ScalarType::String
        {
            return Self::visit_text(scalar, visitor);
        }

        if CAPTURE_TAGS
            && self.tag_state == TagState::Unconsumed
            && let Some(tag) = node.tag().filter(|tag| !is_core_tag(tag))
        {
            let scalar_text = match node.kind() {
                NodeKind::Scalar(scalar) => Some(scalar.value()),
                _ => None,
            };
            return visitor.visit_enum(Enumeration {
                de: self,
                variant: tag,
                value: VariantValue::ApplicationTag(scalar_text),
            });
        }

        if let Some(variant) = self.enum_tag(node) {
            return self.tagged_mapping(node, variant, visitor);
        }

        self.reject_tag(node)?;

        match node.kind() {
            NodeKind::Sequence { .. } => self.seq_node(node, visitor),
            NodeKind::Mapping { .. } => self.map_node(node, visitor),
            NodeKind::Scalar(s) if self.tag_state == TagState::ConsumedApplication => {
                // Without a requested type, preserve the application's decoded text.
                Self::visit_text(s, visitor)
            }
            NodeKind::Scalar(_) => {
                let (s, kind) = self.scalar_value(node)?;

                match kind {
                    ScalarType::Null => visitor.visit_unit(),
                    ScalarType::Bool => {
                        visitor.visit_bool(matches!(s.value(), "true" | "True" | "TRUE"))
                    }
                    ScalarType::String => Self::visit_text(s, visitor),
                    ScalarType::Int | ScalarType::Float => visit_number(s, kind, visitor),
                }
            }
            NodeKind::Alias { target, .. } => Self {
                id: target,
                depth: self.depth + 1,
                ..self
            }
            .visit_any::<CAPTURE_TAGS, _>(visitor, visit_number),
        }
    }
}

// Draft mappings can change between the initial parse and commit. Core compares
// their keys using the same nodes and resource limits as a draft read.
impl<'input, 'de: 'input, E: Entry + 'input, I: Input<'de, Entry = E>> keys::Input<'input, E>
    for Deserializer<&'input Context<'input, I>>
{
    type Error = Error;

    fn node(&self, id: NodeId, depth: usize) -> Result<keys::View<'input, E>> {
        let node = Self {
            id,
            depth: self.depth + 1 + depth,
            ..*self
        }
        .raw_node()?;
        let tag = node.tag();
        if let Some(tag) = tag {
            self.context
                .scalar_budget
                .try_charge(tag.len())
                .ok_or_else(|| Error::at("expanded key tag byte limit exceeded", node.span()))?;
        }
        let kind = match node.kind() {
            NodeKind::Scalar(scalar) => NodeKind::Scalar((scalar.value(), scalar.resolved_type())),
            NodeKind::Alias { target } => NodeKind::Alias { target },
            NodeKind::Sequence { items } => NodeKind::Sequence { items },
            NodeKind::Mapping { entries } => NodeKind::Mapping { entries },
        };
        Ok(keys::View { tag, kind })
    }

    fn span(&self, id: NodeId) -> Result<Option<Span>> {
        Ok(self.context.input.node(id)?.span())
    }

    fn error(&self, id: NodeId, failure: keys::Failure) -> Error {
        Self { id, ..*self }.locate(Error::new(failure.message()))
    }
}

macro_rules! integer_methods {
    ($($method:ident => $visit:ident : $ty:ty),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
                let number = self.resolved(ScalarType::Int)?.integer(<$ty>::from_str_radix)?;
                visitor.$visit(number)
            }
        )*
    };
}

impl<'input, 'de: 'input, I: Input<'de>> de::Deserializer<'de>
    for Deserializer<&'input Context<'input, I>>
{
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.visit_any::<false, _>(visitor, Self::visit_number)
    }

    integer_methods! {
        deserialize_i8 => visit_i8: i8,
        deserialize_i16 => visit_i16: i16,
        deserialize_i32 => visit_i32: i32,
        deserialize_i64 => visit_i64: i64,
        deserialize_i128 => visit_i128: i128,
        deserialize_u8 => visit_u8: u8,
        deserialize_u16 => visit_u16: u16,
        deserialize_u32 => visit_u32: u32,
        deserialize_u64 => visit_u64: u64,
        deserialize_u128 => visit_u128: u128,
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_f32(self.resolved(ScalarType::Float)?.float32()?)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_f64(self.resolved(ScalarType::Float)?.float64()?)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_bool(self.resolved(ScalarType::Bool)?.boolean()?)
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.text(visitor)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.text(visitor)
    }

    fn deserialize_char<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let (s, _) = self.scalar(ScalarType::String)?;
        let mut chars = s.value().chars();

        match (chars.next(), chars.next()) {
            (Some(c), None) => visitor.visit_char(c),
            _ => Err(Error::at("expected one character", s.span())),
        }
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let node = self.node()?;
        if matches!(node.kind(), NodeKind::Sequence { .. }) {
            return self.seq_node(node, visitor);
        }

        let (s, _) = self.scalar_node(node, ScalarType::String)?;

        match s.borrowed() {
            Some(text) => visitor.visit_borrowed_bytes(text.as_bytes()),
            None => visitor.visit_bytes(s.value().as_bytes()),
        }
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let node = self.node()?;
        // Preserve application tags for the inner deserializer.
        // Core tags retain their normal resolution, including !!null as None.
        let application_tag = self.tag_state == TagState::Unconsumed
            && node.tag().is_some_and(|tag| !is_core_tag(tag));
        if !application_tag
            && matches!(node.kind(), NodeKind::Scalar(_))
            && self.scalar_value(node)?.1 == ScalarType::Null
        {
            visitor.visit_none()
        } else {
            visitor.visit_some(Self {
                depth: self.depth + 1,
                ..self
            })
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.resolved(ScalarType::Null)?.unit()?;

        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value> {
        if name == spanned::NAME || name == commented::NAME {
            let span = self.raw_node()?.span();
            let metadata = Metadata::new(name, span)?;
            let payload = Self {
                depth: self.depth + 1,
                ..self
            };
            return metadata
                .visit(payload, visitor)
                .map_err(|error| error.located(span));
        }

        if name == tagged::NAME {
            return self.tagged(visitor);
        }

        if name == value::NAME {
            return self.visit_any::<true, _>(visitor, Self::visit_number);
        }

        self.node()?;
        visitor.visit_newtype_struct(Self {
            depth: self.depth + 1,
            yaml_tag: self.yaml_tag || name == yaml_tag::NAME,
            ..self
        })
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.seq(visitor)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value> {
        self.seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.map(visitor)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        let node = self.node()?;
        if let Some(tag) = self.enum_tag(node) {
            return visitor.visit_enum(Enumeration {
                de: self,
                variant: tag,
                value: VariantValue::ApplicationTag(None),
            });
        }

        self.reject_tag(node)?;

        match node.kind() {
            NodeKind::Scalar(_) => {
                let (scalar, _) = self.scalar_node(node, ScalarType::String)?;
                visitor.visit_enum(Enumeration {
                    de: self,
                    variant: scalar.value(),
                    value: VariantValue::Unit,
                })
            }
            NodeKind::Mapping { entries, .. } if entries.len() == 1 => {
                let (key, value) = entries[0].ids();
                let (key, _) = self.child(key).scalar(ScalarType::String)?;
                visitor
                    .visit_enum(Enumeration {
                        de: self,
                        variant: key.value(),
                        value: VariantValue::Node(value),
                    })
                    .map_err(|error| {
                        error
                            .located(key.span())
                            .in_path(format_args!("[{:?}]", key.value()))
                    })
            }
            _ => Err(Error::at(
                "expected an enum name or a single-entry mapping",
                node.span(),
            )),
        }
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.text(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.visit_any::<false, _>(de::IgnoredAny, |_, _, ignored| Ok(ignored))?;
        visitor.visit_unit()
    }
}

struct MetadataAccess<D> {
    de: D,
    metadata: Metadata,
    index: usize,
}

#[derive(Clone, Copy)]
enum Metadata {
    Span(Span),
    Comments,
}

impl Metadata {
    fn new(name: &str, span: Option<Span>) -> Result<Self> {
        if name == spanned::NAME {
            Ok(Self::Span(span.ok_or_else(|| {
                Error::new("new node has no source span until the edit commits")
            })?))
        } else {
            Ok(Self::Comments)
        }
    }

    fn len(self) -> usize {
        match self {
            Self::Span(_) => 3,
            Self::Comments => 2,
        }
    }

    fn visit<'de, V: Visitor<'de>>(
        self,
        de: impl MetadataSource<'de>,
        visitor: V,
    ) -> Result<V::Value> {
        let mut access = MetadataAccess {
            de,
            metadata: self,
            index: 0,
        };
        let value = visitor.visit_seq(&mut access)?;
        if access.index != self.len() {
            return Err(Error::new("metadata value was not fully consumed"));
        }
        Ok(value)
    }
}

// The parser can determine a collection's end only after reading its value.
trait MetadataSource<'de> {
    fn value<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value>;
    fn comments<S: DeserializeSeed<'de>>(&self, seed: S) -> Result<S::Value>;
    fn end(&self, span: Span) -> usize {
        span.end()
    }
}

impl<'input, 'de: 'input, I: Input<'de>> MetadataSource<'de>
    for Deserializer<&'input Context<'input, I>>
{
    fn value<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value> {
        seed.deserialize(*self)
    }

    fn comments<S: DeserializeSeed<'de>>(&self, seed: S) -> Result<S::Value> {
        (*self).comments(seed)
    }
}

impl<'de, D: MetadataSource<'de>> SeqAccess<'de> for &mut MetadataAccess<D> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        // A visitor can catch a type error. The payload has still been
        // consumed and a streaming collection cannot be read a second time.
        if self.index == 0 {
            self.index += 1;
            return self.de.value(seed).map(Some);
        }

        let value = match (self.metadata, self.index) {
            (Metadata::Span(span), 1) => seed.deserialize(span.start().into_deserializer()),
            (Metadata::Span(span), 2) => seed.deserialize(self.de.end(span).into_deserializer()),
            (Metadata::Comments, 1) => self.de.comments(seed),
            _ => return Ok(None),
        }?;

        self.index += 1;
        Ok(Some(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.metadata.len() - self.index)
    }
}

struct CommentAccess<'input, 'de> {
    comment: &'input AttachedComment<'de>,
    index: usize,
}

impl<'de> SeqAccess<'de> for CommentAccess<'_, 'de> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        let value = match self.index {
            0 => seed.deserialize(self.comment.comment.span.start().into_deserializer()),
            1 => seed.deserialize(self.comment.comment.span.end().into_deserializer()),
            2 => seed.deserialize(de::value::BorrowedStrDeserializer::<Error>::new(
                self.comment.comment.text,
            )),
            3 => {
                let placement = match self.comment.placement {
                    CommentPlacement::Leading => 0u8,
                    CommentPlacement::Inline => 1,
                    CommentPlacement::Trailing => 2,
                    CommentPlacement::Detached => 3,
                };

                seed.deserialize(placement.into_deserializer())
            }
            _ => return Ok(None),
        }?;

        self.index += 1;
        Ok(Some(value))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(4 - self.index)
    }
}

struct Sequence<'input, I> {
    de: Deserializer<&'input Context<'input, I>>,
    items: &'input [NodeId],
    index: usize,
}

impl<'input, 'de: 'input, I: Input<'de>> SeqAccess<'de> for &mut Sequence<'input, I> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        let index = self.index;
        let Some(&id) = self.items.get(index) else {
            return Ok(None);
        };

        self.index += 1;
        self.de
            .child(id)
            .deserialize_seed(seed)
            .map(Some)
            .map_err(|error| error.in_path(format_args!("[{index}]")))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len() - self.index)
    }
}

impl<'input, 'de: 'input, I: Input<'de>> super::mapping::DeserializeEntry<'de, &'input I::Entry>
    for Deserializer<&'input Context<'input, I>>
{
    fn key<S: DeserializeSeed<'de>>(
        self,
        entry: &'input I::Entry,
        index: usize,
        seed: S,
    ) -> Result<S::Value> {
        self.child(entry.ids().0)
            .deserialize_seed(seed)
            .map_err(|error| error.in_path(format_args!(".key_at({index})")))
    }

    fn value<S: DeserializeSeed<'de>>(
        self,
        entry: &'input I::Entry,
        index: usize,
        seed: S,
    ) -> Result<S::Value> {
        let (key, value) = entry.ids();
        self.child(value).deserialize_seed(seed).map_err(|error| {
            if let Ok(node) = self.context.input.node(key)
                && let NodeKind::Scalar(scalar) = node.kind()
                && node.tag().is_none_or(is_core_tag)
                && scalar.resolved_type() == ScalarType::String
            {
                MappingKey::Name(Cow::Borrowed(scalar.value())).locate(error)
            } else {
                MappingKey::Index(index).locate(error)
            }
        })
    }
}

/// Keep only the part of a key needed to locate errors in its value.
enum MappingKey<'de> {
    Name(Cow<'de, str>),
    Index(usize),
}

impl MappingKey<'_> {
    fn locate(self, error: Error) -> Error {
        match self {
            Self::Name(name) => error.in_path(format_args!("[{name:?}]")),
            Self::Index(index) => error.in_path(format_args!(".value_at({index})")),
        }
    }
}

fn variant_name<'a>(
    name: &'a str,
    budget: &Budget,
) -> Result<de::value::StrDeserializer<'a, Error>> {
    budget
        .try_charge(name.len())
        .ok_or_else(|| Error::new("expanded scalar byte limit exceeded"))?;
    Ok(de::value::StrDeserializer::new(name))
}

/// Present a YAML tag and its payload as a single-entry mapping.
struct TagMapping<'a, D> {
    variant: Option<&'a str>,
    payload: Option<D>,
    budget: &'a Budget,
}

impl<'a, D> TagMapping<'a, D> {
    fn new(variant: &'a str, payload: D, budget: &'a Budget) -> Self {
        Self {
            variant: Some(variant),
            payload: Some(payload),
            budget,
        }
    }

    fn visit<'de, V: Visitor<'de>>(mut self, visitor: V) -> Result<V::Value>
    where
        D: de::Deserializer<'de, Error = Error>,
    {
        let value = visitor.visit_map(&mut self)?;
        if self.payload.is_some() {
            return Err(Error::new("tagged mapping was not fully consumed"));
        }
        Ok(value)
    }
}

impl<'de, D: de::Deserializer<'de, Error = Error>> MapAccess<'de> for TagMapping<'_, D> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        if let Some(variant) = self.variant {
            let key = seed.deserialize(variant_name(variant, self.budget)?)?;
            self.variant = None;
            Ok(Some(key))
        } else if self.payload.is_some() {
            Err(Error::new("mapping key has no value"))
        } else {
            Ok(None)
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        let payload = self
            .payload
            .take_if(|_| self.variant.is_none())
            .ok_or_else(|| Error::new("mapping value has no key"))?;
        seed.deserialize(payload)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(usize::from(self.payload.is_some()))
    }
}

struct Enumeration<'input, I> {
    de: Deserializer<&'input Context<'input, I>>,
    variant: &'input str,
    value: VariantValue<'input>,
}

enum VariantValue<'input> {
    Unit,
    Node(NodeId),
    CoreTag,
    ApplicationTag(Option<&'input str>),
}

impl<'input, 'de: 'input, I: Input<'de>> Enumeration<'input, I> {
    fn payload(&self) -> Result<Deserializer<&'input Context<'input, I>>> {
        match self.value {
            VariantValue::Unit => Err(Error::new("expected a variant payload")),
            VariantValue::Node(id) => Ok(self.de.child(id)),
            VariantValue::CoreTag | VariantValue::ApplicationTag(_) => {
                let tag_state = if matches!(self.value, VariantValue::CoreTag) {
                    TagState::ConsumedCore
                } else {
                    TagState::ConsumedApplication
                };

                // The tag and its payload belong to the same YAML node.
                Ok(Deserializer {
                    tag_state,
                    yaml_tag: false,
                    ..self.de
                })
            }
        }
    }
}

impl<'input, 'de: 'input, I: Input<'de>> EnumAccess<'de> for Enumeration<'input, I> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let name = match self.value {
            // Scalar names and mapping keys already charged their text.
            VariantValue::Unit | VariantValue::Node(_) => self.variant.into_deserializer(),
            VariantValue::CoreTag | VariantValue::ApplicationTag(_) => {
                variant_name(self.variant, self.de.context.scalar_budget)
                    .map_err(|error| self.de.locate(error))?
            }
        };
        let variant = seed.deserialize(name)?;
        Ok((variant, self))
    }
}

impl<'input, 'de: 'input, I: Input<'de>> VariantAccess<'de> for Enumeration<'input, I> {
    type Error = Error;

    fn unit_variant(self) -> Result<()> {
        if matches!(self.value, VariantValue::Unit) {
            Ok(())
        } else {
            <()>::deserialize(self.payload()?)
        }
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        // Application tags define their own scalar types. Keep the decoded text,
        // as we do for tagged scalars when checking mapping key identity.
        if let VariantValue::ApplicationTag(Some(text)) = self.value {
            return seed.deserialize(de::value::StrDeserializer::<Error>::new(text));
        }

        self.payload()?.deserialize_seed(seed)
    }

    fn tuple_variant<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value> {
        self.payload()?.seq(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.payload()?.map(visitor)
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, Context, Deserializer, Scalar, ScalarType, TagState, VariantValue};
    use serde::Deserialize;
    use serde::de::SeqAccess;

    #[test_case::test_case(8, true; "exact budget")]
    #[test_case::test_case(7, false; "tag exceeds budget")]
    fn tagged_aliases_charge_the_key_byte_budget(bytes: usize, accepted: bool) {
        let stream = astral_yaml::parse("[&a !shared x, {*a : 1}]").unwrap();
        let budget = Budget::new(100);
        let bytes_budget = Budget::new(bytes);
        let context = Context::new(super::Parsed::new(&stream, 0), &budget, &bytes_budget);
        let entries = stream
            .nodes()
            .iter()
            .find_map(|node| match &node.kind {
                astral_yaml::NodeKind::Mapping { entries, .. } => Some(entries.as_ref()),
                _ => None,
            })
            .unwrap();
        let result = astral_yaml::keys::check_draft(
            &context.deserializer(stream.documents()[0].root, 0),
            entries,
        );
        if accepted {
            result.unwrap();
            assert_eq!(context.scalar_budget.remaining(), 0);
        } else {
            let (_, error) = result.unwrap_err();
            assert_eq!(error.message, "expanded key tag byte limit exceeded");
            assert_eq!(
                error.location.unwrap().span.slice(stream.source()),
                Some("&a !shared x")
            );
        }
    }

    #[test_case::test_case(crate::spanned::NAME, 100 => true; "span")]
    #[test_case::test_case(crate::commented::NAME, 100 => true; "comments")]
    #[test_case::test_case(crate::tagged::NAME, 100 => true; "tag")]
    #[test_case::test_case(crate::with::yaml_tag::NAME, 100 => true; "yaml tag")]
    #[test_case::test_case("Transparent", 100 => true; "transparent wrapper")]
    #[test_case::test_case(crate::spanned::NAME, 1 => false; "span wrapper consumes the last visit")]
    fn ignoring_metadata_protocols_respects_the_visit_budget(
        name: &'static str,
        visits: usize,
    ) -> bool {
        use serde::Deserializer as _;

        let stream = astral_yaml::parse("!Text hello").unwrap();
        let visits = Budget::new(visits);
        let bytes_budget = Budget::new(100);
        let context = Context::new(super::Parsed::new(&stream, 0), &visits, &bytes_budget);
        let de = Deserializer {
            context: &context,
            id: stream.documents()[0].root,
            depth: 0,
            tag_state: TagState::Unconsumed,
            yaml_tag: true,
        };

        de.deserialize_newtype_struct(name, serde::de::IgnoredAny)
            .is_ok()
    }

    #[test]
    fn enum_variant_names_charge_the_byte_budget() {
        use serde::de::EnumAccess;
        use std::marker::PhantomData;

        let stream = astral_yaml::parse("!long-tag x").unwrap();

        for bytes in [7, 8] {
            let visits = Budget::new(10);
            let bytes_budget = Budget::new(bytes);
            let context = Context::new(super::Parsed::new(&stream, 0), &visits, &bytes_budget);
            let de = Deserializer {
                context: &context,
                id: stream.documents()[0].root,
                depth: 0,
                tag_state: TagState::Unconsumed,
                yaml_tag: false,
            };
            let access = super::Enumeration {
                de,
                variant: "long-tag",
                value: VariantValue::ApplicationTag(None),
            };

            match access.variant_seed(PhantomData::<String>) {
                Ok((name, _)) => {
                    assert_eq!(name, "long-tag");
                    assert_eq!(context.scalar_budget.remaining(), 0);
                }
                Err(error) => {
                    assert_eq!(bytes, 7);
                    let snippet = astral_yaml_dev::span_snapshot(
                        stream.source(),
                        [(error.message, error.location.unwrap().span)],
                    );
                    insta::assert_snapshot!(snippet, @"
                      |
                    1 | !long-tag x
                      | ^^^^^^^^^^^ expanded scalar byte limit exceeded
                    ");
                }
            }
        }
    }

    #[test]
    fn spans_do_not_index_comments() {
        let stream = astral_yaml::parse("# before\n42 # after").unwrap();
        let visits = Budget::new(2);
        let bytes_budget = Budget::new(100);
        let context = Context::new(super::Parsed::new(&stream, 0), &visits, &bytes_budget);
        let de = Deserializer {
            context: &context,
            id: stream.documents()[0].root,
            depth: 0,
            tag_state: TagState::Unconsumed,
            yaml_tag: false,
        };
        assert_eq!(crate::Spanned::<u8>::deserialize(de).unwrap().value, 42);
    }

    #[test]
    fn nested_comment_lists_charge_each_emitted_record() {
        let stream = astral_yaml::parse("# leading\n42 # inline").unwrap();
        let mut spans = Vec::new();

        for budget in [2, 11, 12] {
            let visits = Budget::new(budget);
            let bytes = Budget::new(100);
            let de = Deserializer {
                context: &Context::new(super::Parsed::new(&stream, 0), &visits, &bytes),
                id: stream.documents()[0].root,
                depth: 0,
                tag_state: TagState::Unconsumed,
                yaml_tag: false,
            };

            let result = crate::Commented::<crate::Commented<'_, u8>>::deserialize(de);
            if budget == 12 {
                let value = result.unwrap();
                assert_eq!(value.comments.len(), 2);
                assert_eq!(value.comments, value.value.comments);
                assert_eq!(de.context.budget.remaining(), 0);
            } else {
                let error = result.unwrap_err();
                spans.push((
                    format!("budget {budget}: {}", error.message),
                    error.location.unwrap().span,
                ));
            }
        }
        insta::assert_snapshot!(astral_yaml_dev::span_snapshot(stream.source(), spans), @"
          |
        1 | # leading
        2 | 42 # inline
          | ^^
          | |
          | budget 2: deserialization resource limit exceeded
          | budget 11: deserialization resource limit exceeded
        ");
    }

    #[test]
    fn comment_access_checks_types_and_reports_remaining_elements() {
        struct Seed(bool);

        impl<'de> serde::de::DeserializeSeed<'de> for Seed {
            type Value = serde::de::IgnoredAny;

            fn deserialize<D: serde::Deserializer<'de>>(
                self,
                deserializer: D,
            ) -> Result<Self::Value, D::Error> {
                if self.0 {
                    return Err(serde::de::Error::custom("seed failure"));
                }

                Deserialize::deserialize(deserializer)
            }
        }

        let comment = crate::AttachedComment {
            comment: astral_yaml::Comment {
                span: astral_yaml::Span::new(0, 6).unwrap(),
                text: " text",
            },
            placement: crate::CommentPlacement::Inline,
        };
        let mut access = super::CommentAccess {
            comment: &comment,
            index: 0,
        };
        assert_eq!(access.size_hint(), Some(4));
        assert_eq!(access.next_element::<usize>().unwrap(), Some(0));
        assert_eq!(access.size_hint(), Some(3));
        assert_eq!(access.next_element::<usize>().unwrap(), Some(6));
        assert_eq!(access.size_hint(), Some(2));
        assert!(access.next_element::<usize>().is_err());
        assert_eq!(access.next_element::<&str>().unwrap(), Some(" text"));
        assert_eq!(access.size_hint(), Some(1));
        assert_eq!(access.next_element::<u8>().unwrap(), Some(1));
        assert_eq!(access.size_hint(), Some(0));
        assert!(access.next_element::<usize>().unwrap().is_none());
        assert!(access.next_element::<usize>().unwrap().is_none());

        for placement in [
            crate::CommentPlacement::Leading,
            crate::CommentPlacement::Inline,
            crate::CommentPlacement::Trailing,
            crate::CommentPlacement::Detached,
        ] {
            let comment = crate::AttachedComment {
                placement,
                ..comment
            };
            let mut access = super::CommentAccess {
                comment: &comment,
                index: 0,
            };
            assert_eq!(
                access.next_element_seed(Seed(true)).unwrap_err().message,
                "seed failure"
            );
            let mut count = 0;

            while access.next_element_seed(Seed(false)).unwrap().is_some() {
                count += 1;
            }

            assert_eq!(count, 4);
        }
    }

    #[test]
    fn scalar_and_visit_budgets_stop_at_the_boundary() {
        let stream = astral_yaml::parse("abc").unwrap();
        let visits = Budget::new(2);
        let bytes = Budget::new(3);
        let de = Deserializer {
            context: &Context::new(super::Parsed::new(&stream, 0), &visits, &bytes),
            id: stream.documents()[0].root,
            depth: 0,
            tag_state: TagState::Unconsumed,
            yaml_tag: false,
        };

        de.node().unwrap();
        assert_eq!(
            (
                de.context.budget.remaining(),
                de.context.scalar_budget.remaining()
            ),
            (1, 0)
        );
        assert_eq!(
            de.node().unwrap_err().message,
            "expanded scalar byte limit exceeded"
        );
        assert_eq!(
            de.node().unwrap_err().message,
            "deserialization resource limit exceeded"
        );
    }

    #[test]
    fn aliases_charge_the_target_and_preserve_the_tag_policy() {
        let stream = astral_yaml::parse("[&a !custom abc, *a]").unwrap();
        let mut alias = None;

        for node in stream.nodes() {
            if let astral_yaml::NodeKind::Sequence { items, .. } = &node.kind {
                alias = items.last().copied();
            }
        }

        let visits = Budget::new(4);
        let bytes = Budget::new(6);
        let de = Deserializer {
            context: &Context::new(super::Parsed::new(&stream, 0), &visits, &bytes),
            id: alias.unwrap(),
            depth: 0,
            tag_state: TagState::ConsumedApplication,
            yaml_tag: false,
        };

        // The alias refers to the tagged scalar.
        // https://yaml.org/spec/1.2.2/#71-alias-nodes
        assert_eq!(de.scalar(ScalarType::String).unwrap().0.value(), "abc");
        assert_eq!(
            (
                de.context.budget.remaining(),
                de.context.scalar_budget.remaining()
            ),
            (2, 3)
        );
        assert_eq!(
            Deserializer {
                tag_state: TagState::Unconsumed,
                yaml_tag: false,
                ..de
            }
            .scalar(ScalarType::String)
            .unwrap_err()
            .message,
            "non-core YAML tags require Tagged<T> or with::yaml_tag"
        );
    }
}
