//! Comment attachment to syntax nodes.

use crate::{Budget, CollectionStyle, Comment, Document, Error, NodeId, NodeKind, Span, Stream};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow::{self, Break, Continue};
use std::ops::Range;

const DEFAULT_WORK_LIMIT: usize = 1_000_000;
const WORK_LIMIT_EXCEEDED: &str = "deserialization resource limit exceeded";

/// A comment's placement relative to the node that owns it.
/// Collecting the comment through an ancestor does not change its placement.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum CommentPlacement {
    /// Immediately precedes its node, field, or sequence item, without a blank line.
    Leading,
    /// Follows syntax on the same line, including a node's header.
    Inline,
    /// Follows the last child of a collection, or the document's root value.
    Trailing,
    /// Separated by a blank line, or otherwise belongs to the enclosing container.
    Detached,
}

/// A source comment and its placement, with text borrowed from the input.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct AttachedComment<'source> {
    /// Text excludes `#`. The span includes it and excludes the line break.
    pub comment: Comment<'source>,
    /// Placement relative to the direct owner, even in an ancestor's comment list.
    pub placement: CommentPlacement,
}

/// An index of comments and the nodes that own them within a document.
#[derive(Debug, Default)]
pub struct CommentIndex<'source> {
    ranges: HashMap<NodeId, Range<usize>>,
    comments: Vec<AttachedComment<'source>>,
    owners: Vec<NodeId>,
}

impl<'source> CommentIndex<'source> {
    /// Assign comments in `stream.documents()[document]` to their owning nodes.
    /// Use [`Self::with_work_budget`] to control or share the work limit.
    ///
    /// # Errors
    /// Returns an error if `document` is out of bounds or the work limit is exceeded.
    pub fn new(stream: &Stream<'source>, document: usize) -> Result<Self, Error> {
        Self::with_work_budget(stream, document, &Budget::new(DEFAULT_WORK_LIMIT))
    }

    /// Build a comment index using the remaining work allowance in a cell.
    /// The cell reflects work consumed even if indexing fails.
    ///
    /// # Errors
    /// Returns an error if `document` is out of bounds or `budget` is exhausted.
    pub fn with_budget(
        stream: &Stream<'source>,
        document: usize,
        budget: &Cell<usize>,
    ) -> Result<Self, Error> {
        let work = Budget::new(budget.get());
        let index = Self::with_work_budget(stream, document, &work);
        budget.set(work.remaining());
        index
    }

    /// Build a comment index using one unit per source line and syntax node.
    /// Each comment costs one unit, plus one per descent during owner lookup.
    /// Documents without comments consume no budget.
    ///
    /// # Errors
    /// Returns an error if `document` is out of bounds or `budget` is exhausted.
    pub fn with_work_budget(
        stream: &Stream<'source>,
        document: usize,
        budget: &Budget,
    ) -> Result<Self, Error> {
        let attached = Attachments::build(stream, document, budget)
            .map_err(|error| error.with_source(stream.source()))?;
        Ok(Self::index(attached))
    }

    fn index(Attachments { nodes, mut owned }: Attachments<'source>) -> Self {
        if owned.is_empty() {
            return Self::default();
        }
        owned.sort_by_key(|&(owner, _)| owner);

        // Preorder makes each subtree a contiguous interval. Store comments by owner
        // here. A wrapper sorts its subtree's comments into source order.
        let mut offsets = Vec::with_capacity(nodes.len() + 1);
        // Nodes without direct comments start at the next owner's offset.
        for (offset, &(owner, _)) in owned.iter().enumerate() {
            offsets.resize(owner + 1, offset);
        }
        offsets.resize(nodes.len() + 1, owned.len());
        let ranges = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id, offsets[index]..offsets[node.end]))
            .filter(|(_, range)| !range.is_empty())
            .collect();

        let owners = owned.iter().map(|(owner, _)| nodes[*owner].id).collect();

        Self {
            ranges,
            owners,
            comments: owned.into_iter().map(|(_, comment)| comment).collect(),
        }
    }

    /// Return comments owned by `id` and its descendants, grouped by owner.
    /// This grouping does not preserve source order across different owners.
    #[must_use]
    pub fn subtree(&self, id: NodeId) -> &[AttachedComment<'source>] {
        self.ranges
            .get(&id)
            .map_or(&[], |range| &self.comments[range.clone()])
    }

    /// Iterate over comments and their owning node IDs, visiting each comment once.
    pub fn direct(&self) -> impl Iterator<Item = (NodeId, &AttachedComment<'source>)> {
        self.owners.iter().copied().zip(&self.comments)
    }
}

