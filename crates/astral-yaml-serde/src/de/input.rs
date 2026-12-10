//! Borrowed syntax used by the deserializer, from a parsed stream or a pending edit.

use crate::comments::CommentCache;
use crate::{AttachedComment, Error};
use astral_yaml::schema::ScalarType;
use astral_yaml::{Budget, NodeId, ScalarStyle, Span, Stream};
use std::borrow::Cow;

/// The input chooses a borrowed node representation at compile time. A parsed
/// document can then be deserialized directly from its syntax tree, even when
/// support for deserializing pending edits is enabled.
pub(super) trait Input<'de> {
    /// Parsed streams have unique YAML keys. Edits can introduce duplicates
    /// before a transaction commits and the parser sees its output.
    const UNIQUE_KEYS: bool;

    type Node<'input>: Node<'input, 'de, Entry = Self::Entry>
    where
        Self: 'input,
        'de: 'input;
    type Entry: Entry;

    #[cfg(feature = "editable")]
    fn buffered_variant(&self, _id: NodeId) {}

    fn node(&self, id: NodeId) -> Result<Self::Node<'_>, Error>;
    fn comments(&self, id: NodeId, budget: &Budget) -> Result<Vec<AttachedComment<'de>>, Error>;
}

pub(super) trait Node<'input, 'de>: Copy {
    type Scalar: Scalar<'input, 'de>;
    type Entry: Entry + 'input;

    fn kind(self) -> Kind<'input, Self::Scalar, Self::Entry>;
    fn tag(self) -> Option<&'input str>;
    fn span(self) -> Option<Span>;
}

pub(super) struct Parsed<'input, 'de> {
    stream: &'input Stream<'de>,
    comments: CommentCache<'de>,
    #[cfg(feature = "editable")]
    pub(super) buffered_variants: Option<&'input std::cell::RefCell<Vec<NodeId>>>,
}

impl<'input, 'de> Parsed<'input, 'de> {
    pub(super) fn new(stream: &'input Stream<'de>, document: usize) -> Self {
        Self {
            stream,
            comments: CommentCache::new(document),
            #[cfg(feature = "editable")]
            buffered_variants: None,
        }
    }
}

impl<'de> Input<'de> for Parsed<'_, 'de> {
    const UNIQUE_KEYS: bool = true;

    type Node<'input>
        = &'input astral_yaml::Node<'de>
    where
        Self: 'input,
        'de: 'input;
    type Entry = astral_yaml::Entry;

    #[cfg(feature = "editable")]
    fn buffered_variant(&self, id: NodeId) {
        if let Some(variants) = self.buffered_variants {
            // An alias can read a tagged scalar as an enum even if its anchor
            // was deserialized as ordinary tagged data.
            let target = match self.stream.nodes()[id.index()].kind {
                astral_yaml::NodeKind::Alias { target, .. } => target,
                _ => id,
            };
            variants.borrow_mut().push(target);
        }
    }

    #[inline]
    fn node(&self, id: NodeId) -> Result<Self::Node<'_>, Error> {
        Ok(self.stream.node(id).expect("ID belongs to this stream"))
    }

    fn comments(&self, id: NodeId, budget: &Budget) -> Result<Vec<AttachedComment<'de>>, Error> {
        Ok(self.comments.get(self.stream, id, budget)?.to_vec())
    }
}

impl<'input, 'de: 'input> Node<'input, 'de> for &'input astral_yaml::Node<'de> {
    type Scalar = &'input astral_yaml::Scalar<'de>;
    type Entry = astral_yaml::Entry;

    #[inline]
    fn kind(self) -> Kind<'input, Self::Scalar, Self::Entry> {
        use astral_yaml::NodeKind as Parsed;

        match &self.kind {
            Parsed::Scalar(scalar) => Kind::Scalar(scalar),
            Parsed::Sequence { items, .. } => Kind::Sequence { items },
            Parsed::Mapping { entries, .. } => Kind::Mapping { entries },
            Parsed::Alias { target, .. } => Kind::Alias { target: *target },
        }
    }

    fn tag(self) -> Option<&'input str> {
        self.tag.as_ref().map(|tag| tag.value.as_ref())
    }

    fn span(self) -> Option<Span> {
        Some(self.span)
    }
}

