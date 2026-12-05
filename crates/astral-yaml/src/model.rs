use crate::{Position, SourceMap};
use std::borrow::Cow;

/// A half-open byte range.
///
/// Parser spans use offsets in the decoded UTF-8 input. [`crate::Source::original_span`]
/// converts them to offsets in the original encoded bytes.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
}

impl Span {
    /// Creates an ordered range. Source boundaries are checked by [`Self::slice`].
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Option<Self> {
        if start <= end {
            Some(Self { start, end })
        } else {
            None
        }
    }

    /// The inclusive start offset in bytes.
    #[must_use]
    pub const fn start(self) -> usize {
        self.start
    }

    /// The exclusive end offset in bytes.
    #[must_use]
    pub const fn end(self) -> usize {
        self.end
    }

    /// The number of bytes covered by this span.
    #[must_use]
    pub const fn len(self) -> usize {
        self.end - self.start
    }

    /// Returns whether the start and end offsets are equal.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Returns whether `other` lies entirely within this span.
    ///
    /// An empty span at either boundary is contained.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// Returns the covered text if both offsets are in bounds and on UTF-8 boundaries.
    #[must_use]
    pub fn slice(self, source: &str) -> Option<&str> {
        source.get(self.start..self.end)
    }

    /// Slices encoded input using a span returned by [`crate::Source::original_span`].
    #[must_use]
    pub fn slice_bytes(self, source: &[u8]) -> Option<&[u8]> {
        source.get(self.start..self.end)
    }
}

/// An index into one parsed stream's node arena.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct NodeId(pub(crate) usize);

impl NodeId {
    /// Construct an index into a node arena.
    #[must_use]
    pub const fn from_index(index: usize) -> Self {
        Self(index)
    }

    /// Return the node's zero-based arena index.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0
    }
}

/// The presentation style of a scalar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarStyle {
    /// Unquoted text whose implicit type can depend on its spelling.
    Plain,
    /// Single-quoted text, where two adjacent quotes encode one quote.
    SingleQuoted,
    /// Double-quoted text, which supports backslash escapes.
    DoubleQuoted,
    /// A block introduced by `|` that preserves interior line breaks.
    Literal,
    /// A block introduced by `>` that folds ordinary adjacent lines together.
    Folded,
}

/// The presentation style of a collection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollectionStyle {
    /// Entries are separated by indentation and line breaks.
    Block,
    /// Entries appear inside `[]` or `{}`, separated by commas.
    Flow,
}

/// A decoded scalar and its source range.
#[derive(Clone, Debug, PartialEq)]
pub struct Scalar<'source> {
    /// Text after YAML quoting, escaping, and line folding have been applied.
    pub value: Cow<'source, str>,
    /// The presentation used to spell the value in the source.
    pub style: ScalarStyle,
    /// The scalar token, including its delimiters and excluding node properties.
    /// Omitted content has a zero-width span before its trailing separation and comments.
    /// For example, in `key: # comment` the span is immediately after the colon.
    pub span: Span,
}

impl Scalar<'_> {
    /// The scalar spelling and any separation needed to terminate it.
    ///
    /// An under-indented tab can end a block scalar before a comment or
    /// empty line. Removing that tab can make the line part of the value.
    /// Pass the source of the stream that contains this scalar.
    #[must_use]
    pub fn protected_span(&self, source: &str) -> Span {
        let mut span = self.span;
        if matches!(self.style, ScalarStyle::Literal | ScalarStyle::Folded)
            && let Some(suffix) = source.get(span.end..)
        {
            let rest = suffix.trim_start_matches(' ');
            if rest.starts_with('\t') {
                span.end = source.len() - rest.trim_start_matches([' ', '\t']).len();
            }
        }
        span
    }

    pub(crate) fn empty(offset: usize) -> Self {
        Self {
            value: Cow::Borrowed(""),
            style: ScalarStyle::Plain,
            span: Span {
                start: offset,
                end: offset,
            },
        }
    }
}

