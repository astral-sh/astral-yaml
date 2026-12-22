use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;

use crate::model::{Properties, Syntax, Tagged};
use crate::schema::{self, CoreType, ScalarError};
use crate::{
    Anchor, Budget, Collection, CollectionStyle, Comment, Directive, Document, Entry, Error, Node,
    NodeId, NodeKind, Property, Scalar, ScalarStyle, Span, Stream,
};

type Result<T> = std::result::Result<T, Error>;

const MAX_INITIAL_NODES: usize = 512 + 1;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum YamlVersion {
    V1_0,
    V1_1,
    V1_2,
    HigherMinor,
}

impl YamlVersion {
    pub(crate) fn parse(arguments: &str) -> Option<Self> {
        let mut words = arguments.split_ascii_whitespace();
        let (major, minor) = words.next()?.split_once('.')?;
        if words.next().is_some()
            || major.trim_start_matches('0') != "1"
            || minor.is_empty()
            || !minor.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }

        // Version components can have leading zeros and no upper bound.
        Some(match minor.trim_start_matches('0') {
            "" => Self::V1_0,
            "1" => Self::V1_1,
            "2" => Self::V1_2,
            _ => Self::HigherMinor,
        })
    }
}

/// Resource limits and compatibility settings for parsing YAML.
#[derive(Clone, Copy, Debug)]
pub struct ParseOptions {
    /// Maximum number of nodes on a path from a document root, between 1 and 128.
    /// A scalar root uses one level. A sequence containing a scalar uses two.
    /// An alias is a leaf.
    pub max_depth: usize,

    /// Maximum number of nodes, comments, directives, BOMs, and end markers in a stream.
    /// Also bounds the number of child visits when comparing collection keys.
    pub max_nodes: usize,

    /// Maximum UTF-8 input length in bytes. The same limit applies separately to the
    /// total length of expanded shorthand tags in the stream and to tag
    /// bytes visited when comparing collection keys.
    pub max_input_bytes: usize,

    /// Allow continuation lines of flow sequences, flow mappings, and single-
    /// and double-quoted scalars to start at or before the indentation of
    /// their parent block collection. Plain scalar continuations still require
    /// indentation, even inside flow collections.
    ///
    /// Defaults to `false`, as required by [YAML 1.2.2 §8.2.3].
    ///
    /// [YAML 1.2.2 §8.2.3]: https://yaml.org/spec/1.2.2/#823-block-nodes
    pub allow_under_indented_flow_nodes: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_nodes: 1_000_000,
            max_input_bytes: 64 * 1024 * 1024,
            allow_under_indented_flow_nodes: false,
        }
    }
}

/// Parses a UTF-8 YAML stream with the default resource limits.
///
/// The [YAML core schema](https://yaml.org/spec/1.2.2/#103-core-schema)
/// determines scalar types and mapping key equality. Mapping keys must be
/// unique. Explicit core tags must match the node kind and scalar text.
///
/// # Errors
/// Returns a located error for invalid YAML or when the input exceeds the
/// [numeric limits] or a resource limit in [`ParseOptions`].
///
/// [numeric limits]: https://github.com/astral-sh/astral-yaml/blob/main/docs/conformance.md#numeric-limits
pub fn parse(source: &str) -> Result<Stream<'_>> {
    parse_with_options(source, ParseOptions::default())
}

/// Parses a UTF-8 YAML stream with the given parser options.
///
/// # Errors
/// Returns a located error for invalid YAML, invalid options, or an exceeded limit.
pub fn parse_with_options(source: &str, options: ParseOptions) -> Result<Stream<'_>> {
    let input_error = |message| Error::new(message, Span::default()).with_source(source);
    if !(1..=128).contains(&options.max_depth) {
        return Err(input_error("max_depth must be between 1 and 128"));
    }
    if source.len() > options.max_input_bytes {
        return Err(input_error("input byte limit exceeded"));
    }

    // Allow for short keys in small inputs. As indentation and scalar text
    // take up more of the source, taper the estimate from one node per
    // 8 bytes to one per 12, then one per 24 beyond 3 KiB. Cap it at a root
    // and 512 children so one large scalar doesn't size the arena.
    let node_capacity = (source.len() / 8 + 4)
        .min(source.len() / 12 + 16)
        .min(source.len() / 24 + 144)
        .min(MAX_INITIAL_NODES)
        .min(source.len())
        .min(options.max_nodes);

    Parser {
        source,
        pos: 0,
        options,
        nodes: Vec::with_capacity(node_capacity),
        comments: Vec::new(),
        anchors: HashMap::new(),
        tags: HashMap::new(),
        tag_bytes: Budget::new(options.max_input_bytes),
        byte_order_marks: Vec::new(),
        document_end_markers: Vec::new(),
        elements: Budget::new(options.max_nodes),
        deferred_keys: Vec::new(),
        deepest_node: 0,
        line_start: 0,
        lf_window: Cell::new(Span::default()),
        line_end_cache: Cell::new(None),
        colon_cache: Cell::new(None),
    }
    .stream()
    .map_err(|error| error.with_source(source))
}

struct Parser<'source> {
    source: &'source str,
    pos: usize,
    options: ParseOptions,
    nodes: Vec<Node<'source>>,
    comments: Vec<Comment<'source>>,
    anchors: HashMap<&'source str, NodeId>,
    tags: HashMap<&'source str, &'source str>,
    tag_bytes: Budget,
    byte_order_marks: Vec<Span>,
    document_end_markers: Vec<Span>,
    elements: Budget,
    deferred_keys: Vec<NodeId>,
    deepest_node: usize,
    line_start: usize,
    lf_window: Cell<Span>,
    line_end_cache: Cell<Option<Span>>,
    colon_cache: Cell<Option<KeyLookahead>>,
}

#[derive(Clone, Copy)]
struct KeyLookahead {
    start: usize,
    colon: Option<usize>,
    plain_end: Option<usize>,
}

#[derive(Clone, Copy)]
struct ReservedNode {
    id: NodeId,
    // Omitted content starts before any separation following the properties.
    property_end: usize,
}

/// The grammar following a block collection's entry indicator.
#[derive(Clone, Copy)]
enum BlockEntry {
    SequenceItem,
    ExplicitMapping,
    ImplicitMappingValue,
}

/// Whether a block sequence must be indented beyond its parent.
#[derive(Clone, Copy, Eq, PartialEq)]
enum SequenceIndent {
    Required,
    Optional,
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

impl<'source> Parser<'source> {
    #[cold]
    fn error(&self, message: &'static str) -> Error {
        Error::new(
            message,
            Span {
                start: self.pos,
                end: self.pos + self.rest().chars().next().map_or(0, char::len_utf8),
            },
        )
    }

    fn rest(&self) -> &'source str {
        &self.source[self.pos..]
    }

