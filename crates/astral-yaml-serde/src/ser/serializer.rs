#[cfg(feature = "editable")]
use super::INSERTED_BYTE_LIMIT;
use super::tag;
use crate::with::yaml_tag;
use crate::{Error, tagged};
#[cfg(feature = "editable")]
use astral_yaml::Span;
#[cfg(feature = "editable")]
use astral_yaml::emit::__private::LimitedWriter;
use astral_yaml::emit::__private::{
    FlowWrite, Keys, Layout, Position, Scope, non_finite_float, separate,
};
use astral_yaml::emit::EmitOptions;
use astral_yaml::schema::{self, CoreType};
use astral_yaml::{Collection, CollectionStyle};
use serde::Serialize;
use serde::ser::{self, SerializeMap, SerializeSeq};
use std::fmt;

type Result<T> = std::result::Result<T, Error>;

const MAX_DEPTH: usize = 63;
const INITIAL_CAPACITY: usize = 768;
#[cfg(feature = "editable")]
const EXPLICIT_KEY: &str = "? ";

/// Serialize `value` as a YAML 1.2 document.
///
/// Collections use block style. Strings are quoted when needed. Unit enum variants use their name,
/// and variants with data use a mapping with the variant name as its key.
///
/// Inside an application tag, a null spelling such as `"null"` reads as `None`
/// for an optional payload even when quoted. Serialization rejects `Some` of
/// such a value.
///
/// The default reader has separate limits on input bytes, syntax elements, and
/// deserialization work. Large serialized documents can exceed those limits.
///
/// # Errors
/// Propagates errors from `Serialize`. Also returns an error if a tag conflicts
/// with its value, a mapping repeats a key, keys and values are not paired,
/// or a resource limit is exceeded.
#[inline]
pub fn to_string<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    to_string_with_options(value, EmitOptions::default())
}

/// Serialize a YAML document with the requested collection and string styles.
///
/// # Errors
/// Returns the same serialization errors as [`to_string`].
pub fn to_string_with_options<T: Serialize + ?Sized>(
    value: &T,
    options: EmitOptions,
) -> Result<String> {
    let mut serializer = Serializer::new(String::new(), options);
    value.serialize(&mut serializer)?;
    serializer.finish()
}

/// A serialized edit and the byte positions of tags emitted for enum variants.
/// Tags emitted by `Tagged` and `Value` carry data and are omitted.
#[cfg(feature = "editable")]
#[derive(Debug)]
pub(crate) struct Fragment<'a> {
    pub(crate) yaml: std::borrow::Cow<'a, str>,
    pub(crate) enum_tags: Vec<usize>,
}

#[cfg(feature = "editable")]
impl<'a> From<&'a str> for Fragment<'a> {
    fn from(yaml: &'a str) -> Self {
        Self {
            yaml: yaml.into(),
            enum_tags: Vec::new(),
        }
    }
}

#[cfg(feature = "editable")]
pub(crate) fn serialize_fragment<T: Serialize + ?Sized>(
    value: &T,
    limit: usize,
    span: Span,
) -> Result<Fragment<'static>> {
    let on_limit = || Error::at(INSERTED_BYTE_LIMIT, span);
    // The fragment includes the newline after the serialized value.
    let limit = limit.checked_sub(1).ok_or_else(on_limit)?;
    let mut serializer = Serializer::new(
        LimitedWriter::new(limit, on_limit),
        EmitOptions {
            collection_style: CollectionStyle::Flow,
            quoting_style: astral_yaml::emit::QuotingStyle::Always,
            ..Default::default()
        },
    );
    serializer.enum_tags = Some(Vec::new());
    value.serialize(&mut serializer)?;
    let enum_tags = serializer
        .enum_tags
        .take()
        .expect("fragment tracks enum tags");
    Ok(Fragment {
        yaml: serializer.finish()?.into(),
        enum_tags,
    })
}

#[cfg(feature = "editable")]
pub(crate) fn quote_with_limit(value: &str, limit: usize, span: Span) -> Result<String> {
    let mut output = LimitedWriter::new(limit, || Error::at(INSERTED_BYTE_LIMIT, span));
    output.quote(value)?;
    output.finish()
}

