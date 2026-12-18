//! Feed scalar events and collection boundaries directly to Serde visitors.

use super::{
    Context, Deserializer, MappingKey, Metadata, MetadataSource, Result, TagMapping, root_error,
    scalar_budget,
};
use crate::de::input::{Scalar, ScalarEvent};
use crate::with::yaml_tag;
use crate::{Error, commented, spanned, tagged, value};
use astral_yaml::events::{BufferedDocument, Event, EventKind, Events};
use astral_yaml::schema::ScalarType;
use astral_yaml::{Budget, NodeId, ParseOptions, Span};
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, Deserialize, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use std::borrow::Cow;
use std::iter::FusedIterator;
use std::marker::PhantomData;

/// Deserialize YAML documents in source order, stopping at the first error.
///
/// An empty or comment-only stream yields no items. Each document can borrow
/// from `source`. Dropping the iterator leaves any remaining documents unparsed.
///
/// ```
/// use astral_yaml_serde::documents;
///
/// let mut names = documents::<&str>("--- first\n--- second\n");
/// assert_eq!(names.next().transpose()?, Some("first"));
/// assert_eq!(names.next().transpose()?, Some("second"));
/// assert!(names.next().is_none());
/// # Ok::<(), astral_yaml_serde::Error>(())
/// ```
pub fn documents<'de, T: Deserialize<'de>>(
    source: &'de str,
) -> impl FusedIterator<Item = Result<T>> {
    documents_with_options(source, ParseOptions::default())
}

/// Like [`documents`], with the given parser options.
///
/// Parser limits apply to the whole stream. Each document starts with fresh
/// deserialization budgets as in [`super::from_str_with_options`]. The iterator
/// reports invalid options on the first call to [`Iterator::next`].
pub fn documents_with_options<'de, T: Deserialize<'de>>(
    source: &'de str,
    options: ParseOptions,
) -> impl FusedIterator<Item = Result<T>> {
    let mut parser = Some(Events::new(source, options));
    std::iter::from_fn(move || {
        let result = match parser.as_mut()? {
            Ok(events) => match events.next_document() {
                Ok(Some(root)) => {
                    let result = read_document(events, &root, options.max_nodes);
                    events.finish_document().map_err(Error::from).and(result)
                }
                Ok(None) => return None,
                Err(error) => Err(error.into()),
            },
            Err(error) => Err((*error).into()),
        };
        if result.is_err() {
            parser = None;
        }
        Some(result.map_err(|error| error.with_source(source)))
    })
    .fuse()
}

pub(super) fn single<'de, T: Deserialize<'de>>(
    source: &'de str,
    options: ParseOptions,
) -> Result<T> {
    let mut events = Events::new(source, options)?;
    let span = Span::new(0, source.len()).expect("the whole source is an ordered range");
    let Some(root) = events.next_document()? else {
        let budget = Budget::new(options.max_nodes);
        return T::deserialize(value::Value::Null.deserializer(Some(&budget)))
            .map_err(|error| error.located(span));
    };

    let result = read_document(&mut events, &root, options.max_nodes);
    if events.finish_stream()? {
        return Err(Error::at("expected at most one document", span));
    }
    result
}

fn read_document<'de, T: Deserialize<'de>>(
    events: &mut Events<'de>,
    root: &Event<'de>,
    limit: usize,
) -> Result<T> {
    Context::new(events, &Budget::new(limit), &scalar_budget())
        .read(root, 0, PhantomData::<T>)
        .map_err(root_error)
}

impl<'stream, 'de> Context<'stream, &'stream mut Events<'de>> {
    #[inline]
    fn read<S: DeserializeSeed<'de>>(
        &mut self,
        event: &Event<'de>,
        depth: usize,
        seed: S,
    ) -> Result<S::Value> {
        if let EventKind::Scalar(scalar) = &event.kind {
            return self.scalar(event, scalar, depth, |de| de.deserialize_seed(seed));
        }

        if matches!(event.kind, EventKind::Alias { .. }) {
            return self.replay(event, depth, |de| de.deserialize_seed(seed));
        }

        let mut collection = Collection {
            context: self,
            event,
            tag: event.tag().map(|tag| tag.value.as_ref()),
            yaml_tag: false,
            depth,
            index: 0,
            pending: None,
            end: None,
        };
        let result = seed.deserialize(&mut collection);
        let span = collection.finish()?;
        result.map_err(|error| error.located(span))
    }

    #[inline]
    fn scalar<T>(
        &self,
        event: &Event<'de>,
        scalar: &astral_yaml::Scalar<'de>,
        depth: usize,
        read: impl FnOnce(Deserializer<&Context<'_, ScalarEvent<'_, 'de>>>) -> Result<T>,
    ) -> Result<T> {
        let input = ScalarEvent {
            events: self.input,
            event,
            scalar,
        };
        let context = Context::new(input, self.budget, self.scalar_budget);
        read(context.deserializer(NodeId::from_index(event.index), depth))
    }

    /// Aliases and comment lookups share one lazily materialized document.
    fn replay<T>(
        &self,
        event: &Event<'de>,
        depth: usize,
        read: impl FnOnce(Deserializer<&Context<'_, &BufferedDocument<'de>>>) -> Result<T>,
    ) -> Result<T> {
        let id = NodeId::from_index(event.index);
        let context = Context::new(
            self.input.buffer_document()?,
            self.budget,
            self.scalar_budget,
        );
        read(context.deserializer(id, depth))
    }
}