    fn byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.pos).copied()
    }

    fn next_byte(&self) -> Option<u8> {
        self.source.as_bytes().get(self.pos + 1).copied()
    }

    #[inline]
    fn column(&self) -> usize {
        self.pos - self.line_start
    }

    fn line_end(&self) -> usize {
        if let Some(line) = self.line_end_cache.get()
            && line.start <= self.pos
            && self.pos <= line.end
        {
            return line.end;
        }

        let end = memchr::memchr2(b'\r', b'\n', &self.source.as_bytes()[self.pos..])
            .map_or(self.source.len(), |n| self.pos + n);
        self.line_end_cache.set(Some(Span {
            start: self.line_start,
            end,
        }));
        end
    }

    fn spaces(&mut self) {
        while matches!(self.byte(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn newline(&mut self) -> bool {
        match self.byte() {
            Some(b'\r') => {
                self.pos += 1;
                if self.byte() == Some(b'\n') {
                    self.pos += 1;
                }
            }
            Some(b'\n') => self.pos += 1,
            _ => return false,
        }

        self.line_start = self.pos;
        true
    }

    fn reserve_element(&self) -> Result<()> {
        self.elements
            .try_charge(1)
            .ok_or_else(|| self.error("syntax element limit exceeded"))
    }

    fn comment(&mut self) -> Result<()> {
        self.reserve_element()?;

        let start = self.pos;
        self.pos = self.line_end();

        self.comments.push(Comment {
            span: Span {
                start,
                end: self.pos,
            },
            text: &self.source[start + 1..self.pos],
        });
        Ok(())
    }

    /// Advances to the next nonempty block line, preserving comments.
    fn block_space(&mut self) -> Result<()> {
        loop {
            self.spaces();
            if self.byte() == Some(b'#') {
                self.comment()?;
            }

            if self.newline() {
                continue;
            }

            return Ok(());
        }
    }

    #[inline]
    fn flow_space(&mut self, parent: isize) -> Result<()> {
        self.spaces();
        if !matches!(self.byte(), Some(b'#' | b'\r' | b'\n')) {
            return Ok(());
        }
        self.flow_lines(parent)
    }

    fn flow_lines(&mut self, parent: isize) -> Result<()> {
        if self.byte() == Some(b'#') {
            if self.pos > 0 && !is_space(self.source.as_bytes()[self.pos - 1]) {
                return Err(self.error("comments must be separated by whitespace"));
            }
            self.comment()?;
        }

        if !self.newline() {
            return Ok(());
        }
        self.block_space()?;

        if self.marker("---") || self.marker("...") {
            return Err(self.error("document marker inside flow collection"));
        }

        if !self.options.allow_under_indented_flow_nodes
            && self.byte().is_some()
            && signed(self.leading_spaces()) <= parent
        {
            return Err(self.error("flow continuation must be indented"));
        }

        Ok(())
    }

    #[inline]
    fn leading_spaces(&self) -> usize {
        self.source[self.line_start..]
            .bytes()
            .take_while(|&b| b == b' ')
            .count()
    }

    fn check_block_indentation(&self) -> Result<()> {
        if self.source.as_bytes()[self.line_start..self.pos].contains(&b'\t') {
            return Err(self.error("tab in block indentation"));
        }
        Ok(())
    }

    #[inline]
    fn document_boundary(&self) -> bool {
        match self.byte() {
            None => true,
            Some(b'-') => self.marker("---"),
            Some(b'.') => self.marker("..."),
            Some(0xef) => self.rest().starts_with('\u{feff}') && self.column() == 0,
            Some(_) => false,
        }
    }

    #[inline]
    fn finish_line(&mut self) -> Result<()> {
        if self.newline() {
            return self.block_space();
        }
        self.finish_line_with_separation()
    }

    fn finish_line_with_separation(&mut self) -> Result<()> {
        let before = self.pos;
        self.spaces();
        if self.byte() == Some(b'#') {
            if before == self.pos {
                return Err(self.error("a comment must be separated from its node"));
            }

            self.comment()?;
        }

        if self.newline() {
            self.block_space()
        } else if self.byte().is_none() {
            Ok(())
        } else {
            Err(self.error("unexpected content after node"))
        }
    }

    fn indicator(&self, b: u8) -> bool {
        self.byte() == Some(b) && self.next_byte().is_none_or(is_space)
    }

    #[inline]
    fn marker(&self, marker: &str) -> bool {
        self.column() == 0
            && self.rest().starts_with(marker)
            && self
                .source
                .as_bytes()
                .get(self.pos + marker.len())
                .is_none_or(|b| is_space(*b))
    }

    fn boundary(&self) -> bool {
        self.document_boundary() || (self.byte() == Some(b'%') && self.column() == 0)
    }

    #[inline]
    fn empty(&mut self, offset: usize) -> Result<NodeId> {
        self.reserve_element()?;
        let span = Span::empty(offset);
        Ok(self.push_node(span, NodeKind::Scalar(Scalar::empty())))
    }

    fn check_depth(&mut self, depth: usize) -> Result<()> {
        self.deepest_node = self.deepest_node.max(depth);
        if depth >= self.options.max_depth {
            Err(self.error("nesting limit exceeded"))
        } else {
            Ok(())
        }
    }

    fn document_prefixes(&mut self) -> Result<()> {
        loop {
            self.block_space()?;
            if self.column() != 0 || !self.rest().starts_with('\u{feff}') {
                return Ok(());
            }

            self.reserve_element()?;
            self.byte_order_marks.push(Span {
                start: self.pos,
                end: self.pos + 3,
            });
            self.pos += 3;
            self.line_start = self.pos;
        }
    }

    fn end_marker(&mut self) -> Result<Span> {
        self.reserve_element()?;
        let span = Span {
            start: self.pos,
            end: self.pos + 3,
        };

        self.document_end_markers.push(span);
        self.pos += 3;
        self.finish_line()?;
        Ok(span)
    }

    fn stream(mut self) -> Result<Stream<'source>> {
        let mut documents = Vec::new();
        let mut previous_ended = true;

        loop {
            self.document_prefixes()?;
            if self.byte().is_none() {
                break;
            }

            if self.marker("...") {
                self.end_marker()?;
                previous_ended = true;
                continue;
            }

            clear_document_table(&mut self.anchors);
            clear_document_table(&mut self.tags);

            let start = self.pos;
            if !previous_ended && self.byte() == Some(b'%') {
                return Err(self.error("directives require a preceding document end marker"));
            }

            let directives = self.directives()?;
            let start_marker = if self.marker("---") {
                let span = Span {
                    start: self.pos,
                    end: self.pos + 3,
                };

                self.pos += 3;
                self.spaces();
                if self.byte() == Some(b'#') {
                    self.comment()?;
                }

                if self.newline() {
                    self.block_space()?;
                } else if self.indicator(b'-')
                    || self.indicator(b'?')
                    || self.simple_colon().is_some()
                {
                    return Err(
                        self.error("block collections cannot start on the document marker line")
                    );
                }

                Some(span)
            } else {
                if !directives.is_empty() {
                    return Err(self.error("directives require a document start marker"));
                }

                if !previous_ended {
                    return Err(self.error("expected a document start marker"));
                }

                None
            };

            let root = if let Some(marker) = start_marker
                && self.boundary()
            {
                self.empty(marker.end)?
            } else {
                self.block(-1, 0, SequenceIndent::Required)?
            };

            let content_end = self.nodes[root.0].span.end;
            let end_marker = if self.marker("...") {
                Some(self.end_marker()?)
            } else {
                None
            };

            previous_ended = end_marker.is_some();
            // At EOF we know how many documents the stream contains. In
            // particular, a single document only needs one slot.
            if self.pos == self.source.len() {
                documents.reserve_exact(1);
            }
            documents.push(Document {
                span: Span {
                    start,
                    end: end_marker.map_or(content_end, |s| s.end),
                },
                root,
                start_marker,
                end_marker,
                directives,
            });
        }

        self.validate_characters()?;
        if !self.deferred_keys.is_empty() {
            crate::keys::check_deferred(&self.nodes, &self.deferred_keys, self.options)?;
        }

        Ok(Stream {
            syntax: Syntax {
                source: self.source,
                nodes: self.nodes.into_boxed_slice(),
                documents: documents.into_boxed_slice(),
                comments: self.comments.into_boxed_slice(),
                document_end_markers: self.document_end_markers.into_boxed_slice(),
            },
            byte_order_marks: self.byte_order_marks.into_boxed_slice(),
        })
    }

    // JSON-compatible quoted scalars admit non-C0 characters excluded elsewhere.
    fn validate_characters(&self) -> Result<()> {
        // Only C2 and EF can start a restricted non-ASCII character in UTF-8.
        // A full reduction lets the compiler vectorize this common check.
        let content = self.source.strip_prefix('\u{feff}').unwrap_or(self.source);
        #[allow(clippy::needless_bitwise_bool)]
        let unrestricted = content.bytes().fold(true, |valid, byte| {
            valid
                & ((byte >= b' ') | (byte == b'\t') | (byte == b'\r') | (byte == b'\n'))
                & (byte != 0x7f)
                & (byte != 0xc2)
                & (byte != 0xef)
        });
        if unrestricted {
            return Ok(());
        }

        // Quoted scalars and document prefixes each arrive in source order.
        // Advance only as far as the next character that needs context.
        let mut quoted = self
            .nodes
            .iter()
            .filter_map(|node| match &node.kind {
                NodeKind::Scalar(s)
                    if matches!(
                        s.style,
                        ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted
                    ) =>
                {
                    node.scalar_span()
                }
                _ => None,
            })
            .peekable();
        let mut marks = self.byte_order_marks.iter().peekable();

        for (offset, c) in self.source.char_indices() {
            if c != '\u{feff}' && !non_printable(c) {
                continue;
            }
            if c == '\u{feff}' && marks.next_if(|span| span.start == offset).is_some() {
                continue;
            }
            while quoted.next_if(|span| span.end <= offset).is_some() {}
            if c < ' ' || quoted.peek().is_none_or(|span| span.start > offset) {
                return Err(Error::new(
                    "character is not allowed in this context",
                    Span {
                        start: offset,
                        end: offset + c.len_utf8(),
                    },
                ));
            }
        }

        Ok(())
    }

    fn directives(&mut self) -> Result<Vec<Directive<'source>>> {
        let mut directives = Vec::new();
        let mut version = false;

        while self.column() == 0 && self.byte() == Some(b'%') {
            self.reserve_element()?;

            let start = self.pos;
            let end = self.line_end();
            self.pos += 1;
            let name_start = self.pos;

            while self.byte().is_some_and(|b| !is_space(b)) {
                self.pos += 1;
            }

            let name_end = self.pos;
            let name = &self.source[name_start..name_end];

            while self.pos < end {
                if self.byte() == Some(b'#')
                    && self.source.as_bytes()[self.pos - 1].is_ascii_whitespace()
                {
                    break;
                }

                self.pos += self.rest().chars().next().map_or(0, char::len_utf8);
            }

            let tail = self.source[name_end..self.pos].trim_end_matches([' ', '\t']);
            let args = tail.trim_start_matches([' ', '\t']);
            let span = Span {
                start,
                end: name_end + tail.len(),
            };

            match name {
                "YAML" => {
                    if version {
                        return Err(self.error("duplicate YAML directive"));
                    }

                    if YamlVersion::parse(args).is_none() {
                        return Err(self.error("invalid YAML version directive"));
                    }

                    version = true;
                }
                "TAG" => {
                    let mut words = args.split_ascii_whitespace();
                    let (Some(handle), Some(prefix), None) =
                        (words.next(), words.next(), words.next())
                    else {
                        return Err(self.error("invalid TAG directive"));
                    };
                    if !valid_handle(handle) {
                        return Err(self.error("invalid TAG directive"));
                    }

                    if self.tags.contains_key(handle) {
                        return Err(self.error("duplicate TAG directive"));
                    }

                    let prefix = tag_uri(prefix).ok_or_else(|| self.error("invalid tag URI"))?;
                    if !valid_tag(prefix, TagForm::Prefix) {
                        return Err(self.error("invalid global tag prefix"));
                    }

                    self.tags.insert(handle, prefix);
                }
                "" => return Err(self.error("empty directive name")),
                _ => {}
            }

            directives.push(Directive {
                span,
                name,
                arguments: args,
            });
            if self.byte() == Some(b'#') {
                self.comment()?;
            }

            if self.newline() {
                self.block_space()?;
            }
        }

        Ok(directives)
    }

    fn block(
        &mut self,
        parent: isize,
        depth: usize,
        sequence_indent: SequenceIndent,
    ) -> Result<NodeId> {
        self.check_depth(depth)?;

        let mut existing = None;
        let reserved = loop {
            let start = self.pos;
            let indent = self.column();
            let prefix = &self.source.as_bytes()[self.line_start..self.pos];
            if prefix.contains(&b'\t') {
                let block_collection = self.indicator(b'-')
                    || self.indicator(b'?')
                    || self.indicator(b':')
                    || self.simple_colon().is_some();
                if block_collection
                    || (prefix.iter().copied().all(is_space)
                        && signed(self.leading_spaces()) <= parent)
                {
                    return Err(self.error("tab in block indentation"));
                }
            }

            // A property preceding a mapping key belongs to that key, not the mapping.
            if self.indicator(b'-') {
                return self.block_sequence(indent, depth, existing);
            }

            if self.indicator(b'?') || self.indicator(b':') || self.simple_colon().is_some() {
                return self.block_mapping(indent, depth, existing);
            }

            if existing.is_none() && !matches!(self.byte(), Some(b'!' | b'&' | b'|' | b'>')) {
                let id = self.inline(CollectionStyle::Block, parent, depth)?;
                self.finish_line()?;
                return Ok(id);
            }

            let id = if let Some(id) = existing {
                id
            } else {
                self.empty(start)?
            };

            let reserved = self.properties(id, CollectionStyle::Block, parent)?;
            if self.byte() == Some(b'#') {
                self.comment()?;
            }

            if !self.newline() {
                break reserved;
            }

            self.block_space()?;
            if !self.starts_nested_block(parent, sequence_indent) {
                let kind = self.empty_scalar(Some(reserved))?;
                return self.finish_node(id, kind);
            }

            // The next line continues this node's properties or begins its content.
            existing = Some(id);
        };

        // Block scalar scanning already stops at the next content line.
        if matches!(self.byte(), Some(b'|' | b'>')) {
            let kind = self.block_scalar(parent, reserved.id)?;
            return self.finish_node(reserved.id, kind);
        }

        let kind = self.inline_kind(CollectionStyle::Block, parent, depth, Some(reserved))?;
        self.finish_node(reserved.id, kind)?;
        self.finish_line()?;
        Ok(reserved.id)
    }

    fn starts_nested_block(&self, parent: isize, sequence_indent: SequenceIndent) -> bool {
        let column = signed(self.column());
        !self.boundary()
            && (column > parent
                || (sequence_indent == SequenceIndent::Optional
                    && column == parent
                    && self.indicator(b'-')))
    }

    fn block_entry(&mut self, indent: usize, depth: usize, entry: BlockEntry) -> Result<NodeId> {
        self.pos += 1;
        let indicator_end = self.pos;
        self.spaces();

        let sequence_indent = match entry {
            BlockEntry::SequenceItem => SequenceIndent::Required,
            BlockEntry::ExplicitMapping | BlockEntry::ImplicitMappingValue => {
                SequenceIndent::Optional
            }
        };
        if matches!(self.byte(), None | Some(b'\r' | b'\n' | b'#')) {
            if self.byte() == Some(b'#') {
                self.comment()?;
            }

            self.newline();
            self.block_space()?;
            if !self.starts_nested_block(signed(indent), sequence_indent) {
                self.check_depth(depth)?;
                return self.empty(indicator_end);
            }
        } else if matches!(entry, BlockEntry::ImplicitMappingValue) {
            return self.implicit_mapping_value(indent, depth);
        }

        self.block(signed(indent), depth, sequence_indent)
    }

    fn block_sequence(
        &mut self,
        indent: usize,
        depth: usize,
        existing: Option<NodeId>,
    ) -> Result<NodeId> {
        let id = if let Some(id) = existing {
            id
        } else {
            self.empty(self.pos)?
        };

        let mut items = Children::Empty;
        let mut end = self.pos;

        loop {
            let item = self.block_entry(indent, depth + 1, BlockEntry::SequenceItem)?;
            end = end.max(self.nodes[item.0].span.end);
            items.push(item);
            if self.column() != indent || !self.indicator(b'-') {
                break;
            }

            self.check_block_indentation()?;
        }

        let kind = NodeKind::Sequence {
            items: items.finish(),
            style: CollectionStyle::Block,
        };
        self.finish_node_at(id, kind, end)
    }

    /// Finds a same-line implicit key separator outside quotes and flow brackets.
    fn simple_colon(&self) -> Option<usize> {
        if let Some(cached) = self
            .colon_cache
            .get()
            .filter(|cached| cached.start == self.pos)
        {
            return cached.colon;
        }

        let mut lookahead = KeyLookahead {
            start: self.pos,
            colon: None,
            plain_end: None,
        };
        lookahead.colon = self.find_simple_colon(&mut lookahead);
        self.colon_cache.set(Some(lookahead));
        lookahead.colon
    }

    // Find the next colon, comment indicator or line break. Cache a bounded
    // carriage-return-free range so LF input needs one delimiter search.
    fn plain_key_delimiter(&self, mut start: usize) -> usize {
        const WINDOW_BYTES: usize = 4096;

        let bytes = self.source.as_bytes();
        loop {
            let mut window = self.lf_window.get();
            if start < window.start || start >= window.end {
                let remaining = &bytes[start..];
                let part = &remaining[..remaining.len().min(WINDOW_BYTES)];
                window = Span {
                    start,
                    end: start + memchr::memchr(b'\r', part).unwrap_or(part.len()),
                };
                self.lf_window.set(window);
            }
            if let Some(at) = memchr::memchr3(b':', b'#', b'\n', &bytes[start..window.end]) {
                return start + at;
            }
            start = window.end;
            if start == bytes.len() || bytes[start] == b'\r' {
                return start;
            }
        }
    }

    fn find_simple_colon(&self, lookahead: &mut KeyLookahead) -> Option<usize> {
        let bytes = self.source.as_bytes();
        let mut i = self.pos;

        // Colons in property and alias names are not mapping separators.
        while bytes.get(i).is_some_and(|b| b"!&*".contains(b)) {
            if bytes[i..].starts_with(b"!<") {
                i += memchr::memchr(b'>', &bytes[i..self.line_end()])? + 1;
            } else {
                while bytes.get(i).is_some_and(|b| !is_space(*b)) {
                    i += 1;
                }
            }

            while bytes.get(i).is_some_and(|b| matches!(b, b' ' | b'\t')) {
                i += 1;
            }
        }

        let plain = bytes.get(i).is_some_and(|b| !b"[{'\"".contains(b));
        if plain {
            let content_start = i;
            // Plain keys cannot open quoted or flow syntax. Skip their content
            // in runs, checking only separators and comments on this line.
            loop {
                i = self.plain_key_delimiter(i);

                let colon = match bytes.get(i) {
                    None | Some(b'\r' | b'\n') => None,
                    Some(b'#') if i == self.pos || is_space(bytes[i - 1]) => None,
                    Some(b':') if bytes.get(i + 1).is_none_or(|b| is_space(*b)) => Some(i),
                    _ => {
                        i += 1;
                        continue;
                    }
                };

                if content_start == self.pos {
                    lookahead.plain_end = Some(i);
                }

                return colon;
            }
        }

        self.find_complex_key_colon(i)
    }

    fn find_complex_key_colon(&self, start: usize) -> Option<usize> {
        // A longer quoted scalar or flow collection cannot be an implicit
        // block key. Allow four UTF-8 bytes per character, plus the colon
        // and its following byte, without scanning an entire JSON document.
        let end = self.source.len().min(self.pos + 4 * IMPLICIT_KEY_LIMIT + 2);
        let bytes = &self.source.as_bytes()[..end];
        let mut i = start;
        let mut quote = None;
        let mut level = 0usize;
        // Quotes only start a quoted scalar at a node boundary. Elsewhere they are
        // ordinary characters in a plain scalar.
        let mut plain = false;
        let mut json_node = false;

        while let Some(&b) = bytes.get(i) {
            if matches!(b, b'\r' | b'\n') {
                break;
            }

            if let Some(q) = quote {
                if b == b'\\' && q == b'"' {
                    i += 2;
                    continue;
                }

                if b == q {
                    if q == b'\'' && bytes.get(i + 1) == Some(&q) {
                        i += 2;
                        continue;
                    }

                    quote = None;
                    plain = true;
                    json_node = true;
                }
            } else {
                match b {
                    b'\'' | b'"' if !plain => quote = Some(b),
                    b'[' | b'{' => {
                        level += 1;
                        plain = false;
                        json_node = false;
                    }
                    b']' | b'}' => {
                        level = level.saturating_sub(1);
                        plain = true;
                        json_node = true;
                    }
                    b',' if level > 0 => {
                        plain = false;
                        json_node = false;
                    }
                    b'#' if i == self.pos || is_space(bytes[i - 1]) => break,
                    b':' if level == 0 && bytes.get(i + 1).is_none_or(|b| is_space(*b)) => {
                        return Some(i);
                    }
                    b':' if level > 0
                        && (json_node
                            || CollectionStyle::Flow
                                .is_node_separator(bytes.get(i + 1).copied())) =>
                    {
                        plain = false;
                        json_node = false;
                    }
                    b'?' if !plain && bytes.get(i + 1).is_none_or(|b| is_space(*b)) => {}
                    b'!' | b'&' | b'*' if !plain => {
                        let alias = b == b'*';
                        let verbatim_tag = b == b'!' && bytes.get(i + 1) == Some(&b'<');
                        i += 1;
                        while bytes.get(i).is_some_and(|b| {
                            !is_space(*b)
                                && if verbatim_tag {
                                    *b != b'>'
                                } else {
                                    !b"[]{},".contains(b)
                                }
                        }) {
                            i += 1;
                        }
                        if verbatim_tag && bytes.get(i) == Some(&b'>') {
                            i += 1;
                        }
                        plain = alias;
                        continue;
                    }
                    b' ' | b'\t' => {}
                    _ => {
                        plain = true;
                        json_node = false;
                    }
                }
            }
            i += 1;
        }

        None
    }

    fn block_mapping(
        &mut self,
        indent: usize,
        depth: usize,
        existing: Option<NodeId>,
    ) -> Result<NodeId> {
        let id = if let Some(id) = existing {
            id
        } else {
            self.empty(self.pos)?
        };

        let mut entries = Children::Empty;
        let mut end = self.pos;

        loop {
            let start = self.pos;
            let explicit = self.indicator(b'?');
            let key = if explicit {
                self.block_entry(indent, depth + 1, BlockEntry::ExplicitMapping)?
            } else if self.indicator(b':') {
                self.empty(self.pos)?
            } else {
                let key = self.implicit_block_key(indent, depth + 1)?;
                if !self.valid_implicit_key(start) {
                    return Err(self
                        .error("an implicit key must fit on one line of at most 1024 characters"));
                }

                key
            };

            let has_value = self.indicator(b':') && (!explicit || self.column() == indent);
            let value = if has_value {
                let entry = if explicit {
                    self.check_block_indentation()?;
                    BlockEntry::ExplicitMapping
                } else {
                    BlockEntry::ImplicitMappingValue
                };
                self.block_entry(indent, depth + 1, entry)?
            } else if explicit {
                self.empty(self.nodes[key.0].span.end)?
            } else {
                return Err(self.error("expected ':' after mapping key"));
            };

            end = end
                .max(self.nodes[key.0].span.end)
                .max(self.nodes[value.0].span.end);
            entries.push(Entry {
                key,
                value,
                span: Span { start, end },
            });
            if self.column() != indent
                || (indent == 0 && self.boundary())
                || !(self.indicator(b'?') || self.indicator(b':') || self.simple_colon().is_some())
            {
                break;
            }

            self.check_block_indentation()?;
        }

        let kind = NodeKind::Mapping {
            entries: entries.finish(),
            style: CollectionStyle::Block,
        };
        self.finish_node_at(id, kind, end)
    }

    fn check_mapping(&mut self, id: NodeId, entries: &[Entry]) -> Result<()> {
        // Scalar keys can be compared now. Aliases in other keys may refer
        // to an enclosing collection that is still being parsed.
        if !crate::keys::check_immediate(&self.nodes, entries)? {
            self.deferred_keys.push(id);
        }
        Ok(())
    }

    /// The cursor is at the colon, after any separation following the key.
    #[inline]
    fn valid_implicit_key(&self, start: usize) -> bool {
        self.line_start <= start && !exceeds_implicit_key_limit(&self.source[start..self.pos], 0)
    }

    #[inline]
    fn implicit_block_key(&mut self, indent: usize, depth: usize) -> Result<NodeId> {
        // Lookahead has already scanned a plain key up to the colon. Keep the
        // separation before the colon out of the scalar's span and value.
        let start = self.pos;
        if plain_start(
            self.source.as_bytes()[start],
            self.next_byte().is_none_or(is_space),
        ) && let Some((end, colon)) = self.plain_lookahead()
        {
            self.check_depth(depth)?;
            self.reserve_element()?;
            self.pos = colon;
            let span = Span { start, end };
            let value = Cow::Borrowed(&self.source[start..end]);
            let kind = self.scalar(None, value, ScalarStyle::Plain, span)?;
            return Ok(self.push_node(span, kind));
        }

        let key = self.inline(CollectionStyle::Block, signed(indent), depth)?;
        self.spaces();
        Ok(key)
    }

    #[inline]
    fn implicit_mapping_value(&mut self, indent: usize, depth: usize) -> Result<NodeId> {
        // Quoted scalars and flow collections have an explicit end. Parse them
        // once and let finish_line reject a trailing mapping separator.
        if !matches!(self.byte(), Some(b'[' | b'{' | b'\'' | b'"')) {
            if self.simple_colon().is_some() || self.indicator(b'-') || self.indicator(b'?') {
                return Err(self.error("compact mapping is not allowed after an implicit key"));
            }

            if matches!(self.byte(), Some(b'!' | b'&' | b'|' | b'>' | b'?' | b':')) {
                return self.block(signed(indent), depth, SequenceIndent::Optional);
            }
        }

        let value = self.inline(CollectionStyle::Block, signed(indent), depth)?;
        self.finish_line()?;
        Ok(value)
    }

    fn tag_prefix(&self, handle: &str) -> Option<&'source str> {
        self.tags.get(handle).copied().or(match handle {
            "!" => Some("!"),
            "!!" => Some("tag:yaml.org,2002:"),
            _ => None,
        })
    }

    fn shorthand_tag(&self, start: usize) -> Result<Cow<'source, str>> {
        let raw = &self.source[start..self.pos];
        if raw == "!" {
            return Ok(Cow::Borrowed(raw));
        }

        let (handle, suffix) = raw[1..]
            .find('!')
            .map_or(("!", &raw[1..]), |n| (&raw[..n + 2], &raw[n + 2..]));
        let prefix = self.tag_prefix(handle).ok_or(Error::new(
            "undefined tag handle",
            Span {
                start,
                end: start + handle.len(),
            },
        ))?;
        if suffix.is_empty() || suffix.contains('!') {
            return Err(self.error("invalid tag suffix"));
        }

        let suffix = tag_uri(suffix).ok_or_else(|| self.error("invalid tag URI"))?;
        self.tag_bytes
            .try_charge(prefix.len() + suffix.len())
            .ok_or_else(|| self.error("expanded tag byte limit exceeded"))?;

        if prefix == handle {
            // A local tag has a nonempty suffix whose URI characters we just checked.
            return Ok(Cow::Borrowed(raw));
        }

        // Reuse the expanded spelling of the core tags. A %TAG directive
        // can change the meaning of !!, so check the resolved prefix.
        if prefix == "tag:yaml.org,2002:" {
            let core = match suffix {
                "str" => Some("tag:yaml.org,2002:str"),
                "bool" => Some("tag:yaml.org,2002:bool"),
                "int" => Some("tag:yaml.org,2002:int"),
                "float" => Some("tag:yaml.org,2002:float"),
                "null" => Some("tag:yaml.org,2002:null"),
                "seq" => Some("tag:yaml.org,2002:seq"),
                "map" => Some("tag:yaml.org,2002:map"),
                _ => None,
            };
            if let Some(tag) = core {
                return Ok(Cow::Borrowed(tag));
            }
        }

        let expanded = Cow::Owned(format!("{prefix}{suffix}"));
        if !valid_tag(&expanded, TagForm::Complete) {
            return Err(self.error("invalid expanded tag URI"));
        }

        Ok(expanded)
    }

    fn properties(
        &mut self,
        id: NodeId,
        context: CollectionStyle,
        parent: isize,
    ) -> Result<ReservedNode> {
        // The property delimiters are all ASCII. Scanning by byte therefore
        // leaves the cursor on a character boundary even for non-ASCII names.
        let mut end = self.pos;
        while matches!(self.byte(), Some(b'&' | b'!')) {
            let start = self.pos;
            let anchor = self.byte() == Some(b'&');
            self.pos += 1;
            if anchor {
                let name_start = self.pos;

                while self
                    .byte()
                    .is_some_and(|b| !is_space(b) && !b"[]{},".contains(&b))
                {
                    self.pos += 1;
                }

                let name = &self.source[name_start..self.pos];
                if name.is_empty() {
                    return Err(self.error("empty anchor name"));
                }

                if self.nodes[id.0].anchor().is_some() {
                    return Err(self.error("duplicate anchor property"));
                }

                let node = &mut self.nodes[id.0];
                if let Properties::Tag(Some(tagged)) = &mut node.properties {
                    tagged.anchor = Some(Anchor { name, start });
                } else {
                    debug_assert_eq!(start, node.span.start);
                    node.properties = Properties::Anchor(name);
                }
                self.anchors.insert(name, id);
            } else {
                if self.nodes[id.0].tag().is_some() {
                    return Err(self.error(schema::DUPLICATE_TAG));
                }

                let value = if self.byte() == Some(b'<') {
                    self.pos += 1;
                    let uri_start = self.pos;

                    while self.byte().is_some_and(|b| b != b'>' && !is_space(b)) {
                        self.pos += 1;
                    }

                    if self.byte() != Some(b'>') || self.pos == uri_start {
                        return Err(self.error("invalid verbatim tag"));
                    }

                    let value = tag_uri(&self.source[uri_start..self.pos])
                        .ok_or_else(|| self.error("invalid tag URI"))?;
                    self.pos += 1;
                    if !valid_tag(value, TagForm::Complete) {
                        return Err(self.error("invalid verbatim tag URI"));
                    }
                    Cow::Borrowed(value)
                } else {
                    while self
                        .byte()
                        .is_some_and(|b| !is_space(b) && !b"[]{},".contains(&b))
                    {
                        self.pos += 1;
                    }

                    self.shorthand_tag(start)?
                };

                let tag = Property {
                    span: Span {
                        start,
                        end: self.pos,
                    },
                    value,
                };
                let node = &mut self.nodes[id.0];
                node.properties = Properties::Tag(Some(Box::new(Tagged {
                    tag,
                    anchor: node.anchor(),
                    scalar_offset: 0,
                })));
            }

            end = self.pos;

            // A property-only key may be followed immediately by its value indicator.
            let separator = match self.byte() {
                Some(b':') => self.next_byte(),
                byte => byte,
            };
            if !context.is_node_separator(separator) {
                return Err(self.error("node properties must be separated by whitespace"));
            }

            if context == CollectionStyle::Flow {
                self.flow_space(parent)?;
            } else {
                self.spaces();
            }
        }

        Ok(ReservedNode {
            id,
            property_end: end,
        })
    }

    #[inline]
    fn inline(&mut self, context: CollectionStyle, parent: isize, depth: usize) -> Result<NodeId> {
        self.check_depth(depth)?;

        // Scalars and aliases have no children or properties to register before
        // parsing. Append their completed node without an empty placeholder.
        if !matches!(self.byte(), Some(b'!' | b'&' | b'[' | b'{')) {
            self.reserve_element()?;
            let start = self.pos;
            let kind = self.inline_kind(context, parent, depth, None)?;
            return Ok(self.push_node(
                Span {
                    start,
                    end: self.pos,
                },
                kind,
            ));
        }

        let id = self.empty(self.pos)?;
        let reserved = self.properties(id, context, parent)?;
        let kind = self.inline_kind(context, parent, depth, Some(reserved))?;
        self.finish_node(id, kind)
    }

    #[inline]
    fn push_node(&mut self, span: Span, kind: NodeKind<'source>) -> NodeId {
        let id = NodeId(self.nodes.len());
        let node = Node {
            span,
            properties: Properties::Tag(None),
            kind,
        };
        if self.nodes.len() == self.nodes.capacity() {
            self.grow_and_push_node(node);
        } else {
            self.nodes.push(node);
        }
        id
    }

    #[cold]
    fn grow_and_push_node(&mut self, node: Node<'source>) {
        let len = self.nodes.len();
        if self.rest().len() < self.source.len() / 4 {
            // Near the end of the input, growing by a quarter usually fits
            // the remaining nodes without doubling the whole arena.
            let additional = len.div_ceil(4).min(self.options.max_nodes - len);
            self.nodes.reserve_exact(additional);
        } else if len == MAX_INITIAL_NODES {
            // The first few hundred nodes give us a better estimate of the
            // input density. Skip intermediate copies, but bound the estimate
            // in case the rest of the input is one long scalar.
            let factor = self.source.len().div_ceil(self.pos.max(1)).clamp(2, 16);
            let capacity = (len * factor).min(self.options.max_nodes);
            self.nodes.reserve_exact(capacity - len);
        }
        self.nodes.push(node);
    }

    fn finish_node(&mut self, id: NodeId, kind: NodeKind<'source>) -> Result<NodeId> {
        let end = match &kind {
            NodeKind::Scalar(_) => self.nodes[id.0].span.end,
            _ => self.pos,
        };
        self.finish_node_at(id, kind, end)
    }

    #[inline]
    fn finish_node_at(
        &mut self,
        id: NodeId,
        kind: NodeKind<'source>,
        end: usize,
    ) -> Result<NodeId> {
        if let Some(entries) = kind.mapping_entries() {
            self.check_mapping(id, entries)?;
        }
        let node = &mut self.nodes[id.0];
        if matches!(kind, NodeKind::Alias { .. })
            && !matches!(node.properties, Properties::Tag(None))
        {
            return Err(self.error("aliases cannot have node properties"));
        }

        node.span.end = end;
        node.kind = kind;

        let collection = match node.kind {
            NodeKind::Sequence { .. } => Collection::Sequence,
            NodeKind::Mapping { .. } => Collection::Mapping,
            NodeKind::Scalar(_) | NodeKind::Alias { .. } => return Ok(id),
        };
        if let Some(tag) = node.tag()
            && let Some(core) = CoreType::from_tag(&tag.value)
            && !core.matches_collection(collection)
        {
            return Err(Error::new(schema::TAG_KIND_MISMATCH, node.span));
        }
        Ok(id)
    }

    fn empty_scalar(&mut self, reserved: Option<ReservedNode>) -> Result<NodeKind<'source>> {
        let id = reserved.map(|node| node.id);
        let span = Span::empty(reserved.map_or(self.pos, |node| node.property_end));
        self.scalar(id, Cow::Borrowed(""), ScalarStyle::Plain, span)
    }

    // An anchor or tag can reserve a node before we read its content.
    // Resolve the scalar once, with that node's tag if it has one.
    #[inline]
    fn scalar(
        &mut self,
        existing: Option<NodeId>,
        value: Cow<'source, str>,
        style: ScalarStyle,
        span: Span,
    ) -> Result<NodeKind<'source>> {
        let node = existing.map(|id| &mut self.nodes[id.0]);
        let tag = node
            .as_deref()
            .and_then(Node::tag)
            .map(|tag| tag.value.as_ref());
        let resolved_type = schema::resolve(&value, style, tag).map_err(|error| {
            let span = match (error, node.as_deref()) {
                (ScalarError::WrongKind, Some(node)) => Span {
                    start: node.span.start,
                    end: span.end,
                },
                _ => span,
            };
            Error::new(error.message(), span)
        })?;

        if let Some(node) = node {
            // The cursor may already be past a block scalar or an omitted
            // value. Save the token end before finishing the reserved node.
            node.span.end = span.end;
            match &mut node.properties {
                Properties::Anchor(prefix) => {
                    *prefix = &self.source[node.span.start + 1..span.start];
                }
                Properties::Tag(Some(tagged)) => {
                    tagged.scalar_offset = span.start - node.span.start;
                }
                Properties::Tag(None) => {}
            }
        }
        Ok(NodeKind::Scalar(Scalar {
            value,
            style,
            resolved_type,
        }))
    }

    #[inline]
    fn inline_kind(
        &mut self,
        context: CollectionStyle,
        parent: isize,
        depth: usize,
        reserved: Option<ReservedNode>,
    ) -> Result<NodeKind<'source>> {
        let existing = reserved.map(|node| node.id);
        match self.byte() {
            None | Some(b'\r' | b'\n' | b'#' | b',' | b']' | b'}') => self.empty_scalar(reserved),
            Some(b':') if context.is_node_separator(self.next_byte()) => {
                self.empty_scalar(reserved)
            }
            Some(b'[') => self.flow_sequence(parent, depth),
            Some(b'{') => self.flow_mapping(parent, depth),
            Some(b'\'' | b'"') => self.quoted(parent, existing),
            Some(b'*') => {
                self.pos += 1;
                let start = self.pos;

                while self
                    .byte()
                    .is_some_and(|b| !is_space(b) && !b"[]{},".contains(&b))
                {
                    self.pos += self.rest().chars().next().map_or(0, char::len_utf8);
                }

                let name = &self.source[start..self.pos];
                let target = self
                    .anchors
                    .get(name)
                    .copied()
                    .ok_or_else(|| self.error("unknown alias"))?;
                Ok(NodeKind::Alias { name, target })
            }
            Some(first) => self.plain(first, context, parent, existing),
        }
    }

    fn flow_value_start(&mut self, key: NodeId) -> Result<()> {
        self.pos += 1;
        let json_key = matches!(
            &self.nodes[key.0].kind,
            NodeKind::Sequence { .. }
                | NodeKind::Mapping { .. }
                | NodeKind::Scalar(Scalar {
                    style: ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted,
                    ..
                })
        );
        if !json_key && !CollectionStyle::Flow.is_node_separator(self.byte()) {
            return Err(self.error("a flow value after a YAML key must be separated by whitespace"));
        }

        Ok(())
    }

    fn flow_pair(
        &mut self,
        start: usize,
        key: NodeId,
        collection: Collection,
        parent: isize,
        depth: usize,
    ) -> Result<Entry> {
        // A compact pair in a sequence introduces an implicit mapping.
        let (closing, value_depth) = match collection {
            Collection::Sequence => (b']', depth + 2),
            Collection::Mapping => (b'}', depth + 1),
        };

        let value = if self.byte() == Some(b':') {
            self.flow_value_start(key)?;
            let indicator_end = self.pos;
            self.flow_space(parent)?;
            if self
                .byte()
                .is_some_and(|byte| byte == b',' || byte == closing)
            {
                self.empty(indicator_end)?
            } else {
                self.inline(CollectionStyle::Flow, parent, value_depth)?
            }
        } else {
            self.empty(self.nodes[key.0].span.end)?
        };

        Ok(Entry {
            key,
            value,
            span: Span {
                start,
                end: self.nodes[value.0].span.end,
            },
        })
    }

    fn flow_sequence(&mut self, parent: isize, depth: usize) -> Result<NodeKind<'source>> {
        self.pos += 1;
        self.flow_space(parent)?;

        let mut items = Children::Empty;

        while self.byte() != Some(b']') {
            if self.boundary() {
                return Err(self.error("unterminated flow sequence"));
            }

            let start = self.pos;
            let explicit = self.indicator(b'?');
            if explicit {
                self.pos += 1;
                self.flow_space(parent)?;
            }

            if !explicit && self.byte() == Some(b',') {
                return Err(self.error("empty flow sequence entry"));
            }

            // A following colon makes this item a key one level deeper. Track its
            // deepest descendant so recognizing the pair does not require a second walk.
            let previous_deepest = std::mem::take(&mut self.deepest_node);
            let key = self.inline(CollectionStyle::Flow, parent, depth + 1)?;

            self.flow_space(parent)?;
            if self.byte() == Some(b':') || explicit {
                self.check_depth(self.deepest_node + 1)?;
                if !explicit && !self.valid_implicit_key(start) {
                    return Err(self.error("invalid implicit flow pair key"));
                }

                let entry = self.flow_pair(start, key, Collection::Sequence, parent, depth)?;
                let pair = self.empty(start)?;
                self.nodes[pair.0].span.end = entry.span.end;
                self.nodes[pair.0].kind = NodeKind::Mapping {
                    entries: Box::new([entry]),
                    style: CollectionStyle::Flow,
                };

                items.push(pair);

                self.flow_space(parent)?;
            } else {
                items.push(key);
            }
            self.deepest_node = self.deepest_node.max(previous_deepest);

            match self.byte() {
                Some(b',') => {
                    self.pos += 1;
                    self.flow_space(parent)?;
                }
                Some(b']') => break,
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }

        self.pos += 1;
        Ok(NodeKind::Sequence {
            items: items.finish(),
            style: CollectionStyle::Flow,
        })
    }

    fn flow_mapping(&mut self, parent: isize, depth: usize) -> Result<NodeKind<'source>> {
        self.pos += 1;
        self.flow_space(parent)?;

        let mut entries = Children::Empty;

        while self.byte() != Some(b'}') {
            if self.boundary() {
                return Err(self.error("unterminated flow mapping"));
            }

            let start = self.pos;
            if self.byte() == Some(b',') {
                return Err(self.error("empty flow mapping entry"));
            }

            if self.indicator(b'?') {
                self.pos += 1;
                self.flow_space(parent)?;
            }

            let key = self.inline(CollectionStyle::Flow, parent, depth + 1)?;

            self.flow_space(parent)?;
            entries.push(self.flow_pair(start, key, Collection::Mapping, parent, depth)?);

            self.flow_space(parent)?;

            match self.byte() {
                Some(b',') => {
                    self.pos += 1;
                    self.flow_space(parent)?;
                }
                Some(b'}') => break,
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }

        self.pos += 1;
        Ok(NodeKind::Mapping {
            entries: entries.finish(),
            style: CollectionStyle::Flow,
        })
    }

    // Mapping lookahead already scanned the first line of a plain scalar,
    // whether it found a key separator or an ordinary value. Return the end
    // of the content and the delimiter after any trailing spaces.
    fn plain_lookahead(&self) -> Option<(usize, usize)> {
        let start = self.pos;
        let scanned_end = self
            .colon_cache
            .get()
            .filter(|cached| cached.start == start)
            .and_then(|cached| cached.plain_end)?;

        let mut end = scanned_end;
        while end > start && matches!(self.source.as_bytes()[end - 1], b' ' | b'\t') {
            end -= 1;
        }
        Some((end, scanned_end))
    }

    fn plain(
        &mut self,
        first: u8,
        context: CollectionStyle,
        parent: isize,
        existing: Option<NodeId>,
    ) -> Result<NodeKind<'source>> {
        let start = self.pos;
        let is_flow_indicator = |byte| {
            context == CollectionStyle::Flow && matches!(byte, b',' | b'[' | b']' | b'{' | b'}')
        };
        let is_separator =
            |next: Option<u8>| next.is_none_or(|byte| is_space(byte) || is_flow_indicator(byte));
        if !plain_start(first, is_separator(self.next_byte())) {
            return Err(self.error("invalid plain scalar start"));
        }

        let mut end = start;
        let mut value: Option<String> = None;
        let mut segment = start;

        if context == CollectionStyle::Block
            && let Some((content_end, delimiter)) = self.plain_lookahead()
        {
            end = content_end;
            self.pos = delimiter;
        }

        loop {
            match self.byte() {
                None => break,
                Some(b'\r' | b'\n') => {
                    let save = self.pos;
                    let saved_line_start = self.line_start;
                    let breaks = self.scalar_breaks(parent);

                    if signed(self.column()) <= parent
                        || self.document_boundary()
                        || self.byte() == Some(b'#')
                        || (self.byte() == Some(b':') && is_separator(self.next_byte()))
                        || self.byte().is_some_and(is_flow_indicator)
                    {
                        self.pos = save;
                        self.line_start = saved_line_start;
                        break;
                    }

                    let text = value.get_or_insert_with(String::new);
                    text.push_str(&self.source[segment..end]);
                    if breaks == 1 {
                        text.push(' ');
                    } else {
                        text.extend(std::iter::repeat_n('\n', breaks - 1));
                    }

                    segment = self.pos;
                }

                Some(b'#')
                    if self.pos == start
                        || self.source.as_bytes()[self.pos - 1].is_ascii_whitespace() =>
                {
                    break;
                }

                Some(b':') if is_separator(self.next_byte()) => break,
                Some(byte) if is_flow_indicator(byte) => break,
                Some(b' ' | b'\t') => self.pos += 1,
                Some(_) => {
                    // Consume a run of content bytes. Every stopping character is
                    // ASCII, so the next position is also a UTF-8 boundary.
                    self.pos += 1;
                    let remaining = &self.source.as_bytes()[self.pos..];
                    let length = remaining
                        .iter()
                        .position(|&b| {
                            matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'#' | b':')
                                || is_flow_indicator(b)
                        })
                        .unwrap_or(remaining.len());
                    self.pos += length;
                    end = self.pos;
                }
            }
        }

        self.pos = end;
        let value = value.map_or_else(
            || Cow::Borrowed(&self.source[start..end]),
            |mut text| {
                text.push_str(&self.source[segment..end]);
                text.shrink_to_fit();
                Cow::Owned(text)
            },
        );
        self.scalar(existing, value, ScalarStyle::Plain, Span { start, end })
    }

    /// Consume folded or escaped breaks, leaving a tab in the indentation for
    /// the caller to treat as the end of a plain scalar or an invalid quoted line.
    fn scalar_breaks(&mut self, parent: isize) -> usize {
        let mut breaks = 0;
        while self.newline() {
            breaks += 1;
            while self.byte() == Some(b' ') {
                self.pos += 1;
            }
            if self.byte() == Some(b'\t') {
                if signed(self.column()) <= parent {
                    break;
                }
                self.spaces();
            }
        }
        breaks
    }

    fn quoted_continuation(&self, parent: isize, quote: u8) -> Result<()> {
        // A BOM inside a quoted scalar is content, not a document boundary.
        if self.byte().is_none()
            || self.marker("---")
            || self.marker("...")
            || signed(self.column()) <= parent
        {
            return Err(self.error("invalid continuation of quoted scalar"));
        }

        if quote == b'"' && matches!(self.rest().as_bytes(), [b'\\', b'\r' | b'\n', ..]) {
            return Err(self.error("expected content before another escaped line break"));
        }

        Ok(())
    }

    fn quoted(&mut self, parent: isize, existing: Option<NodeId>) -> Result<NodeKind<'source>> {
        // A parent of -1 allows continuation at any column.
        let parent = if self.options.allow_under_indented_flow_nodes {
            -1
        } else {
            parent
        };
        let start = self.pos;
        let quote = self.byte().unwrap_or(b'"');
        self.pos += 1;
        let content_start = self.pos;
        let mut segment = self.pos;
        let mut output: Option<String> = None;

        loop {
            match self.byte() {
                None => return Err(self.error("unterminated quoted scalar")),
                Some(b) if b == quote => {
                    let end = self.pos;
                    self.pos += 1;
                    if quote == b'\'' && self.byte() == Some(b'\'') {
                        let text = output.get_or_insert_with(String::new);
                        text.push_str(&self.source[segment..end]);
                        text.push('\'');
                        self.pos += 1;
                        segment = self.pos;
                    } else {
                        let value = output.map_or_else(
                            || Cow::Borrowed(&self.source[content_start..end]),
                            |mut s| {
                                s.push_str(&self.source[segment..end]);
                                s.shrink_to_fit();
                                Cow::Owned(s)
                            },
                        );
                        let style = if quote == b'\'' {
                            ScalarStyle::SingleQuoted
                        } else {
                            ScalarStyle::DoubleQuoted
                        };

                        // A quoted scalar without properties always resolves to a string.
                        if existing.is_none() {
                            return Ok(NodeKind::Scalar(Scalar {
                                value,
                                style,
                                resolved_type: schema::ScalarType::String,
                            }));
                        }

                        return self.scalar(
                            existing,
                            value,
                            style,
                            Span {
                                start,
                                end: self.pos,
                            },
                        );
                    }
                }
                Some(b'\\') if quote == b'"' => {
                    let text = output.get_or_insert_with(String::new);
                    text.push_str(&self.source[segment..self.pos]);
                    self.pos += 1;
                    let breaks = self.scalar_breaks(parent);
                    if breaks > 0 {
                        self.quoted_continuation(parent, quote)?;
                        text.extend(std::iter::repeat_n('\n', breaks - 1));
                    } else {
                        text.push(self.escape()?);
                    }

                    segment = self.pos;
                }
                Some(b'\r' | b'\n') => {
                    let text = output.get_or_insert_with(String::new);
                    text.push_str(self.source[segment..self.pos].trim_end_matches([' ', '\t']));
                    let breaks = self.scalar_breaks(parent);
                    self.quoted_continuation(parent, quote)?;

                    if breaks == 1 {
                        text.push(' ');
                    } else {
                        text.extend(std::iter::repeat_n('\n', breaks - 1));
                    }

                    segment = self.pos;
                }
                _ => {
                    // Quotes, escapes, and line breaks are ASCII, so a byte
                    // scan also stops at a UTF-8 character boundary.
                    let remaining = &self.source.as_bytes()[self.pos..self.line_end()];
                    let delimiter = if quote == b'"' {
                        memchr::memchr2(quote, b'\\', remaining)
                    } else {
                        memchr::memchr(quote, remaining)
                    };
                    self.pos += delimiter.unwrap_or(remaining.len());
                }
            }
        }
    }

    fn escape(&mut self) -> Result<char> {
        let b = self.byte().ok_or_else(|| self.error("incomplete escape"))?;
        if !b.is_ascii() {
            return Err(self.error("unknown escape"));
        }

        self.pos += 1;
        let c = match b {
            b'0' => '\0',
            b'a' => '\u{7}',
            b'b' => '\u{8}',
            b't' | b'\t' => '\t',
            b'n' => '\n',
            b'v' => '\u{b}',
            b'f' => '\u{c}',
            b'r' => '\r',
            b'e' => '\u{1b}',
            b' ' => ' ',
            b'"' => '"',
            b'/' => '/',
            b'\\' => '\\',
            b'N' => '\u{85}',
            b'_' => '\u{a0}',
            b'L' => '\u{2028}',
            b'P' => '\u{2029}',
            b'x' | b'u' | b'U' => {
                let count = match b {
                    b'x' => 2,
                    b'u' => 4,
                    _ => 8,
                };

                let mut value = self.hex_escape(count)?;

                // JSON encodes non-BMP characters as two adjacent \u escapes.
                if b == b'u' && (0xd800..=0xdbff).contains(&value) {
                    if !self.source[self.pos..].starts_with("\\u") {
                        return Err(self.error("expected a low-surrogate escape"));
                    }

                    self.pos += 2;
                    let low = self.hex_escape(4)?;
                    if !(0xdc00..=0xdfff).contains(&low) {
                        return Err(self.error("expected a low surrogate"));
                    }

                    value = 0x10000 + ((value - 0xd800) << 10) + (low - 0xdc00);
                }

                char::from_u32(value)
                    .ok_or_else(|| self.error("escape is not a Unicode scalar value"))?
            }
            _ => return Err(self.error("unknown escape")),
        };

        Ok(c)
    }

    fn hex_escape(&mut self, count: usize) -> Result<u32> {
        let mut value = 0u32;

        for _ in 0..count {
            let digit = self
                .byte()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or_else(|| self.error("invalid hexadecimal escape"))?;
            value = (value << 4) | digit;
            self.pos += 1;
        }

        Ok(value)
    }

    fn block_scalar(&mut self, parent: isize, id: NodeId) -> Result<NodeKind<'source>> {
        let start = self.pos;
        let folded = self.byte() == Some(b'>');
        self.pos += 1;
        let mut chomp = Chomping::Clip;
        let mut increment = None;

        for _ in 0..2 {
            match self.byte() {
                Some(b'+') if chomp == Chomping::Clip => {
                    chomp = Chomping::Keep;
                    self.pos += 1;
                }
                Some(b'-') if chomp == Chomping::Clip => {
                    chomp = Chomping::Strip;
                    self.pos += 1;
                }
                Some(b @ b'1'..=b'9') if increment.is_none() => {
                    increment = Some(usize::from(b - b'0'));
                    self.pos += 1;
                }
                _ => break,
            }
        }

        let before = self.pos;
        self.spaces();
        if self.byte() == Some(b'#') && before != self.pos {
            self.comment()?;
        }

        if self.byte().is_some() && !self.newline() {
            return Err(self.error("invalid block scalar header"));
        }

        let minimum = usize::try_from(parent + 1).expect("parent indentation starts at -1");
        let mut indent = increment.map(|n| minimum + (n - 1));
        let mut content = BlockScalarValue::default();
        let mut end = self.pos;
        let mut leading_indent = 0;

        while self.byte().is_some() {
            let line_start = self.pos;

            while self.byte() == Some(b' ') {
                self.pos += 1;
            }

            let spaces = self.pos - line_start;
            let line_end = self.line_end();
            let empty = self.pos == line_end;
            if !empty {
                let required = *indent.get_or_insert(spaces.max(minimum));
                if spaces < required || self.document_boundary() {
                    break;
                }

                if content.text.is_empty() && leading_indent > required {
                    return Err(self.error("leading empty line is over-indented"));
                }
            } else if indent.is_none() {
                leading_indent = leading_indent.max(spaces);
            }

            let text_start = line_start + indent.unwrap_or(spaces).min(spaces);
            let text = &self.source[text_start..line_end];
            content.push(text, folded);
            self.pos = line_end;
            self.newline();
            end = self.pos;
        }

        // An under-indented tab can begin stream separation after the document.
        let tab_error =
            (self.byte() == Some(b'\t')).then(|| self.error("tab in block scalar indentation"));
        self.block_space()?;
        if let Some(error) = tab_error
            && !self.document_boundary()
        {
            return Err(error);
        }

        let style = if folded {
            ScalarStyle::Folded
        } else {
            ScalarStyle::Literal
        };

        self.scalar(
            Some(id),
            Cow::Owned(content.finish(chomp)),
            style,
            Span { start, end },
        )
    }
}