#[derive(Clone, Copy, PartialEq)]
enum KeyState {
    Value,
    Key,
    Canonical { string: bool },
}

struct Serializer<O> {
    output: O,
    depth: usize,
    options: EmitOptions,
    position: Position,
    after_tag: bool,
    key: KeyState,
    pending_tag: Option<tag::Constraint>,
    yaml_tag: bool,
    #[cfg(feature = "editable")]
    enum_tags: Option<Vec<usize>>,
    keys: Keys,
    reserve_nested_maps: bool,
}

impl<O: FlowWrite<Error>> Serializer<O> {
    #[inline]
    fn new(output: O, options: EmitOptions) -> Self {
        Self {
            output,
            depth: 0,
            options,
            position: Position::Inline(0),
            after_tag: false,
            key: KeyState::Value,
            pending_tag: None,
            yaml_tag: false,
            #[cfg(feature = "editable")]
            enum_tags: None,
            keys: Keys::default(),
            reserve_nested_maps: false,
        }
    }

    #[inline]
    fn finish(self) -> Result<String> {
        let mut output = self.output.finish()?;
        if !output.as_bytes()[0].is_ascii() {
            output.insert(0, '\u{feff}');
        }
        output.push('\n');
        Ok(output)
    }

    fn enter(&mut self) -> Result<()> {
        if self.depth >= MAX_DEPTH {
            return Err(Error::new("serialization nesting limit exceeded"));
        }

        if self.depth == 0 {
            self.output.reserve(INITIAL_CAPACITY);
        }

        self.depth += 1;
        Ok(())
    }

