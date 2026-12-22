//! Borrowed syntax used by the deserializer, from a parsed stream or a pending edit.

use crate::{AttachedComment, Error};
use astral_yaml::__private::{Syntax, SyntaxNode};
use astral_yaml::comments::CommentIndex;
use astral_yaml::schema::ScalarType;
use astral_yaml::{Budget, NodeId, ScalarStyle, Span};
use std::borrow::Cow;
use std::cell::OnceCell;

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

pub(super) struct Parsed<'input, 'de, N> {
    stream: &'input Syntax<'de, N>,
    document: usize,
    comments: OnceCell<Result<CommentIndex<'de>, astral_yaml::Error>>,
}

impl<'input, 'de, N> Parsed<'input, 'de, N> {
    pub(super) fn new(stream: &'input Syntax<'de, N>, document: usize) -> Self {
        Self {
            stream,
            document,
            comments: OnceCell::new(),
        }
    }
}

impl<'de, N: SyntaxNode<'de>> Input<'de> for Parsed<'_, 'de, N> {
    const UNIQUE_KEYS: bool = true;

    type Node<'input>
        = &'input N
    where
        Self: 'input,
        'de: 'input;
    type Entry = astral_yaml::Entry;

    #[inline]
    fn node(&self, id: NodeId) -> Result<Self::Node<'_>, Error> {
        Ok(self.stream.node(id).expect("ID belongs to this stream"))
    }

    fn comments(&self, id: NodeId, budget: &Budget) -> Result<Vec<AttachedComment<'de>>, Error> {
        let index = self
            .comments
            .get_or_init(|| self.stream.comment_index(self.document, budget));
        match index {
            Ok(index) => Ok(index.subtree(id).to_vec()),
            Err(error) => Err((*error).into()),
        }
    }
}

impl<'input, 'de: 'input, N: SyntaxNode<'de>> Node<'input, 'de> for &'input N {
    type Scalar = ParsedScalar<'input, 'de, &'input N>;
    type Entry = astral_yaml::Entry;

    #[inline]
    fn kind(self) -> Kind<'input, Self::Scalar, Self::Entry> {
        use astral_yaml::NodeKind as Parsed;

        match self.contents() {
            Parsed::Scalar(scalar) => Kind::Scalar(ParsedScalar { node: self, scalar }),
            Parsed::Sequence { items, .. } => Kind::Sequence { items },
            Parsed::Mapping { entries, .. } => Kind::Mapping { entries },
            Parsed::Alias { target, .. } => Kind::Alias { target: *target },
        }
    }

    fn tag(self) -> Option<&'input str> {
        self.explicit_tag()
    }

    fn span(self) -> Option<Span> {
        Some(SyntaxNode::span(self))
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

#[derive(Clone, Copy, Debug)]
pub(super) struct ParsedScalar<'input, 'de, N> {
    node: N,
    scalar: &'input astral_yaml::Scalar<'de>,
}

impl<'input, 'de, N: SyntaxNode<'de>> Scalar<'input, 'de> for ParsedScalar<'input, 'de, &'input N> {
    fn value(self) -> &'input str {
        &self.scalar.value
    }

    fn borrowed(self) -> Option<&'de str> {
        match &self.scalar.value {
            Cow::Borrowed(text) => Some(text),
            Cow::Owned(_) => None,
        }
    }

    fn resolved_type(self) -> ScalarType {
        self.scalar.resolved_type
    }

    fn style(self) -> ScalarStyle {
        self.scalar.style
    }

    fn span(self) -> Option<Span> {
        self.node.scalar_span()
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

#[cfg(test)]
mod tests {
    use super::{Budget, Input, Parsed};

    #[test]
    fn indexing_is_bounded_and_cached_including_failures() {
        let stream = astral_yaml::parse("42 # note\n").unwrap();
        let root = stream.documents()[0].root;
        let mut spans = Vec::new();

        // Two lines, one node, and one comment ownership record.
        for limit in 0..=4 {
            let budget = Budget::new(limit);
            let parsed = Parsed::new(stream.syntax(), 0);
            let result = parsed.comments(root, &budget);
            if limit == 4 {
                assert_eq!(result.unwrap().len(), 1);
                assert_eq!(budget.remaining(), 0);
                assert_eq!(parsed.comments(root, &budget).unwrap().len(), 1);
            } else {
                let error = result.unwrap_err();
                let budget = Budget::new(100);
                assert_eq!(parsed.comments(root, &budget).unwrap_err(), error);
                assert_eq!(budget.remaining(), 100);
                spans.push((
                    format!("budget {limit}: {}", error.message),
                    error.location.unwrap().span,
                ));
            }
        }
        insta::assert_snapshot!(astral_yaml_dev::span_snapshot(stream.source(), spans), @"
          |
        1 | 42 # note
          | ^^ ^^^^^^^ budget 1: deserialization resource limit exceeded
          | |  |
          | |  budget 3: deserialization resource limit exceeded
          | budget 0: deserialization resource limit exceeded
          | budget 2: deserialization resource limit exceeded
        ");
    }

    #[test]
    fn documents_without_comments_do_not_build_a_tree() {
        let stream = astral_yaml::parse("---\n1 # first\n---\n2\n").unwrap();
        let budget = Budget::new(0);
        let parsed = Parsed::new(stream.syntax(), 1);
        let root = stream.documents()[1].root;
        assert_eq!(parsed.comments(root, &budget).unwrap(), []);
    }
}