pub(crate) const IMPLICIT_KEY_LIMIT: usize = 1024;

/// Whether a single-line [block key] or [compact flow pair] exceeds 1024 source
/// characters. Include any properties and separation before the colon that are
/// missing from `spelling` in `extra_chars`.
///
/// [block key]: https://yaml.org/spec/1.2.2/#822-block-mappings
/// [compact flow pair]: https://yaml.org/spec/1.2.2/#742-flow-mappings
#[must_use]
#[inline]
pub fn exceeds_implicit_key_limit(spelling: &str, extra_chars: usize) -> bool {
    let Some(remaining) = IMPLICIT_KEY_LIMIT.checked_sub(extra_chars) else {
        return true;
    };
    spelling.len() > remaining && exceeds_char_limit(spelling, remaining)
}

#[cold]
fn exceeds_char_limit(spelling: &str, limit: usize) -> bool {
    spelling.chars().nth(limit).is_some()
}

/// Whether a character is outside the [YAML printable character set].
///
/// [YAML printable character set]: https://yaml.org/spec/1.2.2/#51-character-set
#[must_use]
pub fn non_printable(c: char) -> bool {
    (c.is_control() && !matches!(c, '\t' | '\n' | '\r' | '\u{85}'))
        || matches!(c, '\u{fffe}' | '\u{ffff}')
}

