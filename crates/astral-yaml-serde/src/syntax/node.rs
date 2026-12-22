use astral_yaml::comments::{AttachedComment, CommentPlacement};
use astral_yaml::{CollectionStyle, NodeId, ScalarStyle, Span};

/// An owned YAML node.
///
/// For an alias, comments and source ranges describe the `*name` expression.
/// Committed nodes use [`Span`] for `Location`. Nodes returned during an edit use
/// `Option<Span>` because inserted nodes have no original source range.
#[derive(Clone, Debug)]
pub struct Node<Location = Span> {
    pub(crate) span: Location,
    pub(crate) kind: NodeKind,
    pub(crate) anchor: Option<String>,
    pub(crate) tag: Option<String>,
    pub(crate) comments: Vec<Comment<Location>>,
}

/// The contents of a [`Node`]. Mapping entries are ordered, and their keys can
/// be any kind of YAML node.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind {
    /// Decoded text with its YAML presentation.
    Scalar {
        /// The text after YAML escapes and line folding have been applied.
        value: String,
        /// The scalar style retained by the editor.
        style: ScalarStyle,
    },
    /// A sequence of child nodes.
    Sequence {
        /// IDs in the current sequence order.
        items: Vec<NodeId>,
        /// The block or flow style of the sequence.
        style: CollectionStyle,
    },
    /// A mapping whose keys can themselves be collections.
    Mapping {
        /// Pairs of key and value IDs in the current entry order.
        entries: Vec<(NodeId, NodeId)>,
        /// The block or flow style of the mapping.
        style: CollectionStyle,
    },
    /// An alias to the node that defines its anchor.
    /// The alias name comes from that node's anchor.
    Alias {
        /// The anchored node, which can be an ancestor of the alias.
        target: NodeId,
    },
}

impl NodeKind {
    pub(super) fn collection_len_and_style(&self) -> Option<(usize, CollectionStyle)> {
        match self {
            Self::Sequence { items, style } => Some((items.len(), *style)),
            Self::Mapping { entries, style } => Some((entries.len(), *style)),
            Self::Scalar { .. } | Self::Alias { .. } => None,
        }
    }

    /// Compare stored styles for nodes of the same kind. Aliases have no style.
    pub(super) fn same_style(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Scalar { style: a, .. }, Self::Scalar { style: b, .. }) => a == b,
            (Self::Sequence { style: a, .. }, Self::Sequence { style: b, .. })
            | (Self::Mapping { style: a, .. }, Self::Mapping { style: b, .. }) => a == b,
            _ => false,
        }
    }

    /// Append structural child IDs in source order.
    pub(super) fn append_children_to(&self, children: &mut Vec<NodeId>) {
        match self {
            Self::Sequence { items, .. } => children.extend(items),
            Self::Mapping { entries, .. } => {
                for &(key, value) in entries {
                    children.extend([key, value]);
                }
            }
            Self::Scalar { .. } | Self::Alias { .. } => {}
        }
    }

    /// Relocate structural child IDs when inserting a serialized tree.
    pub(super) fn remap_children(&mut self, map: impl Fn(NodeId) -> NodeId) {
        match self {
            Self::Sequence { items, .. } => {
                for item in items {
                    *item = map(*item);
                }
            }
            Self::Mapping { entries, .. } => {
                for (key, value) in entries {
                    *key = map(*key);
                    *value = map(*value);
                }
            }
            Self::Scalar { .. } | Self::Alias { .. } => {}
        }
    }
}

/// A comment attached to a [`Node`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Comment<Location = Span> {
    pub(crate) text: String,
    pub(crate) placement: CommentPlacement,
    pub(crate) position: CommentPosition,
    // Distinguishes an inline comment on a comma (including a trailing
    // comma) from one on a property or closing delimiter.
    pub(super) on_comma: bool,
    pub(crate) span: Location,
}

/// Where a comment appears within its node's syntax.
///
/// This is separate from [`CommentPlacement`]. A comment between a node's
/// properties and content can still have trailing placement. Rendering may move
/// these headers, but detached comments stay before their named child.
///
/// [`Comment::position`] identifies children by [`NodeId`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommentPosition {
    /// Before the node's properties and content.
    Before,
    /// Between the node's properties and its content.
    Header,
    /// An inline comment after a flow collection's opening delimiter.
    Opening,
    /// A collection-owned comment before an item or mapping key.
    BeforeChild(NodeId),
    /// After the node's content.
    After,
}

impl Comment {
    pub(super) fn from_attached(
        nodes: &[Node],
        owner: NodeId,
        attached: &AttachedComment<'_>,
        content_start: usize,
    ) -> Self {
        let node = &nodes[owner.index()];
        let at = attached.comment.span.start();
        let mut on_comma = false;
        let position = if at < node.span.start() || (node.span.is_empty() && at < content_start) {
            CommentPosition::Before
        } else if at < content_start {
            CommentPosition::Header
        } else if attached.placement == CommentPlacement::Detached
            || (attached.placement == CommentPlacement::Inline
                && at < node.span.end()
                && matches!(
                    node.kind,
                    NodeKind::Sequence {
                        style: CollectionStyle::Flow,
                        ..
                    } | NodeKind::Mapping {
                        style: CollectionStyle::Flow,
                        ..
                    }
                ))
        {
            let (index, following) = match &node.kind {
                NodeKind::Sequence { items, .. } => {
                    let index = items.partition_point(|id| nodes[id.index()].span.start() <= at);
                    (index, items.get(index).copied())
                }
                NodeKind::Mapping { entries, .. } => {
                    let index =
                        entries.partition_point(|&(key, _)| nodes[key.index()].span.start() <= at);
                    (index, entries.get(index).map(|&(key, _)| key))
                }
                _ => (0, None),
            };
            if attached.placement == CommentPlacement::Inline && index == 0 {
                CommentPosition::Opening
            } else {
                on_comma = attached.placement == CommentPlacement::Inline;
                following.map_or(CommentPosition::After, CommentPosition::BeforeChild)
            }
        } else {
            CommentPosition::After
        };
        Self {
            text: attached.comment.text.to_owned(),
            placement: attached.placement,
            position,
            on_comma,
            span: attached.comment.span,
        }
    }
}