#[cfg(feature = "editable")]
impl<'de> Input<'de> for crate::syntax::ValueRef<'de> {
    const UNIQUE_KEYS: bool = false;

    type Node<'input>
        = &'de crate::syntax::Node<Option<Span>>
    where
        'de: 'input;
    type Entry = (NodeId, NodeId);

    fn node(&self, id: NodeId) -> Result<Self::Node<'_>, Error> {
        Ok((*self).node(id)?)
    }

    fn comments(&self, id: NodeId, _budget: &Budget) -> Result<Vec<AttachedComment<'de>>, Error> {
        use crate::syntax::NodeKind;

        let mut comments = Vec::new();
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            // Reading each node charges the edit's work budget. As with a
            // parsed stream, comments on an alias belong to its use site.
            let node = (*self).node(id)?;
            for comment in node.comments() {
                let span = comment.span().ok_or_else(|| {
                    Error::new("new comment has no source span until the edit commits")
                })?;
                comments.push(AttachedComment {
                    comment: astral_yaml::Comment {
                        text: comment.text(),
                        span,
                    },
                    placement: comment.placement(),
                });
            }

            match node.kind() {
                NodeKind::Sequence { items, .. } => pending.extend(items),
                NodeKind::Mapping { entries, .. } => {
                    pending.extend(entries.iter().flat_map(|&(key, value)| [key, value]));
                }
                NodeKind::Scalar { .. } | NodeKind::Alias { .. } => {}
            }
        }
        Ok(comments)
    }
}

#[cfg(feature = "editable")]
impl<'input, 'de: 'input> Node<'input, 'de> for &'de crate::syntax::Node<Option<Span>> {
    type Scalar = EditedScalar<'de>;
    type Entry = (NodeId, NodeId);

    #[inline]
    fn kind(self) -> Kind<'input, Self::Scalar, Self::Entry> {
        use crate::syntax::NodeKind as Edited;

        match (*self).kind() {
            Edited::Scalar { value, style } => Kind::Scalar(EditedScalar {
                value,
                style: *style,
                tag: (*self).tag(),
                span: (*self).span(),
            }),
            Edited::Sequence { items, .. } => Kind::Sequence { items },
            Edited::Mapping { entries, .. } => Kind::Mapping { entries },
            Edited::Alias { target } => Kind::Alias { target: *target },
        }
    }

    fn tag(self) -> Option<&'input str> {
        (*self).tag()
    }

    fn span(self) -> Option<Span> {
        (*self).span()
    }
}

pub(super) use astral_yaml::keys::{Entry, Kind};

pub(super) type ScalarOf<'input, 'de, I> =
    <<I as Input<'de>>::Node<'input> as Node<'input, 'de>>::Scalar;

pub(super) trait Scalar<'input, 'de>: Copy {
    fn value(self) -> &'input str;

    /// Text the result can borrow for the full deserialization lifetime.
    /// This includes decoded strings when reading an edit transaction.
    fn borrowed(self) -> Option<&'de str>;

    fn resolved_type(self) -> ScalarType;
    fn style(self) -> ScalarStyle;
    fn span(self) -> Option<Span>;
}

impl<'input, 'de> Scalar<'input, 'de> for &'input astral_yaml::Scalar<'de> {
    fn value(self) -> &'input str {
        &self.value
    }

    fn borrowed(self) -> Option<&'de str> {
        match &self.value {
            Cow::Borrowed(text) => Some(text),
            Cow::Owned(_) => None,
        }
    }

    fn resolved_type(self) -> ScalarType {
        self.resolved_type
    }

    fn style(self) -> ScalarStyle {
        self.style
    }

    fn span(self) -> Option<Span> {
        Some(self.span)
    }
}

#[cfg(feature = "editable")]
#[derive(Clone, Copy)]
pub(super) struct EditedScalar<'de> {
    value: &'de str,
    style: ScalarStyle,
    tag: Option<&'de str>,
    span: Option<Span>,
}

#[cfg(feature = "editable")]
impl<'input, 'de: 'input> Scalar<'input, 'de> for EditedScalar<'de> {
    fn value(self) -> &'input str {
        self.value
    }

    fn borrowed(self) -> Option<&'de str> {
        Some(self.value)
    }

    fn resolved_type(self) -> ScalarType {
        // Both the original document and inserted fragments come from the parser.
        // Changes to presentation preserve the scalar type.
        astral_yaml::schema::resolve_scalar(self.value, self.style, self.tag)
            .expect("draft scalar matches its tag")
    }

    fn style(self) -> ScalarStyle {
        self.style
    }

    fn span(self) -> Option<Span> {
        self.span
    }
}