#[inline]
pub(crate) fn plain_start(first: u8, followed_by_separator: bool) -> bool {
    !(b"@`|>!&*%{}[],\"'".contains(&first) || (b"-?:".contains(&first) && followed_by_separator))
}

pub(crate) fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

impl CollectionStyle {
    fn is_node_separator(self, byte: Option<u8>) -> bool {
        byte.is_none_or(|b| is_space(b) || (self == Self::Flow && matches!(b, b',' | b']' | b'}')))
    }
}

/// Reuse storage across similar-sized documents. Clearing a sparse table would
/// repeatedly scan capacity retained from a much larger document.
fn clear_document_table<K, V>(table: &mut HashMap<K, V>) {
    if table.len() < table.capacity() / 4 {
        *table = HashMap::new();
    } else {
        table.clear();
    }
}

fn valid_handle(s: &str) -> bool {
    s == "!"
        || (s.starts_with('!')
            && s.ends_with('!')
            && s[1..s.len() - 1]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

pub(crate) fn tag_uri(s: &str) -> Option<&str> {
    let mut bytes = s.bytes();

    while let Some(b) = bytes.next() {
        if b == b'%' {
            if !bytes.next()?.is_ascii_hexdigit() || !bytes.next()?.is_ascii_hexdigit() {
                return None;
            }
        } else if !b.is_ascii_alphanumeric() && !b"-#;/?:@&=+$,_.!~*'()[]".contains(&b) {
            return None;
        }
    }

    // URI escapes are part of tag identity, not scalar-style escapes (YAML 1.2.2 §5.6).
    Some(s)
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum TagForm {
    Prefix,
    Complete,
}

pub(crate) fn valid_tag(s: &str, form: TagForm) -> bool {
    if let Some(local) = s.strip_prefix('!') {
        return form == TagForm::Prefix || !local.is_empty();
    }

    let Some((scheme, rest)) = s.split_once(':') else {
        return form == TagForm::Prefix && uri_scheme(s);
    };
    if !uri_scheme(scheme) {
        return false;
    }

    let tail = if let Some(rest) = rest.strip_prefix("//") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if !uri_authority(authority, form == TagForm::Prefix && tail.is_empty()) {
            return false;
        }
        tail
    } else {
        rest
    };

    // tag_uri has checked the character repertoire and percent escapes.
    // RFC 3986 §3 reserves literal brackets for hosts and permits one fragment.
    !tail.contains(['[', ']']) && tail.split_once('#').is_none_or(|(_, f)| !f.contains('#'))
}

fn uri_scheme(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b))
}

