//! Build the source-preserving syntax tree from parser events.

use super::events::{CollectionStart, Event, EventKind, Events};
use super::{Header, ParseOptions, Result};
use crate::comments::{AttachedComment, CommentIndex};
use crate::{
    Budget, Collection, CollectionStyle, Document, Entry, Node, NodeId, NodeKind, Span, Stream,
    keys,
};
use std::cell::OnceCell;

const MAX_INITIAL_NODES: usize = 512 + 1;

pub(super) fn parse(source: &str, options: ParseOptions) -> Result<Stream<'_>> {
    let events = Events::for_tree(source, options)?;
    // Taper the estimate from one node per 8 bytes to one per 24. A
    // single large scalar should not size the entire arena.
    let capacity = (source.len() / 8 + 4)
        .min(source.len() / 12 + 16)
        .min(source.len() / 24 + 144)
        .min(MAX_INITIAL_NODES)
        .min(source.len())
        .min(options.max_nodes);
    let mut tree = Builder::new(events, capacity);
    let mut documents = Vec::new();
    while let Some((header, root)) = tree.events.start_document()? {
        let document = tree.document(header, root)?;
        // At EOF we know the exact number of documents in the stream.
        if tree.events.parser.pos == source.len() {
            documents.reserve_exact(1);
        }
        documents.push(document);
    }

    let parser = &mut tree.events.parser;
    parser.characters.finish(source, parser.pos)?;
    if !tree.deferred.is_empty() {
        keys::check_deferred(&tree.nodes, &tree.deferred, options)?;
    }
    Ok(tree.finish(documents))
}

/// A document indexed by event number. This is only needed for operations
/// that revisit nodes, such as following aliases or assigning comments.
#[derive(Debug)]
pub struct BufferedDocument<'source> {
    stream: Stream<'source>,
    deferred: Vec<NodeId>,
    start: usize,
    comments: OnceCell<Result<CommentIndex<'source>>>,
}

impl<'source> BufferedDocument<'source> {
    /// Return the node at the given document-relative index.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node<'source>> {
        self.stream.node(id)
    }

    /// Return the comments attached to a node and its descendants.
    ///
    /// # Errors
    /// Returns an error if indexing the comments exhausts the work budget.
    pub fn comments(&self, id: NodeId, budget: &Budget) -> Result<&[AttachedComment<'source>]> {
        let index = self
            .comments
            .get_or_init(|| CommentIndex::for_document(&self.stream, 0, self.start, budget))
            .as_ref()
            .map_err(|&error| error)?;
        Ok(index.subtree(id))
    }

    pub(super) fn check_keys(&self, limits: ParseOptions) -> Result<ParseOptions> {
        keys::check_deferred(self.stream.nodes(), &self.deferred, limits)
    }
}

pub(super) fn buffer(events: Events<'_>) -> Result<BufferedDocument<'_>> {
    let first = events.parser.pos == 0;
    let mut tree = Builder::new(events, 0);
    let (header, root) = tree.events.start_document()?.expect("active document");
    let document = tree.document(header, root)?;
    let deferred = std::mem::take(&mut tree.deferred);
    Ok(BufferedDocument {
        start: if first { 0 } else { document.span.start },
        comments: OnceCell::new(),
        stream: tree.finish(vec![document]),
        deferred,
    })
}

struct Builder<'source> {
    events: Events<'source>,
    nodes: Vec<Node<'source>>,
    deferred: Vec<NodeId>,
    document_base: usize,
}

impl<'source> Builder<'source> {
    fn new(events: Events<'source>, capacity: usize) -> Self {
        Self {
            events,
            nodes: Vec::with_capacity(capacity),
            deferred: Vec::new(),
            document_base: 0,
        }
    }

    fn finish(self, documents: Vec<Document<'source>>) -> Stream<'source> {
        let parser = self.events.parser;
        Stream {
            source: &parser.source[..parser.pos],
            nodes: self.nodes,
            documents,
            comments: parser.comments,
            byte_order_marks: parser.byte_order_marks,
            document_end_markers: parser.document_end_markers,
        }
    }

    fn document(
        &mut self,
        header: Header<'source>,
        root: Event<'source>,
    ) -> Result<Document<'source>> {
        self.document_base = self.nodes.len();
        let root = self.node(root)?.expect("document starts with a node");
        let end_marker = self.events.end_document()?;
        let end = end_marker.map_or(self.nodes[root.0].span.end, |span| span.end);
        Ok(Document {
            span: Span {
                start: header.start,
                end,
            },
            root,
            start_marker: header.start_marker,
            end_marker,
            directives: header.directives,
        })
    }