impl ScalarStyle {
    /// Whether appending a line break after this spelling preserves the value.
    /// A clipped or kept block scalar can treat the break as content.
    #[must_use]
    pub fn can_append_break(self, spelling: &str) -> bool {
        !matches!(self, Self::Literal | Self::Folded)
            || spelling
                .split_ascii_whitespace()
                .next()
                .is_some_and(|header| header.contains('-'))
    }
}

/// An anchor name or expanded tag, with its source range.
/// Percent escapes in tag URIs retain their original spelling.
#[derive(Clone, Debug, PartialEq)]
pub struct Property<'source> {
    /// The name after `&`, or the tag after expanding its handle.
    pub value: Cow<'source, str>,
    /// The original spelling, including the leading `&` or `!`.
    pub span: Span,
}

/// A mapping entry. YAML keys can be collections.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    /// The key node in the stream's arena.
    pub key: NodeId,
    /// The value node, including an empty scalar if the value was omitted.
    pub value: NodeId,
    /// The source range covering the key and value.
    pub span: Span,
}

impl Entry {
    /// Whether the key has an explicit `?` indicator before its spelling.
    /// Pass the stream that contains this entry.
    #[must_use]
    pub fn is_explicit_key(&self, stream: &Stream<'_>) -> bool {
        stream
            .node(self.key)
            .is_some_and(|key| self.span.start != key.span.start)
    }

    /// The byte offset of the value indicator, if present.
    /// Pass the stream that contains this entry.
    ///
    /// Nested explicit keys can end at the same byte. Each entry owns only
    /// the separation up to its own value indicator.
    #[must_use]
    pub fn colon(&self, stream: &Stream<'_>) -> Option<usize> {
        let key = stream.node(self.key)?;
        let entry = stream.source().get(..self.span.end)?;
        let at = crate::comments::skip_trivia(entry, key.span.end);
        (entry.as_bytes().get(at) == Some(&b':')).then_some(at)
    }
}

/// Node content. Aliases retain identity without expanding their targets.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind<'source> {
    /// A scalar's text and presentation before schema resolution.
    Scalar(Scalar<'source>),
    /// An ordered collection of nodes.
    Sequence {
        /// Item IDs in source order.
        items: Vec<NodeId>,
        /// The enclosing sequence's presentation.
        style: CollectionStyle,
    },
    /// Key-value pairs in source order.
    Mapping {
        /// Entries as parsed, including repeated keys.
        entries: Vec<Entry>,
        /// The enclosing mapping's presentation.
        style: CollectionStyle,
    },
    /// A reference to the most recent preceding anchor with this name.
    Alias {
        /// The name after `*`.
        name: &'source str,
        /// The anchored node, which can be an ancestor of the alias.
        target: NodeId,
    },
}

/// A syntax node, including any anchor and tag properties.
#[derive(Clone, Debug, PartialEq)]
pub struct Node<'source> {
    /// The source range covering both the node's properties and its content.
    pub span: Span,
    /// The anchor introduced on this node, if present.
    pub anchor: Option<Property<'source>>,
    /// The explicit tag on this node, if present.
    pub tag: Option<Property<'source>>,
    /// Scalar or collection contents, or a reference to an anchored node.
    pub kind: NodeKind<'source>,
}

impl Node<'_> {
    /// Whether this node is enclosed in brackets or braces. A compact
    /// mapping in a flow sequence starts at its sole entry and has no braces.
    #[must_use]
    pub fn has_flow_delimiters(&self) -> bool {
        match &self.kind {
            NodeKind::Mapping {
                style: CollectionStyle::Flow,
                entries,
            } => entries
                .first()
                .is_none_or(|entry| entry.span.start != self.span.start),
            NodeKind::Sequence {
                style: CollectionStyle::Flow,
                ..
            } => true,
            _ => false,
        }
    }

    /// The spelling after tags, anchors, and intervening trivia.
    /// Pass the source of the stream that contains this node.
    #[must_use]
    pub fn content_span(&self, source: &str) -> Span {
        if let NodeKind::Scalar(scalar) = &self.kind {
            return scalar.span;
        }
        let properties_end = self
            .anchor
            .iter()
            .chain(&self.tag)
            .map(|property| property.span.end())
            .max();
        match properties_end {
            Some(end) => Span {
                start: crate::comments::skip_trivia(source, end).min(self.span.end),
                end: self.span.end,
            },
            None => self.span,
        }
    }
}