fn uri_authority(authority: &str, open: bool) -> bool {
    // Until the host is delimited, this entire prefix can still be userinfo.
    if open && !authority.contains(['@', '[', ']']) {
        return true;
    }

    let (userinfo, host_port) = authority.split_once('@').unwrap_or(("", authority));
    if userinfo.contains(['[', ']']) || host_port.contains('@') {
        return false;
    }

    let port = if let Some(literal) = host_port.strip_prefix('[') {
        let Some((address, rest)) = literal.split_once(']') else {
            return open && ip_literal(literal, TagForm::Prefix);
        };
        if !ip_literal(address, TagForm::Complete) {
            return false;
        }
        if rest.is_empty() {
            return true;
        }
        let Some(port) = rest.strip_prefix(':') else {
            return false;
        };
        port
    } else {
        let (host, port) = host_port.split_once(':').unwrap_or((host_port, ""));
        if host.contains(['[', ']']) {
            return false;
        }
        port
    };
    port.bytes().all(|b| b.is_ascii_digit())
}

fn ip_literal(address: &str, form: TagForm) -> bool {
    let Some(future) = address.strip_prefix(['v', 'V']) else {
        return address.parse::<std::net::Ipv6Addr>().is_ok()
            || (form == TagForm::Prefix && ipv6_prefix(address));
    };
    // IPvFuture = "v" 1*HEXDIG "." 1*(unreserved / sub-delims / ":")
    let Some((version, host)) = future.split_once('.') else {
        return form == TagForm::Prefix && future.bytes().all(|b| b.is_ascii_hexdigit());
    };
    !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_hexdigit())
        && (form == TagForm::Prefix || !host.is_empty())
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&b))
}

