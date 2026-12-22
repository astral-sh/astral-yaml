use crate::schema::ScalarType;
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
    pub(crate) const fn empty(offset: usize) -> Self {
        Self {
            start: offset,
            end: offset,
        }
    }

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

/// The kind of a YAML collection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Collection {
    /// A YAML sequence.
    Sequence,
    /// A YAML mapping.
    Mapping,
}

/// The presentation style of a collection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CollectionStyle {
    /// Entries are separated by indentation and line breaks.
    Block,
    /// Entries appear inside `[]` or `{}`, separated by commas.
    Flow,
}

/// A decoded scalar. See [`Node::scalar_span`] for its source range.
#[derive(Clone, Debug, PartialEq)]
pub struct Scalar<'source> {
    /// Text after YAML quoting, escaping, and line folding have been applied.
    pub value: Cow<'source, str>,
    /// The presentation used to spell the value in the source.
    pub style: ScalarStyle,
    /// The type resolved by the core schema. Application tags preserve the text
    /// as a string and remain available on [`Node::tag`].
    pub resolved_type: ScalarType,
}

impl Scalar<'_> {
    pub(crate) fn empty() -> Self {
        Self {
            value: Cow::Borrowed(""),
            style: ScalarStyle::Plain,
            resolved_type: ScalarType::Null,
        }
    }
}

/// An anchor name and its position in the source.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Anchor<'source> {
    pub(crate) name: &'source str,
    pub(crate) start: usize,
}

impl<'source> Anchor<'source> {
    /// The name following the `&` indicator.
    #[must_use]
    pub const fn name(self) -> &'source str {
        self.name
    }

    /// The range of the anchor, including the `&` indicator.
    #[must_use]
    pub const fn span(self) -> Span {
        Span {
            start: self.start,
            end: self.start.saturating_add(1 + self.name.len()),
        }
    }
}

/// An expanded tag and its source range.
/// Percent escapes in tag URIs retain their original spelling.
#[derive(Clone, Debug, PartialEq)]
pub struct Property<'source> {
    /// The tag after expanding its handle.
    pub value: Cow<'source, str>,
    /// The original spelling, including the leading `!`.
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

/// Node content. Aliases retain identity without expanding their targets.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind<'source> {
    /// A scalar's text, presentation, and resolved type.
    Scalar(Scalar<'source>),
    /// An ordered collection of nodes.
    Sequence {
        /// Item IDs in source order.
        items: Box<[NodeId]>,
        /// The enclosing sequence's presentation.
        style: CollectionStyle,
    },
    /// Key-value pairs in source order.
    Mapping {
        /// Entries in source order, with unique keys.
        entries: Box<[Entry]>,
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

impl NodeKind<'_> {
    pub(crate) fn mapping_entries(&self) -> Option<&[Entry]> {
        match self {
            Self::Mapping { entries, .. } => Some(entries),
            _ => None,
        }
    }
}

/// A syntax node, including any anchor and tag properties.
#[derive(Clone, Debug, PartialEq)]
pub struct Node<'source> {
    /// The source range covering both the node's properties and its content.
    pub span: Span,
    pub(crate) properties: Properties<'source>,
    /// Scalar or collection contents, or a reference to an anchored node.
    pub kind: NodeKind<'source>,
}

// A lone anchor starts at the beginning of its node. For scalars the
// borrowed slice also includes any separation before the token, so its
// length tells us where the token starts, even across comment lines.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Properties<'source> {
    Anchor(&'source str),
    Tag(Option<Box<Tagged<'source>>>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tagged<'source> {
    pub(crate) tag: Property<'source>,
    pub(crate) anchor: Option<Anchor<'source>>,
    pub(crate) scalar_offset: usize,
}

impl<'source> Node<'source> {
    /// The anchor introduced on this node, if present.
    #[must_use]
    pub fn anchor(&self) -> Option<Anchor<'source>> {
        match &self.properties {
            Properties::Anchor(prefix) => {
                let end = prefix
                    .bytes()
                    .position(crate::parser::is_space)
                    .unwrap_or(prefix.len());
                Some(Anchor {
                    name: &prefix[..end],
                    start: self.span.start,
                })
            }
            Properties::Tag(tag) => tag.as_ref().and_then(|tag| tag.anchor),
        }
    }

    /// The explicit tag on this node, if present.
    #[must_use]
    pub fn tag(&self) -> Option<&Property<'source>> {
        match &self.properties {
            Properties::Tag(Some(tagged)) => Some(&tagged.tag),
            _ => None,
        }
    }

    /// The scalar token, including its delimiters and excluding node properties.
    /// Returns `None` for collections and aliases.
    ///
    /// Omitted content has a zero-width span before trailing separation and
    /// comments. For example, in `key: # comment` it starts just after the colon.
    #[inline]
    #[must_use]
    pub fn scalar_span(&self) -> Option<Span> {
        if !matches!(self.kind, NodeKind::Scalar(_)) {
            return None;
        }
        let offset = match &self.properties {
            Properties::Tag(None) => return Some(self.span),
            Properties::Anchor(prefix) => 1 + prefix.len(),
            Properties::Tag(Some(tagged)) => tagged.scalar_offset,
        };
        Span::new(self.span.start.checked_add(offset)?, self.span.end)
    }

    /// The source ranges of the anchor and tag, in that order, when present.
    pub fn property_spans(&self) -> impl Iterator<Item = Span> {
        self.anchor()
            .map(Anchor::span)
            .into_iter()
            .chain(self.tag().map(|tag| tag.span))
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
    pub(crate) syntax: Syntax<'source, Node<'source>>,
    pub(crate) byte_order_marks: Box<[Span]>,
}

impl<'source> Stream<'source> {
    /// The complete UTF-8 input against which parser spans are measured.
    #[must_use]
    pub fn source(&self) -> &'source str {
        self.syntax.source()
    }

    /// Build a reusable map for spans from this stream.
    #[must_use]
    pub fn source_map(&self) -> SourceMap<'source> {
        SourceMap::new(self.source())
    }

    /// The range of the entire input, including leading and trailing trivia.
    #[must_use]
    pub fn span(&self) -> Span {
        self.syntax.span()
    }

    /// Documents in source order. An empty or comment-only stream has none.
    #[must_use]
    pub fn documents(&self) -> &[Document<'source>] {
        self.syntax.documents()
    }

    /// Comments in source order, including those outside any document.
    #[must_use]
    pub fn comments(&self) -> &[Comment<'source>] {
        &self.syntax.comments
    }

    /// All nodes across all documents. Use [`Self::node`] to follow a node ID.
    #[must_use]
    pub fn nodes(&self) -> &[Node<'source>] {
        &self.syntax.nodes
    }

    /// Consume the stream and return its node arena in ID order.
    #[must_use]
    pub fn into_nodes(self) -> Vec<Node<'source>> {
        self.syntax.nodes.into_vec()
    }

    /// Byte order marks at document boundaries, excluding any inside scalar content.
    #[must_use]
    pub fn byte_order_marks(&self) -> &[Span] {
        &self.byte_order_marks
    }

    /// Every explicit document end marker, including standalone stream suffixes.
    #[must_use]
    pub fn document_end_markers(&self) -> &[Span] {
        &self.syntax.document_end_markers
    }

    /// Returns a node when the ID lies within this stream's arena.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node<'source>> {
        self.syntax.node(id)
    }

    /// Resolves a source offset to a one-based line and Unicode column.
    #[must_use]
    pub fn position(&self, offset: usize) -> Option<Position> {
        Position::from_offset(self.source(), offset)
    }
}