struct Collection<'a, 'stream, 'de> {
    context: &'a mut Context<'stream, &'stream mut Events<'de>>,
    event: &'a Event<'de>,
    tag: Option<&'a str>,
    yaml_tag: bool,
    depth: usize,
    index: usize,
    pending: Option<MappingKey<'de>>,
    end: Option<Span>,
}

impl<'a, 'de> Collection<'a, '_, 'de> {
    #[inline]
    fn charge(&self) -> Result<()> {
        crate::de::charge_visit(self.depth, Some(self.context.budget))
    }

    fn charge_content(&self) -> Result<()> {
        self.charge()?;
        if self.tag.is_some_and(|tag| !tagged::is_core_tag(tag)) {
            return Err(Error::new(
                "non-core YAML tags require Tagged<T> or with::yaml_tag",
            ));
        }
        Ok(())
    }

    fn enum_tag(&self) -> Option<&'a str> {
        self.tag
            .filter(|_| self.yaml_tag)
            .and_then(yaml_tag::local_name)
    }

    fn tag_mapping(&mut self, tag: &'a str) -> TagMapping<'_, &mut Self> {
        self.tag = None;
        self.yaml_tag = false;
        let budget = self.context.scalar_budget;
        TagMapping::new(tag, self, budget)
    }

    fn is_sequence(&self) -> bool {
        matches!(self.event.kind, EventKind::Collection(start) if start.kind == astral_yaml::Collection::Sequence)
    }

    #[inline]
    fn next_child(&mut self) -> Result<Option<Event<'de>>> {
        if self.end.is_some() {
            return Ok(None);
        }
        let event = self.context.input.next_event()?;
        if matches!(event.kind, EventKind::End) {
            self.end = Some(event.span);
            return Ok(None);
        }
        Ok(Some(event))
    }

    // A visitor can stop early or return an error. Read through the matching
    // end event to validate any remaining input and obtain the full span.
    fn finish(&mut self) -> Result<Span> {
        if let Some(span) = self.end {
            return Ok(span);
        }
        let span = self.context.input.finish_collection(self.event.index)?;
        self.end = Some(span);
        Ok(span)
    }
}

// All scalar requests fail in the same way on a collection.
macro_rules! scalars {
    ($($method:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
                self.charge_content()?;
                Err(Error::new("expected a scalar"))
            }
        )*
    };
}

