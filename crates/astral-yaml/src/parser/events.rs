//! Document and node events in source order. A mapping alternates keys and
//! values. An end event carries the span of the entire collection.

pub use super::tree::BufferedDocument;
use super::{BlockEntry, Header, Parser, Result, new_parser, tree};
use crate::model::Properties;
use crate::schema::{self, CoreType};
use crate::{
    Collection, CollectionStyle, Error, ParseOptions, Property, Scalar, ScalarStyle, Span, keys,
};
use std::cell::OnceCell;

#[derive(Clone, Copy, Debug)]
pub struct CollectionStart {
    pub kind: Collection,
    pub style: CollectionStyle,
    pub(super) indent: isize,
    pub(super) finish_line: bool,
}

#[derive(Debug)]
pub enum EventKind<'source> {
    Scalar(Scalar<'source>),
    Alias { name: &'source str, target: usize },
    Collection(CollectionStart),
    End,
}

#[derive(Debug)]
pub struct Event<'source> {
    pub kind: EventKind<'source>,
    pub span: Span,
    pub index: usize,
    pub(super) properties: Properties<'source>,
    pub(super) entry_start: usize,
}

impl<'source> Event<'source> {
    #[inline]
    pub(super) fn new(span: Span, kind: EventKind<'source>) -> Self {
        Self {
            kind,
            span,
            index: 0,
            properties: Properties::Tag(None),
            entry_start: span.start,
        }
    }

    #[must_use]
    pub fn tag(&self) -> Option<&Property<'source>> {
        self.properties.tag()
    }

    #[must_use]
    pub fn scalar_span(&self) -> Option<Span> {
        self.properties.scalar_span(self.span)
    }

    fn json_key(&self) -> bool {
        matches!(
            self.kind,
            EventKind::Collection(_)
                | EventKind::Scalar(Scalar {
                    style: ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted,
                    ..
                })
        )
    }

    pub(super) fn is_collection(&self) -> bool {
        matches!(self.kind, EventKind::Collection(_))
    }
}

#[derive(Debug)]
enum State {
    BlockItem {
        first: bool,
    },
    BlockKey {
        first: bool,
    },
    BlockValue {
        start: usize,
        explicit: bool,
    },
    FlowItem {
        first: bool,
        previous: Option<usize>,
    },
    FlowKey {
        first: bool,
    },
    FlowValue {
        json: bool,
    },
    PairKey {
        explicit: bool,
        previous: usize,
    },
    PairValue {
        explicit: bool,
        previous: usize,
        json: bool,
    },
    PairEnd {
        previous: usize,
    },
}

#[derive(Debug)]
struct Frame {
    state: State,
    start: usize,
    index: usize,
    indent: isize,
    depth: usize,
    keys: usize,
    wrong_tag: bool,
    finish_line: bool,
}

#[derive(Debug)]
struct Key<'source> {
    scalar: Option<Scalar<'source>>,
    tag: Option<Box<Property<'source>>>,
    span: Span,
}

/// A forward-only reader. Each call to `next_document` starts a root, and
/// `next_event` advances through its children until the matching end.
#[derive(Debug)]
pub struct Events<'source> {
    pub(super) parser: Parser<'source>,
    frames: Vec<Frame>,
    buffered: Option<Event<'source>>,
    last_span: Span,
    previous_ended: bool,
    failed: Option<Error>,
    keys: Vec<Key<'source>>,
    needs_graph: bool,
    key_limits: Result<ParseOptions>,
    checkpoint: (usize, usize),
    document: OnceCell<Result<BufferedDocument<'source>>>,
}

impl<'source> Events<'source> {
    pub fn new(source: &'source str, options: ParseOptions) -> Result<Self> {
        Ok(Self::from_parser(new_parser(source, options, false, None)?))
    }

    pub(super) fn for_tree(source: &'source str, options: ParseOptions) -> Result<Self> {
        Ok(Self::from_parser(new_parser(source, options, true, None)?))
    }