fn ipv6_prefix(address: &str) -> bool {
    // Six hexadecimal groups followed by a dotted IPv4 address take at most 45 bytes.
    if address.len() > 45 {
        return false;
    }

    // Fill out the final IPv4 octets or the missing IPv6 groups, then let the
    // standard parser check the resulting address.
    let mut candidate = address.to_owned();
    let dots = address.matches('.').count();
    if dots > 0 {
        if address.ends_with('.') {
            candidate.push('0');
        }
        for _ in dots..3 {
            candidate.push_str(".0");
        }
    } else if address.ends_with(':') {
        candidate.push(if address.contains("::") { '0' } else { ':' });
    } else {
        candidate.push_str("::");
    }
    candidate.parse::<std::net::Ipv6Addr>().is_ok()
}

fn signed(value: usize) -> isize {
    isize::try_from(value).unwrap_or(isize::MAX)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Chomping {
    Clip,
    Keep,
    Strip,
}

/// Hold line breaks until the next content line determines how they fold,
/// or the chomping indicator determines how many to keep at the end.
#[derive(Default)]
struct BlockScalarValue {
    text: String,
    breaks: usize,
    previous_ordinary: bool,
}

impl BlockScalarValue {
    fn push(&mut self, line: &str, folded: bool) {
        if !line.is_empty() {
            let ordinary = !line.starts_with([' ', '\t']);
            if folded && self.previous_ordinary && ordinary {
                self.breaks -= 1;
                if self.breaks == 0 {
                    self.text.push(' ');
                }
            }
            self.text.extend(std::iter::repeat_n('\n', self.breaks));
            self.text.push_str(line);
            self.previous_ordinary = ordinary;
            self.breaks = 0;
        }
        self.breaks += 1;
    }

    fn finish(mut self, chomp: Chomping) -> String {
        match chomp {
            Chomping::Keep => self.text.extend(std::iter::repeat_n('\n', self.breaks)),
            Chomping::Clip if !self.text.is_empty() => self.text.push('\n'),
            Chomping::Clip | Chomping::Strip => {}
        }
        self.text.shrink_to_fit();
        self.text
    }
}
