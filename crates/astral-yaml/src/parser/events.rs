//! Document and node events in source order. A mapping alternates keys and
//! values. An end event carries the span of the entire collection.

use super::{BlockEntry, Header, Parser, Result, new_parser};
use crate::model::Properties;
use crate::schema::{self, CoreType};
use crate::{
    Collection, CollectionStyle, Error, ParseOptions, Property, Scalar, ScalarStyle, Span,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct CollectionStart {
    pub(super) kind: Collection,
    pub(super) style: CollectionStyle,
    pub(super) indent: isize,
    pub(super) finish_line: bool,
}

#[derive(Debug)]
pub(super) enum EventKind<'source> {
    Scalar(Scalar<'source>),
    Alias { name: &'source str, target: usize },
    Collection(CollectionStart),
    End,
}

#[derive(Debug)]
pub(super) struct Event<'source> {
    pub(super) kind: EventKind<'source>,
    pub(super) span: Span,
    pub(super) index: usize,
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

    fn tag(&self) -> Option<&Property<'source>> {
        self.properties.tag()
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
    wrong_tag: bool,
    finish_line: bool,
}

/// A forward-only reader. Each call to `start_document` starts a root, and
/// `next_event` advances through its children until the matching end.
#[derive(Debug)]
pub(super) struct Events<'source> {
    pub(super) parser: Parser<'source>,
    frames: Vec<Frame>,
    buffered: Option<Event<'source>>,
    last_span: Span,
    previous_ended: bool,
    failed: Option<Error>,
}

impl<'source> Events<'source> {
    pub(super) fn for_tree(source: &'source str, options: ParseOptions) -> Result<Self> {
        Ok(Self {
            parser: new_parser(source, options)?,
            frames: Vec::new(),
            buffered: None,
            last_span: Span::default(),
            previous_ended: true,
            failed: None,
        })
    }

    pub(super) fn start_document(&mut self) -> Result<Option<(Header<'source>, Event<'source>)>> {
        let p = &mut self.parser;
        let Some(header) = p.document_start(self.previous_ended)? else {
            return Ok(None);
        };
        p.next_index = 0;
        let root = p.root(header.start_marker)?;
        Ok(Some((header, self.emit(root, 0))))
    }

    pub(super) fn end_document(&mut self) -> Result<Option<Span>> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let marker = self.parser.document_end()?;
        self.previous_ended = marker.is_some();
        Ok(marker)
    }

    #[inline]
    pub(super) fn next_event(&mut self) -> Result<Event<'source>> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        self.advance()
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
                    return Ok(self.close(self.last_span.end));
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
                    return Ok(self.close(self.last_span.end));
                }
                frame.state = State::BlockItem { first: false };
                p.block_entry(parent.cast_unsigned(), depth, BlockEntry::SequenceItem)?
            }
            State::FlowKey { first } => {
                if !p.more_flow(first, parent, b'}')? {
                    let end = p.pos;
                    return Ok(self.close(end));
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
                    return Ok(self.close(end));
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
                return Ok(self.close(self.last_span.end));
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
        self.emit(event, depth)
    }

    #[inline(never)]
    fn close(&mut self, end: usize) -> Event<'source> {
        let frame = self.frames.pop().expect("matching collection start");
        let span = Span {
            start: frame.start,
            end,
        };
        let p = &mut self.parser;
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
        end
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
            wrong_tag: false,
            finish_line: false,
        });
        Ok(pair)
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