    fn from_parser(parser: Parser<'source>) -> Self {
        Self {
            key_limits: Ok(parser.options),
            parser,
            frames: Vec::new(),
            buffered: None,
            last_span: Span::default(),
            previous_ended: true,
            failed: None,
            keys: Vec::new(),
            needs_graph: false,
            checkpoint: (0, 0),
            document: OnceCell::new(),
        }
    }

    pub(super) fn start_document(&mut self) -> Result<Option<(Header<'source>, Event<'source>)>> {
        let p = &mut self.parser;
        self.checkpoint = (p.pos, p.line_start);
        let Some(header) = p.document_start(self.previous_ended)? else {
            return Ok(None);
        };
        p.next_index = 0;
        let root = p.root(header.start_marker)?;
        Ok(Some((header, self.emit(root, 0))))
    }

    pub fn next_document(&mut self) -> Result<Option<Event<'source>>> {
        if let Some((_, root)) = self.start_document()? {
            return Ok(Some(root));
        }
        self.validate()?;
        Ok(None)
    }

    fn validate(&mut self) -> Result<()> {
        let p = &mut self.parser;
        p.characters.finish(p.source, p.pos)?;
        self.key_limits?;
        Ok(())
    }

    pub(super) fn end_document(&mut self) -> Result<Option<Span>> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let marker = self.parser.document_end()?;
        let suffix = self.parser.document_gap()?;
        self.previous_ended = marker.is_some() || suffix;
        if self.needs_graph {
            self.key_limits = self
                .key_limits
                .and_then(|limits| self.buffer_document()?.check_keys(limits));
            self.needs_graph = false;
        }
        self.document.take();
        Ok(marker)
    }

    pub fn finish_collection(&mut self, index: usize) -> Result<Span> {
        while self.frames.last().is_some_and(|frame| frame.index >= index) {
            self.next_event()?;
        }
        if let Some(error) = self.failed {
            return Err(error);
        }
        Ok(self.last_span)
    }

    pub fn finish_document(&mut self) -> Result<()> {
        self.finish_collection(0)?;
        self.end_document()?;
        self.validate()
    }

    // Single-document reads give syntax errors anywhere in the stream
    // precedence over character, key comparison, and document count errors.
    pub fn finish_stream(&mut self) -> Result<bool> {
        let mut multiple = false;
        loop {
            self.finish_collection(0)?;
            self.end_document()?;
            if self.next_document()?.is_none() {
                return Ok(multiple);
            }
            multiple = true;
        }
    }

    // A visitor can catch an error. Keep the first failure so that it
    // cannot resume in the middle of a malformed node.
    #[inline]
    pub fn next_event(&mut self) -> Result<Event<'source>> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        self.advance()
            .inspect_err(|&error| self.failed = Some(error))
    }

    #[expect(
        clippy::inline_always,
        reason = "Return scalar events directly to the caller"
    )]
    #[inline(always)]
    fn emit(&mut self, mut event: Event<'source>, depth: usize) -> Event<'source> {
        event.index = self.parser.next_index;
        self.parser.next_index += 1;
        if let EventKind::Collection(start) = event.kind {
            self.open(&event, start, depth);
        } else {
            self.last_span = event.span;
        }
        event
    }

    fn open(&mut self, event: &Event<'source>, start: CollectionStart, depth: usize) {
        let state = match (start.style, start.kind) {
            (CollectionStyle::Block, Collection::Sequence) => State::BlockItem { first: true },
            (CollectionStyle::Block, Collection::Mapping) => State::BlockKey { first: true },
            (CollectionStyle::Flow, Collection::Sequence) => State::FlowItem {
                first: true,
                previous: None,
            },
            (CollectionStyle::Flow, Collection::Mapping) => State::FlowKey { first: true },
        };
        let wrong_tag = event
            .tag()
            .and_then(|tag| CoreType::from_tag(&tag.value))
            .is_some_and(|core| !core.matches_collection(start.kind));
        self.frames.push(Frame {
            state,
            start: event.span.start,
            index: event.index,
            indent: start.indent,
            depth,
            keys: self.keys.len(),
            wrong_tag,
            finish_line: start.finish_line,
        });
    }

    fn advance(&mut self) -> Result<Event<'source>> {
        let p = &mut self.parser;
        let frame = self.frames.last_mut().expect("inside a collection");
        let parent = frame.indent;
        let depth = frame.depth + 1;
        let event = match frame.state {
            State::BlockKey { first } => {
                if !first && !p.more_block_entries(parent.cast_unsigned())? {
                    return self.close(self.last_span.end);
                }
                let start = p.pos;
                frame.state = State::BlockValue {
                    start,
                    explicit: p.indicator(b'?'),
                };
                let key = p.block_key(parent.cast_unsigned(), depth)?;
                return Ok(self.key(key, start, depth));
            }
            State::BlockValue { start, explicit } => {
                frame.state = State::BlockKey { first: false };
                p.block_value(
                    parent.cast_unsigned(),
                    depth,
                    start,
                    self.last_span.end,
                    explicit,
                )?
            }
            State::BlockItem { first } => {
                if !first && !p.more_block_items(parent.cast_unsigned())? {
                    return self.close(self.last_span.end);
                }
                frame.state = State::BlockItem { first: false };
                p.block_entry(parent.cast_unsigned(), depth, BlockEntry::SequenceItem)?
            }
            State::FlowKey { first } => {
                if !p.more_flow(first, parent, b'}')? {
                    let end = p.pos;
                    return self.close(end);
                }
                let start = p.pos;
                let key = p.flow_key(parent, depth)?;
                frame.state = State::FlowValue {
                    json: key.json_key(),
                };
                return Ok(self.key(key, start, depth));
            }
            State::FlowValue { json } => {
                frame.state = State::FlowKey { first: false };
                p.flow_space(parent)?;
                p.flow_value(json, self.last_span.end, b'}', parent, depth)?
            }
            State::FlowItem { first, previous } => {
                if let Some(previous) = previous {
                    p.flow_space(parent)?;
                    if p.byte() == Some(b':') {
                        p.check_depth(p.deepest_node + 1)?;
                        return Err(p.error("invalid implicit flow pair key"));
                    }
                    p.deepest_node = p.deepest_node.max(previous);
                }
                if !p.more_flow(first, parent, b']')? {
                    let end = p.pos;
                    return self.close(end);
                }
                frame.state = State::FlowItem {
                    first: false,
                    previous: None,
                };
                return self.flow_item(parent, depth);
            }
            State::PairKey { explicit, previous } => {
                let key = self.buffered.take().expect("compact pair key");
                frame.state = State::PairValue {
                    explicit,
                    previous,
                    json: key.json_key(),
                };
                return Ok(self.emit(key, depth - 1));
            }
            State::PairValue {
                explicit,
                previous,
                json,
            } => {
                frame.state = State::PairEnd { previous };
                p.flow_space(parent)?;
                p.check_depth(p.deepest_node + 1)?;
                if !explicit && !p.valid_implicit_key(frame.start) {
                    return Err(p.error("invalid implicit flow pair key"));
                }
                p.flow_value(json, self.last_span.end, b']', parent, depth)?
            }
            State::PairEnd { previous } => {
                p.reserve_element()?;
                p.deepest_node = p.deepest_node.max(previous);
                return self.close(self.last_span.end);
            }
        };
        Ok(self.emit(event, depth))
    }

    #[expect(
        clippy::inline_always,
        reason = "Avoid copying a key event before returning it"
    )]
    #[inline(always)]
    fn key(&mut self, mut event: Event<'source>, start: usize, depth: usize) -> Event<'source> {
        event.entry_start = start;
        if !self.parser.collect {
            self.keys.push(Key {
                scalar: match &event.kind {
                    EventKind::Scalar(scalar) => Some(scalar.clone()),
                    _ => None,
                },
                tag: event.tag().cloned().map(Box::new),
                span: event.span,
            });
        }
        self.emit(event, depth)
    }

    #[inline(never)]
    fn close(&mut self, end: usize) -> Result<Event<'source>> {
        let frame = self.frames.pop().expect("matching collection start");
        let span = Span {
            start: frame.start,
            end,
        };
        let p = &mut self.parser;
        if self.keys.len() > frame.keys {
            let keys = self.keys[frame.keys..].iter().map(|key| {
                key.scalar
                    .as_ref()
                    .map(|scalar| (scalar, key.tag.as_deref(), key.span))
            });
            if !keys::check_keys(keys)? {
                self.needs_graph = true;
            }
            self.keys.truncate(frame.keys);
        }

        // The tree consumer checks for duplicate keys at the end event.
        // A tag or line error at the same boundary comes after that check.
        if frame.wrong_tag {
            self.failed = Some(Error::new(schema::TAG_KIND_MISMATCH, span));
        } else if frame.finish_line {
            self.failed = p.finish_line().err();
        }
        self.last_span = span;
        let mut end = Event::new(span, EventKind::End);
        end.index = frame.index;
        Ok(end)
    }

    // A sequence item followed by ':' is a one-entry mapping. Buffer its
    // first event so the mapping start always precedes the key, including
    // when the key itself is a collection.
    fn flow_item(&mut self, parent: isize, depth: usize) -> Result<Event<'source>> {
        let p = &mut self.parser;
        if p.boundary() {
            return Err(p.error("unterminated flow sequence"));
        }
        let start = p.pos;
        let explicit = p.indicator(b'?');
        if explicit {
            p.pos += 1;
            p.flow_space(parent)?;
        } else if p.byte() == Some(b',') {
            return Err(p.error("empty flow sequence entry"));
        }

        let previous = std::mem::take(&mut p.deepest_node);
        let mut key = p.inline(CollectionStyle::Flow, parent, depth)?;
        let pair = if key.is_collection() {
            explicit || p.find_complex_key_colon::<true>(key.span.end).is_some()
        } else {
            p.flow_space(parent)?;
            explicit || p.byte() == Some(b':')
        };
        if !pair {
            if key.is_collection() {
                self.frames.last_mut().expect("flow sequence").state = State::FlowItem {
                    first: false,
                    previous: Some(previous),
                };
            } else {
                p.deepest_node = p.deepest_node.max(previous);
            }
            return Ok(self.emit(key, depth));
        }

        key.entry_start = start;
        self.buffered = Some(key);
        let mut pair = Event::new(
            Span::empty(start),
            EventKind::Collection(CollectionStart {
                kind: Collection::Mapping,
                style: CollectionStyle::Flow,
                indent: parent,
                finish_line: false,
            }),
        );
        pair.index = p.next_index;
        p.next_index += 1;
        // The key's properties were read before we discovered its parent.
        if let Some((_, index)) = &mut p.latest_anchor
            && *index == pair.index
        {
            *index = p.next_index;
        }
        self.frames.push(Frame {
            state: State::PairKey { explicit, previous },
            start,
            index: pair.index,
            indent: parent,
            depth,
            keys: self.keys.len(),
            wrong_tag: false,
            finish_line: false,
        });
        Ok(pair)
    }

    /// Build the current document once if a consumer needs random access.
    /// This leaves the reader in place and never visits earlier documents.
    #[cold]
    pub fn buffer_document(&self) -> Result<&BufferedDocument<'source>> {
        self.document
            .get_or_init(|| {
                let parser = new_parser(
                    self.parser.source,
                    self.parser.options,
                    true,
                    Some(self.checkpoint),
                )?;
                tree::buffer(Self::from_parser(parser))
            })
            .as_ref()
            .map_err(|&error| error)
    }
}

impl Parser<'_> {
    fn more_flow(&mut self, first: bool, parent: isize, closing: u8) -> Result<bool> {
        if !first {
            self.flow_space(parent)?;
            self.flow_separator(parent, closing)?;
        }
        if self.byte() == Some(closing) {
            self.pos += 1;
            Ok(false)
        } else {
            Ok(true)
        }
    }
}