/// A comment's text and source range.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Comment<'source> {
    /// Includes `#` and excludes the line break.
    pub span: Span,
    /// Excludes `#` and the line break. Preserves whitespace after `#`.
    pub text: &'source str,
}

/// A directive line, excluding its trailing comment and line break.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Directive<'source> {
    /// The source range from `%` through the name or last argument.
    pub span: Span,
    /// The directive name without its leading `%`.
    pub name: &'source str,
    /// The arguments with their internal whitespace and without any trailing comment.
    pub arguments: &'source str,
}

/// One document in a YAML stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Document<'source> {
    /// Begins at the first directive, start marker, or root. An explicit end marker is included.
    pub span: Span,
    /// The root's arena ID. An empty document has an empty scalar as its root.
    pub root: NodeId,
    /// The three bytes of an explicit `---`, if present.
    pub start_marker: Option<Span>,
    /// The three bytes of the `...` that ends this document, if present.
    pub end_marker: Option<Span>,
    /// Directives preceding this document's start marker, in source order.
    pub directives: Vec<Directive<'source>>,
}

/// A parsed stream with flat ownership of all nodes, including cyclic aliases.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream<'source> {
    pub(crate) source: &'source str,
    pub(crate) nodes: Vec<Node<'source>>,
    pub(crate) documents: Vec<Document<'source>>,
    pub(crate) comments: Vec<Comment<'source>>,
    pub(crate) under_indented: Vec<usize>,
    pub(crate) byte_order_marks: Vec<Span>,
    pub(crate) document_end_markers: Vec<Span>,
}

impl<'source> Stream<'source> {
    /// The complete UTF-8 input against which parser spans are measured.
    #[must_use]
    pub fn source(&self) -> &'source str {
        self.source
    }

    /// Byte offsets of under-indented flow continuations, in source order.
    /// Strict parsing rejects these. Relaxed parsing records the first
    /// offending byte on each line, including tabs in quoted indentation.
    #[must_use]
    pub fn under_indented_flow_offsets(&self) -> &[usize] {
        &self.under_indented
    }

    /// Build a reusable map for spans from this stream.
    #[must_use]
    pub fn source_map(&self) -> SourceMap<'source> {
        SourceMap::new(self.source)
    }

    /// The range of the entire input, including leading and trailing trivia.
    #[must_use]
    pub fn span(&self) -> Span {
        Span {
            start: 0,
            end: self.source.len(),
        }
    }

    /// Documents in source order. An empty or comment-only stream has none.
    #[must_use]
    pub fn documents(&self) -> &[Document<'source>] {
        &self.documents
    }

    /// Comments in source order, including those outside any document.
    #[must_use]
    pub fn comments(&self) -> &[Comment<'source>] {
        &self.comments
    }

    /// All nodes across all documents. Use [`Self::node`] to follow a node ID.
    #[must_use]
    pub fn nodes(&self) -> &[Node<'source>] {
        &self.nodes
    }

    /// Consume the stream and return its node arena in ID order.
    #[must_use]
    pub fn into_nodes(self) -> Vec<Node<'source>> {
        self.nodes
    }

    /// Byte order marks at document boundaries, excluding any inside scalar content.
    #[must_use]
    pub fn byte_order_marks(&self) -> &[Span] {
        &self.byte_order_marks
    }

    /// Every explicit document end marker, including standalone stream suffixes.
    #[must_use]
    pub fn document_end_markers(&self) -> &[Span] {
        &self.document_end_markers
    }

    /// Returns a node when the ID lies within this stream's arena.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node<'source>> {
        self.nodes.get(id.0)
    }

    /// Resolves a source offset to a one-based line and Unicode column.
    #[must_use]
    pub fn position(&self, offset: usize) -> Option<Position> {
        Position::from_offset(self.source, offset)
    }
}