    #[expect(
        clippy::inline_always,
        reason = "Keep scalar nodes out of the recursive collection frame"
    )]
    #[inline(always)]
    fn node(&mut self, event: Event<'source>) -> Result<Option<NodeId>> {
        let kind = match event.kind {
            EventKind::End => return Ok(None),
            EventKind::Scalar(scalar) => NodeKind::Scalar(scalar),
            EventKind::Alias { name, target } => NodeKind::Alias {
                name,
                target: NodeId(self.document_base + target),
            },
            EventKind::Collection(start) => return self.collection(event, start).map(Some),
        };
        Ok(Some(self.push(Node {
            span: event.span,
            properties: event.properties,
            kind,
        })))
    }

    #[inline(never)]
    fn collection(&mut self, event: Event<'source>, start: CollectionStart) -> Result<NodeId> {
        let style = start.style;
        // Assign the collection its event index before reading children so
        // an alias inside the collection can refer back to it.
        let sequence = start.kind == Collection::Sequence;
        let kind = if sequence {
            NodeKind::Sequence {
                items: Box::default(),
                style,
            }
        } else {
            NodeKind::Mapping {
                entries: Box::default(),
                style,
            }
        };
        let id = self.push(Node {
            span: event.span,
            properties: event.properties,
            kind,
        });
        let (kind, span) = if sequence {
            self.sequence(style)?
        } else {
            self.mapping(style)?
        };
        let node = &mut self.nodes[id.0];
        node.span = span;
        node.kind = kind;

        if let Some(entries) = self.nodes[id.0].kind.mapping_entries()
            && !keys::check_immediate(&self.nodes, entries.iter().map(|entry| entry.key))?
        {
            self.deferred.push(id);
        }
        Ok(id)
    }

    fn sequence(&mut self, style: CollectionStyle) -> Result<(NodeKind<'source>, Span)> {
        let mut items = Children::Empty;
        loop {
            let event = self.events.next_event()?;
            let span = event.span;
            let Some(item) = self.node(event)? else {
                return Ok((
                    NodeKind::Sequence {
                        items: items.finish(),
                        style,
                    },
                    span,
                ));
            };
            items.push(item);
        }
    }

    fn mapping(&mut self, style: CollectionStyle) -> Result<(NodeKind<'source>, Span)> {
        let mut entries = Children::Empty;
        loop {
            let event = self.events.next_event()?;
            let start = event.entry_start;
            let span = event.span;
            let Some(key) = self.node(event)? else {
                return Ok((
                    NodeKind::Mapping {
                        entries: entries.finish(),
                        style,
                    },
                    span,
                ));
            };
            let event = self.events.next_event()?;
            let value = self.node(event)?.expect("each mapping key has a value");
            entries.push(Entry {
                key,
                value,
                span: Span {
                    start,
                    end: self.nodes[value.0].span.end,
                },
            });
        }
    }

    #[inline]
    fn push(&mut self, node: Node<'source>) -> NodeId {
        let id = NodeId(self.nodes.len());
        if self.nodes.len() == self.nodes.capacity() {
            self.grow_and_push(node);
        } else {
            self.nodes.push(node);
        }
        id
    }

    #[cold]
    fn grow_and_push(&mut self, node: Node<'source>) {
        let parser = &self.events.parser;
        let len = self.nodes.len();
        if parser.rest().len() < parser.source.len() / 4 {
            // Near EOF, avoid doubling the arena if only a few nodes remain.
            let additional = len.div_ceil(4).min(parser.options.max_nodes - len);
            self.nodes.reserve_exact(additional);
        } else if len == MAX_INITIAL_NODES {
            // Use the first few hundred nodes to estimate density. Bound
            // the estimate in case the rest is a single large scalar.
            let factor = parser.source.len().div_ceil(parser.pos.max(1)).clamp(2, 16);
            let capacity = (len * factor).min(parser.options.max_nodes);
            self.nodes.reserve_exact(capacity - len);
        }
        self.nodes.push(node);
    }
}

// Buffer up to three children so short collections need just one
// allocation of exactly the right size. Longer collections grow in a Vec.
enum Children<T> {
    Empty,
    One(T),
    Two(T, T),
    Three(T, T, T),
    Many(Vec<T>),
}

impl<T: Copy> Children<T> {
    #[inline]
    fn push(&mut self, child: T) {
        match *self {
            Self::Many(ref mut children) => children.push(child),
            Self::Empty => *self = Self::One(child),
            Self::One(first) => *self = Self::Two(first, child),
            Self::Two(first, second) => *self = Self::Three(first, second, child),
            Self::Three(first, second, third) => {
                let mut children = Vec::with_capacity(8);
                children.extend([first, second, third, child]);
                *self = Self::Many(children);
            }
        }
    }

    #[inline]
    fn finish(self) -> Box<[T]> {
        match self {
            Self::Empty => [].into(),
            Self::One(child) => [child].into(),
            Self::Two(first, second) => [first, second].into(),
            Self::Three(first, second, third) => [first, second, third].into(),
            Self::Many(children) => children.into_boxed_slice(),
        }
    }
}