    fn wrapped<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        self.enter()?;
        value.serialize(&mut *self)?;
        self.depth -= 1;
        Ok(())
    }

    #[inline]
    fn compound(&mut self, kind: Collection) -> Result<Compound<'_, O>> {
        let layout = self.enter_collection(kind, false)?;
        let state = match kind {
            Collection::Sequence => CompoundState::Sequence,
            Collection::Mapping => CompoundState::MapKey,
        };
        let key_scope = self.keys.scope();
        Ok(Compound {
            serializer: self,
            first: true,
            key_scope,
            state,
            layout,
            variant: None,
        })
    }

    #[inline]
    fn enter_collection(&mut self, kind: Collection, empty: bool) -> Result<Layout> {
        // Nested collections without a core tag only need a depth increment.
        let tag = self.take_core_tag();
        if self.depth == 0 || self.depth >= MAX_DEPTH || tag.is_some() {
            self.enter_compound(kind, tag)?;
        } else {
            self.depth += 1;
        }

        // Collection keys stay on one line, including their descendants.
        if self.key == KeyState::Key {
            self.options.collection_style = CollectionStyle::Flow;
            self.key = KeyState::Value;
        }
        Ok(Layout::new(kind, self.position, self.options, empty))
    }

    // Incremental collections defer opening until their first entry or end.
    #[inline]
    fn open_collection(&mut self, layout: Layout) -> Result<()> {
        self.start(layout.indent())?;
        layout.open(&mut self.output)
    }

    // Defer the colon until the value is known so inline values use one write.
    fn start(&mut self, indent: Option<usize>) -> Result<()> {
        if std::mem::take(&mut self.after_tag) {
            separate(&mut self.output, indent)
        } else {
            self.position.start(&mut self.output, indent)
        }
    }

    #[cold]
    fn enter_compound(&mut self, kind: Collection, tag: Option<CoreType>) -> Result<()> {
        if tag.is_some_and(|tag| !tag.matches_collection(kind)) {
            return Err(Error::new(tag::MISMATCH));
        }
        self.enter()
    }

    #[expect(
        clippy::inline_always,
        reason = "Fold the layout and fragment checks into the mapping loop"
    )]
    #[inline(always)]
    fn write_key<T: Serialize + ?Sized>(
        &mut self,
        key: &T,
        layout: Layout,
        scope: &mut Scope,
    ) -> Result<()> {
        let options = self.options;
        let position = std::mem::replace(&mut self.position, Position::Inline(0));
        self.key = KeyState::Key;

        // Editable fragments retain explicit keys and stable enum-tag offsets.
        #[cfg(feature = "editable")]
        let fragment = layout.indent().is_none() && self.enum_tags.is_some();
        #[cfg(not(feature = "editable"))]
        let fragment = false;
        #[cfg(feature = "editable")]
        if fragment {
            self.output.push_str(EXPLICIT_KEY)?;
        }
        let start = self.output.as_ref().len();
        key.serialize(&mut *self)?;
        let range = if fragment {
            start..self.output.as_ref().len()
        } else {
            layout.mark_key(&mut self.output, start)?
        };
        if let KeyState::Canonical { string } = self.key {
            self.keys
                .insert_scalar(scope, self.output.as_ref(), range, string);
        } else {
            self.options = options;
            self.keys.insert_node(scope, range);
        }
        self.key = KeyState::Value;
        self.position = position;
        Ok(())
    }

    fn variant(&mut self, name: &str, kind: Collection) -> Result<Compound<'_, O>> {
        if std::mem::take(&mut self.yaml_tag) {
            self.enum_tag(name)?;
            return self.compound(kind);
        }

        let layout = self.enter_collection(Collection::Mapping, false)?;
        self.open_collection(layout)?;
        self.position = layout.entry(&mut self.output, true)?;
        let start = self.output.as_ref().len();
        self.options.write_string(&mut self.output, name, true)?;
        layout.mark_key(&mut self.output, start)?;

        let mut compound = self.compound(kind)?;
        compound.variant = Some(layout);
        Ok(compound)
    }

    fn integer(&mut self, value: impl fmt::Display) -> Result<()> {
        if self.key == KeyState::Key && self.pending_tag.is_none() {
            self.key = KeyState::Canonical { string: false };
        }
        self.start(None)?;
        let start = self.output.as_ref().len();
        self.output.display(value)?;
        self.check_written_scalar_tag(start)
    }

    fn float(&mut self, value: impl fmt::Display + Into<f64> + Copy) -> Result<()> {
        self.start(None)?;
        let start = self.output.as_ref().len();
        if let Some(spelling) = non_finite_float(value.into()) {
            self.output.push_str(spelling)?;
        } else {
            self.output.display(value)?;
            if !self.output.as_ref()[start..].contains(['.', 'e', 'E']) {
                self.output.push_str(".0")?;
            }
        }

        self.check_written_scalar_tag(start)
    }

    /// Consume the tag before visiting any children of this node.
    #[inline]
    fn take_tag(&mut self) -> Option<tag::Constraint> {
        self.yaml_tag = false;
        self.pending_tag.take()
    }

    #[inline]
    fn take_core_tag(&mut self) -> Option<CoreType> {
        match self.take_tag() {
            Some(tag::Constraint::Core(kind)) => Some(kind),
            _ => None,
        }
    }

    #[inline]
    fn check_scalar_tag(&mut self, value: &str) -> Result<()> {
        self.start(None)?;
        if let Some(tag) = self.take_tag() {
            tag.check_scalar(value)?;
        } else if self.key == KeyState::Key {
            self.key = KeyState::Canonical { string: false };
        }

        Ok(())
    }

    #[inline]
    fn check_written_scalar_tag(&mut self, start: usize) -> Result<()> {
        if let Some(tag) = self.take_tag() {
            tag.check_scalar(&self.output.as_ref()[start..])?;
        }

        Ok(())
    }

    fn require_untagged(&self) -> Result<()> {
        if self.pending_tag.is_some() {
            return Err(Error::new(schema::DUPLICATE_TAG));
        }

        Ok(())
    }

    fn write_tag(&mut self, tag: tag::Tag) -> Result<()> {
        self.after_tag = true;
        self.pending_tag = Some(tag.write(&mut self.output)?);
        Ok(())
    }

    fn enum_tag(&mut self, variant: &str) -> Result<()> {
        if variant.is_empty() {
            return Err(Error::new("an enum tag requires a nonempty variant name"));
        }

        self.require_untagged()?;
        self.output.check(variant.len().saturating_add(1))?;
        let tag = tag::Tag::parse(&format!("!{variant}"), &mut self.output)?;
        self.start(None)?;
        #[cfg(feature = "editable")]
        if let Some(tags) = &mut self.enum_tags {
            tags.push(self.output.as_ref().len());
        }
        self.write_tag(tag)
    }
}