// The parser exposes full nodes. Serde can also consume the same syntax
// with a smaller node layout when no node has properties.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq)]
pub struct Syntax<'source, N> {
    pub(crate) source: &'source str,
    pub(crate) nodes: Box<[N]>,
    pub(crate) documents: Box<[Document<'source>]>,
    pub(crate) comments: Box<[Comment<'source>]>,
    pub(crate) document_end_markers: Box<[Span]>,
}

impl<'source, N> Syntax<'source, N> {
    #[must_use]
    pub fn source(&self) -> &'source str {
        self.source
    }

    #[must_use]
    pub fn span(&self) -> Span {
        Span {
            start: 0,
            end: self.source.len(),
        }
    }

    #[must_use]
    pub fn documents(&self) -> &[Document<'source>] {
        &self.documents
    }

    #[inline]
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&N> {
        self.nodes.get(id.0)
    }
}

#[derive(Debug)]
struct CompactNode<'source> {
    kind: NodeKind<'source>,
    start: u32,
    end: u32,
}

#[doc(hidden)]
pub trait SyntaxNode<'source> {
    fn contents(&self) -> &NodeKind<'source>;
    fn span(&self) -> Span;

    fn scalar_span(&self) -> Option<Span> {
        matches!(self.contents(), NodeKind::Scalar(_)).then(|| self.span())
    }

    fn explicit_tag(&self) -> Option<&str> {
        None
    }

    fn properties_end(&self) -> usize {
        self.span().start()
    }
}

impl<'source> SyntaxNode<'source> for Node<'source> {
    #[inline]
    fn contents(&self) -> &NodeKind<'source> {
        &self.kind
    }

    #[inline]
    fn span(&self) -> Span {
        self.span
    }

    #[inline]
    fn scalar_span(&self) -> Option<Span> {
        self.scalar_span()
    }

    #[inline]
    fn explicit_tag(&self) -> Option<&str> {
        self.tag().map(|tag| tag.value.as_ref())
    }

    fn properties_end(&self) -> usize {
        self.property_spans()
            .map(Span::end)
            .max()
            .unwrap_or(self.span.start)
    }
}

impl<'source> SyntaxNode<'source> for CompactNode<'source> {
    #[inline]
    fn contents(&self) -> &NodeKind<'source> {
        &self.kind
    }

    #[inline]
    fn span(&self) -> Span {
        Span {
            start: self.start as usize,
            end: self.end as usize,
        }
    }
}

impl<'source> Stream<'source> {
    #[doc(hidden)]
    #[must_use]
    pub fn syntax(&self) -> &Syntax<'source, Node<'source>> {
        &self.syntax
    }

    #[doc(hidden)]
    pub fn try_compact(self) -> Result<Syntax<'source, impl SyntaxNode<'source>>, Self> {
        if u32::try_from(self.source().len()).is_err()
            || self
                .nodes()
                .iter()
                .any(|node| !matches!(node.properties, Properties::Tag(None)))
        {
            return Err(self);
        }

        let syntax = self.syntax;

        // Every span refers to this source, so both endpoints fit in u32.
        // Collecting from the owned arena lets Vec reuse the allocation.
        #[allow(clippy::cast_possible_truncation)]
        let nodes = syntax
            .nodes
            .into_vec()
            .into_iter()
            .map(|node| CompactNode {
                kind: node.kind,
                start: node.span.start as u32,
                end: node.span.end as u32,
            })
            .collect();

        Ok(Syntax {
            nodes,
            source: syntax.source,
            documents: syntax.documents,
            comments: syntax.comments,
            document_end_markers: syntax.document_end_markers,
        })
    }
}