/// Assign comments to their direct owners in source order.
/// Use [`CommentIndex`] to look up all comments in a subtree.
///
/// # Errors
/// Returns an error if the document is out of bounds or the work limit is exceeded.
pub fn attach<'source>(
    stream: &Stream<'source>,
    document: usize,
) -> Result<impl Iterator<Item = (NodeId, AttachedComment<'source>)> + use<'source>, Error> {
    let Attachments { nodes, owned } =
        Attachments::build(stream, document, &Budget::new(DEFAULT_WORK_LIMIT))
            .map_err(|error| error.with_source(stream.source()))?;
    Ok(owned
        .into_iter()
        .map(move |(owner, comment)| (nodes[owner].id, comment)))
}

#[derive(Default)]
struct Attachments<'source> {
    nodes: Vec<Node>,
    owned: Vec<(usize, AttachedComment<'source>)>,
}

impl<'source> Attachments<'source> {
    fn build(stream: &Stream<'source>, document: usize, budget: &Budget) -> Result<Self, Error> {
        let doc = stream
            .documents()
            .get(document)
            .ok_or_else(|| Error::new("document index out of bounds", stream.span()))?;
        let start = if document == 0 { 0 } else { doc.span.start() };
        let end = stream
            .documents()
            .get(document + 1)
            .map_or(stream.source().len(), |doc| doc.span.start());
        let comments = stream.comments();
        let comments = &comments[comments.partition_point(|c| c.span.start() < start)
            ..comments.partition_point(|c| c.span.start() < end)];
        if comments.is_empty() {
            return Ok(Self::default());
        }

        let mut tree = Tree {
            source: stream.source(),
            lines: Lines::new(stream.source(), start..end, budget)?,
            budget,
            nodes: Vec::with_capacity(32),
            slots: Vec::with_capacity(16),
        };
        budget.charge_at(1, doc.span, WORK_LIMIT_EXCEEDED)?;
        tree.push(stream, doc.root)?;
        if tree.nodes[0].span.is_empty() {
            // An empty document's header comments precede the place where its
            // content would appear, even though the empty token follows `---`.
            let at = skip_trivia(&stream.source()[..end], tree.nodes[0].span.end());
            tree.nodes[0].span = Span { start: at, end: at };
        }

        // A start marker can share its line with the root's children.
        // Only directives and end markers occupy an entire framing line.
        let mut marker_lines: Vec<_> = doc
            .directives
            .iter()
            .map(|d| tree.lines.line(d.span.start()))
            .collect();
        let ends = stream.document_end_markers();
        let ends = &ends[ends.partition_point(|span| span.start() < start)
            ..ends.partition_point(|span| span.start() < end)];
        marker_lines.extend(ends.iter().map(|span| tree.lines.line(span.start())));
        marker_lines.sort_unstable();

        let owned = comments
            .iter()
            .map(|comment| {
                let (owner, placement) = tree.owner(comment, doc, &marker_lines)?;

                Ok((
                    owner,
                    AttachedComment {
                        comment: *comment,
                        placement,
                    },
                ))
            })
            .collect::<Result<_, Error>>()?;
        Ok(Self {
            nodes: tree.nodes,
            owned,
        })
    }
}

struct Node {
    id: NodeId,
    span: Span,
    end: usize,
    collection: Option<Collection>,
}

struct Collection {
    start: usize,
    flow: bool,
    slots: Range<usize>,
}

#[derive(Default)]
struct Slot {
    start: usize,
    end: usize,
    key: Option<usize>,
    colon: Option<usize>,
    value: usize,
}

struct Tree<'source, 'budget> {
    source: &'source str,
    lines: Lines,
    budget: &'budget Budget,
    nodes: Vec<Node>,
    slots: Vec<Slot>,
}

impl Tree<'_, '_> {
    /// Charge the direct children before making room for the collection's slots.
    fn reserve_slots(
        &mut self,
        count: usize,
        children_per_slot: usize,
        span: Span,
    ) -> Result<Range<usize>, Error> {
        self.budget
            .charge_at(count * children_per_slot, span, WORK_LIMIT_EXCEEDED)?;
        let slots = self.slots.len()..self.slots.len() + count;
        self.slots.resize_with(slots.end, Slot::default);
        Ok(slots)
    }

    fn push(&mut self, stream: &Stream<'_>, id: NodeId) -> Result<usize, Error> {
        let node = stream.node(id).expect("syntax node belongs to stream");
        let index = self.nodes.len();
        self.nodes.push(Node {
            id,
            span: node.span,
            end: 0,
            collection: None,
        });

        let source = self.source;
        let collection = match &node.kind {
            NodeKind::Mapping { entries, style } => {
                // Reserve the parent's slots before appending any child slots.
                let slots = self.reserve_slots(entries.len(), 2, node.span)?;

                for (offset, entry) in entries.iter().enumerate() {
                    let key = self.push(stream, entry.key)?;
                    let value = self.push(stream, entry.value)?;
                    let value_span = &mut self.nodes[value].span;
                    if *style == CollectionStyle::Flow && value_span.is_empty() {
                        // Comments before the comma or closing delimiter belong to
                        // the omitted value. Use the delimiter to place them while
                        // keeping the public scalar span immediately after its indicator.
                        let at = skip_trivia(source, value_span.end());
                        *value_span = Span { start: at, end: at };
                    }
                    let end = entry.span.end().max(value_span.end());
                    self.slots[slots.start + offset] = Slot {
                        start: entry.span.start(),
                        end,
                        key: Some(key),
                        colon: entry.colon(source, self.nodes[key].span),
                        value,
                    };
                }

                // A compact mapping in a flow sequence has no closing brace of
                // its own. Its last slot also bounds the mapping's comments.
                if let Some(last) = self.slots[slots.clone()].last() {
                    self.nodes[index].span.end = node.span.end().max(last.end);
                }

                Some(Collection {
                    start: node.content_span(source).start(),
                    flow: *style == CollectionStyle::Flow,
                    slots,
                })
            }
            NodeKind::Sequence { items, style } => {
                let start = node.content_span(source).start();
                let slots = self.reserve_slots(items.len(), 1, node.span)?;
                let mut previous_end = start;

                for (offset, &item) in items.iter().enumerate() {
                    let value = self.push(stream, item)?;
                    let span = self.nodes[value].span;
                    let header = if *style == CollectionStyle::Block {
                        skip_trivia(self.source, previous_end)
                    } else {
                        span.start()
                    };
                    self.slots[slots.start + offset] = Slot {
                        start: header,
                        end: span.end(),
                        key: None,
                        colon: None,
                        value,
                    };
                    previous_end = span.end();
                }

                Some(Collection {
                    start,
                    flow: *style == CollectionStyle::Flow,
                    slots,
                })
            }
            NodeKind::Scalar(_) | NodeKind::Alias { .. } => None,
        };

        self.nodes[index].collection = collection;
        self.nodes[index].end = self.nodes.len();
        Ok(index)
    }

    fn owner(
        &self,
        comment: &Comment<'_>,
        doc: &Document<'_>,
        marker_lines: &[usize],
    ) -> Result<(usize, CommentPlacement), Error> {
        let at = comment.span.start();
        let mut index = 0;
        loop {
            self.budget
                .charge_at(1, comment.span, WORK_LIMIT_EXCEEDED)?;
            if index == 0 {
                if marker_lines.binary_search(&self.lines.line(at)).is_ok() {
                    return Ok((0, CommentPlacement::Inline));
                }
                // Document markers separate framing comments from the
                // root's children, regardless of their indentation.
                if doc.start_marker.is_some_and(|marker| at < marker.start())
                    || doc.end_marker.is_some_and(|marker| at >= marker.end())
                {
                    return Ok((0, self.placement(self.nodes[0].span, comment)));
                }
            }

            match self.owner_at(index, comment) {
                Break(owner) => return Ok(owner),
                Continue(child) => index = child,
            }
        }
    }

    /// Return the attachment or the next child to visit.
    fn owner_at(
        &self,
        index: usize,
        comment: &Comment<'_>,
    ) -> ControlFlow<(usize, CommentPlacement), usize> {
        let node = &self.nodes[index];
        let at = comment.span.start();
        let inline = self.lines.inline(at);
        let Some(collection) = &node.collection else {
            return Break((index, self.placement(node.span, comment)));
        };

        // An opening delimiter or property header separates the collection
        // from its children. Comments before that header cannot belong to a
        // child, including when they precede the collection's complete span.
        // Implicit block collections instead use indentation: an outdented prefix
        // belongs to the collection, while aligned prefixes belong to children.
        // Closing flow delimiters similarly bound the last child.
        let explicit_header = collection.flow || node.span.start() < collection.start;
        let outside_indentation =
            at < node.span.start() && self.lines.column(at) < self.lines.column(collection.start);
        if outside_indentation
            || (explicit_header && at < collection.start)
            || (collection.flow && at >= node.span.end())
        {
            return Break((index, self.placement(node.span, comment)));
        }

        let slots = &self.slots[collection.slots.clone()];
        let next = slots.partition_point(|slot| slot.start <= at);
        let previous = next.checked_sub(1).map(|i| &slots[i]);
        if let Some(slot) = previous
            && (at < slot.end || (inline && self.lines.line(slot.end) == self.lines.line(at)))
        {
            if let Some(key) = slot.key
                && (at < self.nodes[key].span.end() || slot.colon.is_some_and(|colon| at < colon))
            {
                return Continue(key);
            }

            let value = &self.nodes[slot.value];
            if at < value.span.start() && (inline || value.collection.is_none()) {
                return Break((slot.value, self.placement(value.span, comment)));
            }
            return Continue(slot.value);
        }

        let following = slots.get(next);
        if let Some(slot) = following
            && !inline
            && (collection.flow || self.lines.column(at) == self.lines.column(collection.start))
            && !self.lines.blank_between(comment.span.end(), slot.start)
        {
            return Break((slot.value, CommentPlacement::Leading));
        }

        if let Some(slot) = previous
            && let Some(child) = &self.nodes[slot.value].collection
            && !child.flow
            && self.lines.column(child.start) > self.lines.column(collection.start)
            && self.lines.column(at) >= self.lines.column(child.start)
        {
            return Continue(slot.value);
        }

        let placement = if inline {
            CommentPlacement::Inline
        } else if following.is_none()
            && previous.is_some_and(|slot| !self.lines.blank_between(slot.end, at))
        {
            CommentPlacement::Trailing
        } else {
            CommentPlacement::Detached
        };

        Break((index, placement))
    }

    fn placement(&self, span: Span, comment: &Comment<'_>) -> CommentPlacement {
        let at = comment.span.start();
        if self.lines.inline(at) {
            CommentPlacement::Inline
        } else if at < span.start() {
            if self.lines.blank_between(comment.span.end(), span.start()) {
                CommentPlacement::Detached
            } else {
                CommentPlacement::Leading
            }
        } else if self.lines.blank_between(span.end(), at) {
            CommentPlacement::Detached
        } else {
            CommentPlacement::Trailing
        }
    }
}

/// Skip whitespace and comments between YAML tokens.
#[doc(hidden)]
#[must_use]
pub fn skip_trivia(source: &str, mut at: usize) -> usize {
    let bytes = source.as_bytes();

    while let Some(&byte) = bytes.get(at) {
        if byte.is_ascii_whitespace() {
            at += 1;
        } else if byte == b'#' {
            at += memchr::memchr2(b'\r', b'\n', &bytes[at..]).unwrap_or(bytes.len() - at);
        } else {
            break;
        }
    }

    at
}

/// Horizontal separation before the first token or comment on a line.
/// The range starts after any byte order marks and includes spaces and tabs.
#[must_use]
pub fn line_prefix(line: &str) -> Span {
    let text = line.trim_start_matches('\u{feff}');
    Span {
        start: line.len() - text.len(),
        end: line.len() - text.trim_start_matches([' ', '\t']).len(),
    }
}

struct Line {
    start: usize,
    column: usize,
    content: usize,
    // Number of blank lines before this line.
    blanks: usize,
}

struct Lines {
    lines: Vec<Line>,
}

impl Lines {
    fn new(source: &str, range: Range<usize>, budget: &Budget) -> Result<Self, Error> {
        let bytes = &source.as_bytes()[..range.end];
        let mut result = Self {
            lines: Vec::with_capacity(32),
        };
        // A later bare document can start after indentation on its first line.
        let mut start = source[..range.start]
            .rfind(['\r', '\n'])
            .map_or(0, |i| i + 1);
        let mut blanks = 0;

        loop {
            budget.charge_at(1, Span { start, end: start }, WORK_LIMIT_EXCEEDED)?;
            let end = start
                + memchr::memchr2(b'\r', b'\n', &bytes[start..]).unwrap_or(bytes.len() - start);
            let prefix = line_prefix(&source[start..end]);
            let content = start + prefix.end();
            result.lines.push(Line {
                start,
                column: start + prefix.start(),
                content,
                blanks,
            });
            blanks += usize::from(content == end);

            if end == bytes.len() {
                break;
            }

            start = end + 1;
            if bytes[end] == b'\r' && bytes.get(start) == Some(&b'\n') {
                start += 1;
            }
        }

        Ok(result)
    }

    fn line(&self, at: usize) -> usize {
        self.lines.partition_point(|line| line.start <= at) - 1
    }

    fn column(&self, at: usize) -> usize {
        at.saturating_sub(self.lines[self.line(at)].column)
    }

    fn inline(&self, at: usize) -> bool {
        self.lines[self.line(at)].content < at
    }

    fn blank_between(&self, before: usize, after: usize) -> bool {
        let before = self.line(before);
        let after = self.line(after);
        after > before && self.lines[after].blanks > self.lines[before + 1].blanks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    #[test_case(5, true, 1; "successful index")]
    #[test_case(3, false, 0; "partial index")]
    fn indexing_updates_the_callers_cell(limit: usize, succeeds: bool, remaining: usize) {
        let stream = crate::parse("42 # note\n").unwrap();
        let budget = Cell::new(limit);
        assert_eq!(
            CommentIndex::with_budget(&stream, 0, &budget).is_ok(),
            succeeds
        );
        assert_eq!(budget.get(), remaining);
    }
}