macro_rules! integer {
    ($($method:ident : $ty:ty),* $(,)?) => {
        $(
            fn $method(self, value: $ty) -> Result<()> {
                self.integer(value)
            }
        )*
    };
}

impl<'ser, O: FlowWrite<Error>> ser::Serializer for &'ser mut Serializer<O> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'ser, O>;
    type SerializeTuple = Compound<'ser, O>;
    type SerializeTupleStruct = Compound<'ser, O>;
    type SerializeTupleVariant = Compound<'ser, O>;
    type SerializeMap = Compound<'ser, O>;
    type SerializeStruct = Compound<'ser, O>;
    type SerializeStructVariant = Compound<'ser, O>;

    integer! {
        serialize_i8: i8,
        serialize_i16: i16,
        serialize_i32: i32,
        serialize_i64: i64,
        serialize_i128: i128,
        serialize_u8: u8,
        serialize_u16: u16,
        serialize_u32: u32,
        serialize_u64: u64,
        serialize_u128: u128,
    }

    fn serialize_bool(self, value: bool) -> Result<()> {
        let value = if value { "true" } else { "false" };
        self.check_scalar_tag(value)?;
        self.output.push_str(value)
    }

    fn serialize_f32(self, value: f32) -> Result<()> {
        self.float(value)
    }

    fn serialize_f64(self, value: f64) -> Result<()> {
        self.float(value)
    }

    fn serialize_char(self, value: char) -> Result<()> {
        self.serialize_str(value.encode_utf8(&mut [0; 4]))
    }

    #[expect(
        clippy::inline_always,
        reason = "Elide key and tag checks for known string entries"
    )]
    #[inline(always)]
    fn serialize_str(self, value: &str) -> Result<()> {
        if let Some(tag) = self.take_tag() {
            self.start(None)?;
            self.output.check(value.len().saturating_add(2))?;
            tag.check_scalar(value)?;
        } else if self.key == KeyState::Key {
            self.key = KeyState::Canonical { string: true };
        } else {
            self.position.start(&mut self.output, None)?;
        }
        self.options
            .write_string(&mut self.output, value, self.key != KeyState::Value)
    }

    fn collect_str<T: fmt::Display + ?Sized>(self, value: &T) -> Result<()> {
        let value = self.output.collect(value, 2)?;
        self.serialize_str(&value)
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<()> {
        self.collect_seq(value)
    }

    fn serialize_none(self) -> Result<()> {
        if let Some(tag) = &self.pending_tag {
            tag.check_none()?;
        }
        self.serialize_unit()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<()> {
        if let Some(tag) = &mut self.pending_tag {
            tag.require_some()?;
        }
        self.wrapped(value)
    }

    fn serialize_unit(self) -> Result<()> {
        self.check_scalar_tag("null")?;
        self.output.push_str("null")
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        self.serialize_unit()
    }

    fn serialize_unit_variant(self, _: &'static str, _: u32, variant: &'static str) -> Result<()> {
        if std::mem::take(&mut self.yaml_tag) {
            self.enum_tag(variant)?;
            self.pending_tag = None;
            self.after_tag = false;
            if self.key == KeyState::Key {
                self.output.push_str(" ")?;
            }
            return Ok(());
        }

        self.serialize_str(variant)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<()> {
        let previous = self.yaml_tag;
        self.yaml_tag |= name == yaml_tag::NAME;
        let result = self.wrapped(value);
        self.yaml_tag = previous;
        result
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<()> {
        if std::mem::take(&mut self.yaml_tag) {
            self.enum_tag(variant)?;
            return self.wrapped(value);
        }

        let mut map = self.compound(Collection::Mapping)?;
        map.serialize_entry(variant, value)?;
        SerializeMap::end(map)
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Compound<'ser, O>> {
        self.compound(Collection::Sequence)
    }

    fn serialize_tuple(self, _: usize) -> Result<Compound<'ser, O>> {
        self.compound(Collection::Sequence)
    }

    fn serialize_tuple_struct(self, name: &'static str, len: usize) -> Result<Compound<'ser, O>> {
        if name == tagged::NAME {
            if len != 2 {
                return Err(Error::new("a tagged value requires a tag and payload"));
            }

            self.require_untagged()?;
            self.enter()?;
            self.yaml_tag = false;
            let key_scope = self.keys.scope();
            let layout = Layout::new(Collection::Sequence, self.position, self.options, true);
            return Ok(Compound {
                serializer: self,
                first: true,
                key_scope,
                state: CompoundState::Tag,
                layout,
                variant: None,
            });
        }

        self.compound(Collection::Sequence)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Compound<'ser, O>> {
        self.variant(variant, Collection::Sequence)
    }

    #[inline]
    fn collect_map<K: Serialize, V: Serialize, I: IntoIterator<Item = (K, V)>>(
        self,
        iter: I,
    ) -> Result<()> {
        let mut iter = iter.into_iter();
        // The root key count alone is a poor estimate of document size.
        // Start small and use the widths of its child mappings to refine
        // the estimate. Cap both hints before multiplying.
        if self.depth == 0 {
            let entries = iter.size_hint().0;
            self.reserve_nested_maps = entries > 4;
            if self.reserve_nested_maps {
                self.keys.reserve_root(entries);
                self.output
                    .reserve((entries.min(64) * 128).max(INITIAL_CAPACITY));
            }
        } else if self.depth == 1 && self.reserve_nested_maps {
            let entries = iter.size_hint().0;
            if entries > 4 {
                // Estimate the total so sibling mappings do not add up.
                let capacity = entries.min(12) * 1024;
                self.output
                    .reserve(capacity.saturating_sub(self.output.as_ref().len()));
            }
        }

        let mut next = iter.next();
        let layout = self.enter_collection(Collection::Mapping, next.is_none())?;
        self.open_collection(layout)?;
        let mut scope = self.keys.scope();
        let mut first = true;
        while let Some((key, value)) = next {
            self.position = layout.entry(&mut self.output, first)?;
            self.write_key(&key, layout, &mut scope)?;
            value.serialize(&mut *self)?;
            next = iter.next();
            first = false;
        }
        layout.close(&mut self.output)?;
        self.depth -= 1;
        self.keys
            .finish(self.output.as_ref(), scope)
            .map_err(Error::new)
    }

    #[inline]
    fn collect_seq<I: IntoIterator>(self, iter: I) -> Result<()>
    where
        I::Item: Serialize,
    {
        let mut iter = iter.into_iter();
        let mut next = iter.next();
        let layout = self.enter_collection(Collection::Sequence, next.is_none())?;
        self.open_collection(layout)?;
        let mut first = true;
        while let Some(value) = next {
            self.position = layout.entry(&mut self.output, first)?;
            value.serialize(&mut *self)?;
            next = iter.next();
            first = false;
        }
        self.depth -= 1;
        layout.close(&mut self.output)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Compound<'ser, O>> {
        self.compound(Collection::Mapping)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Compound<'ser, O>> {
        self.compound(Collection::Mapping)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Compound<'ser, O>> {
        self.variant(variant, Collection::Mapping)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CompoundState {
    Sequence,
    MapKey,
    MapValue,
    Tag,
    TaggedValue,
    TaggedEnd,
    Failed,
}

impl CompoundState {
    #[inline]
    fn collection(self) -> Result<Option<Collection>> {
        match self {
            Self::Sequence => Ok(Some(Collection::Sequence)),
            Self::MapKey => Ok(Some(Collection::Mapping)),
            Self::TaggedEnd => Ok(None),
            Self::MapValue => Err(Error::new("mapping key has no value")),
            Self::Tag | Self::TaggedValue => {
                Err(Error::new("a tagged value requires a tag and payload"))
            }
            Self::Failed => Err(Error::new("collection serialization already failed")),
        }
    }
}

struct Compound<'ser, O> {
    serializer: &'ser mut Serializer<O>,
    first: bool,
    key_scope: Scope,
    state: CompoundState,
    layout: Layout,
    variant: Option<Layout>,
}

impl<O: FlowWrite<Error>> Compound<'_, O> {
    #[inline]
    fn separator(&mut self) -> Result<()> {
        if self.first {
            self.serializer.open_collection(self.layout)?;
        }
        self.serializer.position = self.layout.entry(&mut self.serializer.output, self.first)?;
        self.first = false;
        Ok(())
    }

    /// Leave the collection failed until the current field has been written in full.
    fn take_state(&mut self) -> Result<CompoundState> {
        match std::mem::replace(&mut self.state, CompoundState::Failed) {
            CompoundState::Failed => Err(Error::new("collection serialization already failed")),
            state => Ok(state),
        }
    }

    fn finish(self) -> Result<()> {
        if self.state == CompoundState::MapKey {
            self.serializer
                .keys
                .finish(self.serializer.output.as_ref(), self.key_scope)
                .map_err(Error::new)?;
        }

        if let Some(kind) = self.state.collection()? {
            let layout = if self.first {
                let layout = Layout::new(
                    kind,
                    self.serializer.position,
                    self.serializer.options,
                    true,
                );
                self.serializer.open_collection(layout)?;
                layout
            } else {
                self.layout
            };
            layout.close(&mut self.serializer.output)?;
        }
        self.serializer.depth -= 1;

        if let Some(layout) = self.variant {
            layout.close(&mut self.serializer.output)?;
            self.serializer.depth -= 1;
        }

        Ok(())
    }
}

impl<O: FlowWrite<Error>> SerializeSeq for Compound<'_, O> {
    type Ok = ();
    type Error = Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        let state = self.take_state()?;
        match state {
            CompoundState::Tag => {
                let tag = value.serialize(tag::TagSerializer(&mut self.serializer.output))?;
                self.serializer.start(None)?;
                self.serializer.write_tag(tag)?;
                self.state = CompoundState::TaggedValue;
                return Ok(());
            }
            CompoundState::TaggedValue => {
                value.serialize(&mut *self.serializer)?;
                self.state = CompoundState::TaggedEnd;
                return Ok(());
            }
            CompoundState::TaggedEnd => {
                return Err(Error::new("a tagged value has more than two fields"));
            }
            _ => {}
        }

        self.separator()?;
        value.serialize(&mut *self.serializer)?;
        self.state = state;
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

macro_rules! sequence {
    ($trait:ident, $method:ident) => {
        impl<O: FlowWrite<Error>> ser::$trait for Compound<'_, O> {
            type Ok = ();
            type Error = Error;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
                SerializeSeq::serialize_element(self, value)
            }

            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}

sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);

impl<O: FlowWrite<Error>> SerializeMap for Compound<'_, O> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<()> {
        if self.take_state()? != CompoundState::MapKey {
            return Err(Error::new("mapping key has no value"));
        }

        self.separator()?;
        self.serializer
            .write_key(key, self.layout, &mut self.key_scope)?;
        self.state = CompoundState::MapValue;
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<()> {
        if self.take_state()? != CompoundState::MapValue {
            return Err(Error::new("mapping value has no key"));
        }

        value.serialize(&mut *self.serializer)?;
        self.state = CompoundState::MapKey;
        Ok(())
    }

    fn end(self) -> Result<()> {
        self.finish()
    }
}

macro_rules! structure {
    ($trait:ident) => {
        impl<O: FlowWrite<Error>> ser::$trait for Compound<'_, O> {
            type Ok = ();
            type Error = Error;

            fn serialize_field<T: Serialize + ?Sized>(
                &mut self,
                key: &'static str,
                value: &T,
            ) -> Result<()> {
                self.serialize_entry(key, value)
            }

            fn end(self) -> Result<()> {
                self.finish()
            }
        }
    };
}