impl<'de> de::Deserializer<'de> for &mut Collection<'_, '_, 'de> {
    type Error = Error;

    scalars! {
        deserialize_bool, deserialize_i8, deserialize_i16, deserialize_i32, deserialize_i64,
        deserialize_i128, deserialize_u8, deserialize_u16, deserialize_u32, deserialize_u64,
        deserialize_u128, deserialize_f32, deserialize_f64, deserialize_char, deserialize_str,
        deserialize_string, deserialize_unit, deserialize_identifier,
    }

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        if let Some(tag) = self.enum_tag() {
            self.charge()?;
            return self.tag_mapping(tag).visit(visitor);
        }
        if self.is_sequence() {
            self.deserialize_seq(visitor)
        } else {
            self.deserialize_map(visitor)
        }
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        if self.is_sequence() {
            self.deserialize_seq(visitor)
        } else {
            self.deserialize_str(visitor)
        }
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.charge()?;
        self.depth += 1;
        visitor.visit_some(self)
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
        if name == value::NAME && self.tag.is_none_or(tagged::is_core_tag) {
            return self.deserialize_any(visitor);
        }
        self.charge()?;
        if name == tagged::NAME || name == value::NAME {
            let tag = self
                .tag
                .ok_or_else(|| Error::new("expected an explicit YAML tag"))?;
            return visitor.visit_enum(MapAccessDeserializer::new(self.tag_mapping(tag)));
        }

        self.depth += 1;
        if name == spanned::NAME || name == commented::NAME {
            let span = self.event.span;
            return Metadata::new(name, Some(span))?.visit(self, visitor);
        }
        self.yaml_tag |= name == yaml_tag::NAME;
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.charge_content()?;
        if !self.is_sequence() {
            return Err(Error::new("expected a sequence"));
        }

        let value = visitor.visit_seq(&mut *self)?;
        if self.next_child()?.is_some() {
            return Err(Error::new("sequence was not fully consumed"));
        }
        Ok(value)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _: usize, visitor: V) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.charge_content()?;
        if self.is_sequence() {
            return Err(Error::new("expected a mapping"));
        }

        let value = visitor.visit_map(&mut *self)?;
        if self.pending.is_some() || self.next_child()?.is_some() {
            return Err(Error::new("mapping was not fully consumed"));
        }
        Ok(value)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        self.deserialize_map(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value> {
        if let Some(tag) = self.enum_tag() {
            self.charge()?;
            return visitor.visit_enum(MapAccessDeserializer::new(self.tag_mapping(tag)));
        }

        self.charge_content()?;
        let invalid = || Error::new("expected an enum name or a single-entry mapping");
        if self.is_sequence() {
            return Err(invalid());
        }

        let Some(key) = self.next_child()? else {
            return Err(invalid());
        };
        let depth = self.depth + 1;
        let name = match &key.kind {
            EventKind::Scalar(scalar) => self.context.scalar(&key, scalar, depth, |de| {
                de.scalar(ScalarType::String)?;
                Ok((Cow::Borrowed(scalar.value.as_ref()), key.scalar_span()))
            }),
            EventKind::Alias { .. } => self.context.replay(&key, depth, |de| {
                let (scalar, _) = de.scalar(ScalarType::String)?;
                Ok((Cow::Owned(scalar.value().to_owned()), scalar.span()))
            }),
            _ => {
                let span = self.context.input.finish_collection(key.index)?;
                Err(Error::at("expected a scalar", span))
            }
        };

        let payload = self.context.input.next_event()?;
        let result = name.and_then(|(name, span)| {
            let variant = Variant {
                name: &name,
                context: self.context,
                payload: &payload,
                depth,
            };
            visitor
                .visit_enum(MapAccessDeserializer::new(variant))
                .map_err(|error| error.located(span).in_path(format_args!("[{name:?}]")))
        });
        // A rejected variant can leave its payload unread.
        if matches!(payload.kind, EventKind::Collection(_)) {
            self.context.input.finish_collection(payload.index)?;
        }
        if self.next_child()?.is_some() {
            return Err(invalid());
        }
        result
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        self.deserialize_any(de::IgnoredAny)?;
        visitor.visit_unit()
    }
}

impl<'de> SeqAccess<'de> for &mut Collection<'_, '_, 'de> {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>> {
        let Some(child) = self.next_child()? else {
            return Ok(None);
        };

        let index = self.index;
        self.index += 1;
        self.context
            .read(&child, self.depth + 1, seed)
            .map(Some)
            .map_err(|error| error.in_path(format_args!("[{index}]")))
    }
}

impl<'de> MapAccess<'de> for &mut Collection<'_, '_, 'de> {
    type Error = Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>> {
        if self.pending.is_some() {
            return Err(Error::new("mapping value was not consumed"));
        }
        let Some(key) = self.next_child()? else {
            return Ok(None);
        };

        let result = self.context.read(&key, self.depth + 1, seed);
        self.pending = Some(
            if key.tag().is_none_or(|tag| tagged::is_core_tag(&tag.value))
                && let EventKind::Scalar(scalar) = key.kind
                && scalar.resolved_type == ScalarType::String
            {
                MappingKey::Name(scalar.value)
            } else {
                MappingKey::Index(self.index)
            },
        );
        result
            .map(Some)
            .map_err(|error| error.in_path(format_args!(".key_at({})", self.index)))
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value> {
        let key = self
            .pending
            .take()
            .ok_or_else(|| Error::new("mapping value requested before key"))?;
        self.index += 1;
        let value = self.context.input.next_event()?;
        self.context
            .read(&value, self.depth + 1, seed)
            .map_err(|error| key.locate(error))
    }
}

/// Serde reads an externally tagged enum as one name and one payload.
struct Variant<'a, 'stream, 'de> {
    name: &'a str,
    context: &'a mut Context<'stream, &'stream mut Events<'de>>,
    payload: &'a Event<'de>,
    depth: usize,
}

impl<'de> MapAccess<'de> for Variant<'_, '_, 'de> {
    type Error = Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>> {
        seed.deserialize(de::value::StrDeserializer::new(self.name))
            .map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value> {
        self.context.read(self.payload, self.depth, seed)
    }
}

impl<'de> MetadataSource<'de> for &mut Collection<'_, '_, 'de> {
    fn value<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value> {
        let result = seed.deserialize(&mut **self);
        let span = self.finish()?;
        result.map_err(|error| error.located(span))
    }

    fn comments<S: DeserializeSeed<'de>>(&self, seed: S) -> Result<S::Value> {
        self.context
            .replay(self.event, self.depth, |de| de.comments(seed))
    }

    fn end(&self, span: Span) -> usize {
        self.end.unwrap_or(span).end()
    }
}