impl Node {
    pub(super) fn from_parsed(node: astral_yaml::Node<'_>) -> Self {
        let anchor = node.anchor().map(|anchor| anchor.name().to_owned());
        let tag = node.tag().map(|property| property.value.to_string());
        let kind = match node.kind {
            astral_yaml::NodeKind::Scalar(scalar) => NodeKind::Scalar {
                value: scalar.value.into_owned(),
                style: scalar.style,
            },
            astral_yaml::NodeKind::Sequence { items, style } => NodeKind::Sequence {
                items: items.into_vec(),
                style,
            },
            astral_yaml::NodeKind::Mapping { entries, style } => NodeKind::Mapping {
                entries: entries
                    .into_iter()
                    .map(|entry| (entry.key, entry.value))
                    .collect(),
                style,
            },
            astral_yaml::NodeKind::Alias { target, .. } => NodeKind::Alias { target },
        };
        Self {
            span: node.span,
            kind,
            anchor,
            tag,
            comments: Vec::new(),
        }
    }
}

impl<Location> Node<Location> {
    pub(super) fn has_properties(&self) -> bool {
        self.tag.is_some() || self.anchor.is_some()
    }

    /// Map node and comment locations without changing the syntax or node IDs.
    pub(super) fn map_locations<Target>(self, map: impl Fn(Location) -> Target) -> Node<Target> {
        Node {
            span: map(self.span),
            kind: self.kind,
            anchor: self.anchor,
            tag: self.tag,
            comments: self
                .comments
                .into_iter()
                .map(|comment| Comment {
                    span: map(comment.span),
                    text: comment.text,
                    placement: comment.placement,
                    position: comment.position,
                    on_comma: comment.on_comma,
                })
                .collect(),
        }
    }

    /// Move comments before a removed child to the following child or the collection's end.
    pub(super) fn retarget_child_comments(&mut self, removed: NodeId, following: Option<NodeId>) {
        for comment in &mut self.comments {
            if comment.position == CommentPosition::BeforeChild(removed) {
                comment.position =
                    following.map_or(CommentPosition::After, CommentPosition::BeforeChild);
            }
        }
    }

    /// A separator before the first surviving child has no preceding token.
    /// Its comment can use the opening delimiter instead.
    pub(super) fn resolve_commas(&mut self) {
        for comment in self.comments.iter_mut().filter(|comment| comment.on_comma) {
            let first = match &self.kind {
                NodeKind::Sequence { items, .. } => items.first().copied(),
                NodeKind::Mapping { entries, .. } => entries.first().map(|&(key, _)| key),
                _ => {
                    comment.on_comma = false;
                    continue;
                }
            };
            if first.is_none_or(|id| comment.position == CommentPosition::BeforeChild(id)) {
                comment.on_comma = false;
                comment.position = CommentPosition::Opening;
            }
        }
    }

    /// Return the node's contents.
    #[must_use]
    pub fn kind(&self) -> &NodeKind {
        &self.kind
    }

    /// Return the node's source range.
    ///
    /// During an edit, this is the original range, even after replacement. Newly
    /// inserted nodes have no source range. The committed document has fresh ranges.
    #[must_use]
    pub fn span(&self) -> Location
    where
        Location: Copy,
    {
        self.span
    }

    /// Return the node's anchor name, if any.
    #[must_use]
    pub fn anchor(&self) -> Option<&str> {
        self.anchor.as_deref()
    }

    /// Return the node's expanded YAML tag, if any.
    #[must_use]
    pub fn tag(&self) -> Option<&str> {
        self.tag.as_deref()
    }

    /// Return this node's own comments in their current order, excluding its descendants'
    /// comments.
    #[must_use]
    pub fn comments(&self) -> &[Comment<Location>] {
        &self.comments
    }
}

impl<Location> Comment<Location> {
    /// The text, placement, and position compared across edits, independent of source spans.
    pub(super) fn attachment(&self) -> (&str, CommentPlacement, CommentPosition, bool) {
        (&self.text, self.placement, self.position, self.on_comma)
    }

    /// Return the comment text, excluding `#` and the line break.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Return the comment's placement relative to the node that owns it.
    #[must_use]
    pub fn placement(&self) -> CommentPlacement {
        self.placement
    }

    /// Return the comment's position within its node.
    #[must_use]
    pub fn position(&self) -> CommentPosition {
        self.position
    }

    /// Return the comment's source range.
    /// During an edit, retained comments keep their original ranges and new comments
    /// have no range. The committed document has fresh ranges.
    #[must_use]
    pub fn span(&self) -> Location
    where
        Location: Copy,
    {
        self.span
    }
}