structure!(SerializeStruct);
structure!(SerializeStructVariant);

#[cfg(all(test, feature = "editable"))]
mod tests {
    use super::{INSERTED_BYTE_LIMIT, Span, quote_with_limit, serialize_fragment, to_string};
    use crate::Tagged;
    use serde::{Serialize, Serializer};
    use std::cell::Cell;
    use std::fmt;
    use test_case::test_case;

    #[test_case("\t\u{7}\u{feff}é"; "short escaped string")]
    #[test_case(&format!("{}\\", "a".repeat(64)); "long ASCII with an escape")]
    #[test_case(&"é\u{7}".repeat(30); "long non-ASCII with escapes")]
    #[test_case(&42_u8; "integer")]
    #[test_case(&42.0_f64; "float")]
    #[test_case(&[1, 2]; "sequence")]
    #[test_case(&Tagged { tag: "!Local".to_owned(), value: 1 }; "local tag")]
    #[test_case(&Tagged { tag: "tag:example.com,2026:value".to_owned(), value: 1 }; "verbatim tag")]
    fn limit_counts_serialized_bytes<T: Serialize + ?Sized>(value: &T) {
        let expected = crate::to_string_with_options(
            value,
            crate::EmitOptions {
                collection_style: crate::CollectionStyle::Flow,
                quoting_style: crate::QuotingStyle::Always,
                ..Default::default()
            },
        )
        .unwrap();
        let span = Span::new(0, 0).unwrap();
        assert_eq!(
            serialize_fragment(value, expected.len(), span)
                .unwrap()
                .yaml,
            expected
        );
        let error = serialize_fragment(value, expected.len() - 1, span).unwrap_err();
        assert_eq!(error.message, INSERTED_BYTE_LIMIT);
    }

    #[test]
    fn fragment_keeps_explicit_numeric_keys() {
        let mapping = std::collections::BTreeMap::from([(123, "abc")]);
        let fragment = serialize_fragment(&mapping, 64, Span::new(0, 0).unwrap()).unwrap();
        assert_eq!(fragment.yaml, "{? 123: \"abc\"}\n");
    }

    #[test]
    fn over_budget_escaped_key_reports_the_edit_span() {
        let span = Span::new(4, 8).unwrap();
        let error = quote_with_limit("\n", 3, span).unwrap_err();
        assert_eq!(error, crate::Error::at(INSERTED_BYTE_LIMIT, span));
    }

    struct Formatted<T>(T);

    impl<T: fmt::Display> Serialize for Formatted<T> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_str(&self.0)
        }
    }

    struct GeneratedText<'a> {
        writes: &'a Cell<usize>,
        swallow_error: bool,
    }

    impl fmt::Display for GeneratedText<'_> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            for _ in 0..100 {
                self.writes.set(self.writes.get() + 1);
                if f.write_str("text").is_err() {
                    return if self.swallow_error {
                        Ok(())
                    } else {
                        Err(fmt::Error)
                    };
                }
            }
            Ok(())
        }
    }

    #[test_case(false)]
    #[test_case(true)]
    fn collected_text_stops_at_the_budget(swallow_error: bool) {
        let writes = Cell::new(0);
        let value = Formatted(GeneratedText {
            writes: &writes,
            swallow_error,
        });
        let span = Span::new(0, 0).unwrap();
        let error = serialize_fragment(&value, 9, span).unwrap_err();
        assert_eq!(error.message, INSERTED_BYTE_LIMIT);
        assert_eq!(writes.get(), 2);
    }

    // https://yaml.org/spec/1.2.2/#57-escaped-characters
    #[test]
    fn collected_text_uses_normal_escaping() {
        let value = Formatted("é\n");
        let span = Span::new(0, 0).unwrap();
        assert_eq!(to_string(&value).unwrap(), "\"é\\n\"\n");
        assert_eq!(
            serialize_fragment(&value, 7, span).unwrap().yaml,
            "\"é\\n\"\n"
        );
    }

    #[test]
    fn collected_text_can_use_the_full_budget() {
        let writes = Cell::new(0);
        let value = Formatted(GeneratedText {
            writes: &writes,
            swallow_error: false,
        });
        let span = Span::new(0, 0).unwrap();
        let expected = format!("\"{}\"\n", "text".repeat(100));
        assert_eq!(
            serialize_fragment(&value, expected.len(), span)
                .unwrap()
                .yaml,
            expected
        );
        assert_eq!(writes.get(), 100);
    }

    #[test]
    fn display_errors_propagate_with_and_without_a_limit() {
        struct Broken;

        impl fmt::Display for Broken {
            fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
                Err(fmt::Error)
            }
        }

        let span = Span::new(0, 0).unwrap();
        let error = to_string(&Formatted(Broken)).unwrap_err();
        assert_eq!(error.message, "display formatting failed");
        let limited = serialize_fragment(&Formatted(Broken), 10, span).unwrap_err();
        assert_eq!(limited, error);
    }
}
