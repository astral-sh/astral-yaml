//! Whitespace edits on parsed syntax. Node spellings stay in the original
//! source, including escapes, properties, directives, and block headers.

use super::lines::Line;
use super::patch::Patches;
use super::span;
use astral_yaml::comments::{AttachedComment, attach};
use astral_yaml::emit::{IMPLICIT_KEY_LIMIT, requires_bom, starts_document_marker};
use astral_yaml::{CollectionStyle, Error, NodeKind, ParseOptions, ScalarStyle, Span, Stream};
use std::borrow::Cow;

/// The stable layout and the location of its first ordinary whitespace change.
#[derive(Debug)]
pub struct Formatted<'a> {
    /// The complete formatted source. Unchanged LF input is borrowed.
    pub text: Cow<'a, str>,
    /// A point in the LF-normalized input. Line ending changes and repairs
    /// to under-indented flow continuations are excluded.
    pub first_layout_edit: Option<Span>,
}

/// Format a parsed stream with LF endings and two-space indentation.
/// Wrap flow collections to fit the line limit in Unicode characters.
/// Unchanged text borrows the input. Scalar spellings, including escapes and
/// folding, are retained. Under-indented flow continuations are repaired.
///
/// # Errors
/// Returns an error if the edits exceed the default parser limits, change
/// document content or comment ownership, or fail to reach a stable layout.
pub fn format_stream<'a>(stream: &Stream<'a>, limit: usize) -> Result<Formatted<'a>, Error> {
    let options = ParseOptions::default();
    match astral_yaml::normalize_line_endings(stream.source()).text {
        Cow::Borrowed(_) => format_lf(stream, options, limit),
        Cow::Owned(text) => {
            let input = astral_yaml::parse_with_options(
                &text,
                ParseOptions {
                    allow_under_indented_flow_nodes: true,
                    ..options
                },
            )?;
            let Formatted {
                text: output,
                first_layout_edit,
            } = format_lf(&input, options, limit)?;
            let output = match output {
                Cow::Borrowed(_) => text,
                Cow::Owned(output) => output,
            };
            Ok(Formatted {
                text: Cow::Owned(output),
                first_layout_edit,
            })
        }
    }
}

impl super::DocumentSyntax {
    /// Format the original spellings and comments using [`format_stream`].
    /// The returned text borrows this document when no edits are needed.
    ///
    /// # Errors
    /// Uses this document's resource limits. Edited output must parse strictly
    /// and preserve the document's content and comment ownership.
    pub fn formatted_yaml(&self, limit: usize) -> Result<Cow<'_, str>, Error> {
        let input = astral_yaml::parse_with_options(self.source(), self.options())?;
        Ok(format_lf(&input, self.options(), limit)?.text)
    }
}

fn format_lf<'a>(
    stream: &Stream<'a>,
    options: ParseOptions,
    limit: usize,
) -> Result<Formatted<'a>, Error> {
    stabilize(stream, options, |input| {
        layout(input, options.max_input_bytes, limit)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Scalar(ScalarStyle),
    Property,
    Comment,
    Verbatim,
    /// Opening delimiter and end offset of its parsed flow collection.
    Open(usize),
    Indicator(char),
}

use Kind::{Indicator, Open};

struct Token<'a> {
    kind: Kind,
    start: usize,
    text: &'a str,
}

impl Token<'_> {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }

    fn can_append_break(&self) -> bool {
        match self.kind {
            Kind::Scalar(style) => style.can_append_break(self.text),
            _ => true,
        }
    }
}

struct Block {
    target: usize,
    start: usize,
    end: usize,
    indent: usize,
}

impl Block {
    fn place(&mut self, parent: Option<&Block>, stream: &Stream<'_>) {
        if let Some(parent) = parent {
            // Indentless sequences keep the indentation of their mapping.
            self.target = parent.target + usize::from(self.indent > parent.indent) * 2;
        } else if self.indent > 0 {
            // Leave room for outdented comments. Aligning one with a key
            // or item can attach it to that child instead of the root.
            let comments = stream.comments();
            let first = comments.partition_point(|c| c.span.start() < self.start);
            let mut inside = comments[first..]
                .iter()
                .take_while(|c| c.span.start() < self.end);
            if inside.any(|comment| {
                let at = comment.span.start();
                Line::at(stream.source(), at).column(at) < self.indent
            }) {
                self.target = 2;
            }
        }
    }
}

// Protect scalar and property spellings before looking for punctuation.
// The remaining non-whitespace characters are YAML indicators.
fn tokens<'a>(stream: &Stream<'a>) -> (Vec<Token<'a>>, Vec<Block>, Vec<Span>) {
    let source = stream.source();
    let mut ranges = Vec::new();
    let mut blocks = Vec::new();
    let mut keys = Vec::new();
    let mut protect = |span: Span, kind| {
        if !span.is_empty() {
            ranges.push((span, kind));
        }
    };
    for node in stream.nodes() {
        for property in node.anchor.iter().chain(&node.tag) {
            protect(property.span, Kind::Property);
        }
        let (style, entries) = match &node.kind {
            NodeKind::Scalar(scalar) => {
                protect(scalar.protected_span(source), Kind::Scalar(scalar.style));
                continue;
            }
            NodeKind::Alias { .. } => {
                protect(node.span, Kind::Property);
                continue;
            }
            NodeKind::Mapping { style, entries } => (*style, entries.as_slice()),
            NodeKind::Sequence { style, .. } => (*style, [].as_slice()),
        };
        let start = node.content_span(source).start();
        // Compact flow pairs start at their sole entry and have no braces.
        if node.has_flow_delimiters() {
            protect(span(start, start + 1), Open(node.span.end()));
            continue;
        }

        let mut target = 0;
        for entry in entries {
            let key = &stream.nodes()[entry.key.index()];
            if entry.is_explicit_key(stream) {
                continue; // Explicit '?' key.
            }
            if matches!(
                key.kind,
                NodeKind::Sequence { .. } | NodeKind::Mapping { .. }
            ) {
                keys.push(key.span);
            } else if needs_indent(source, key.span.start())
                && !matches!(key.span.slice(source), Some("---" | "..."))
            {
                target = 2;
            }
        }
        if style == CollectionStyle::Block {
            blocks.push(Block {
                target,
                start,
                end: node.span.end(),
                indent: Line::at(source, start).column(start),
            });
        }
    }
    for comment in stream.comments() {
        // Leave trailing whitespace in the gap. Comment text excludes '#'.
        let start = comment.span.start();
        protect(
            span(start, start + 1 + comment_text(comment).len()),
            Kind::Comment,
        );
    }
    for doc in stream.documents() {
        for directive in &doc.directives {
            protect(directive.span, Kind::Verbatim);
        }
        if let Some(marker) = doc.start_marker {
            protect(marker, Kind::Verbatim);
        }
    }
    for &marker in stream
        .document_end_markers()
        .iter()
        .chain(stream.byte_order_marks())
    {
        protect(marker, Kind::Verbatim);
    }
    blocks.sort_by_key(|block| block.start);
    let mut tokens = spelled_tokens(source, ranges);
    // Prefix comments aligned with the first item move with its block.
    for block in &mut blocks {
        let first = tokens.partition_point(|token| token.start < block.start);
        for comment in tokens[..first]
            .iter()
            .rev()
            .take_while(|t| t.kind == Kind::Comment)
        {
            let line = Line::at(source, comment.start);
            if !line.own_line(comment.start) {
                break;
            }
            block.start = comment.start;
        }
    }
    keys.sort_by_key(|key| key.start());
    protect_long_keys(&mut tokens, &keys, source);
    (tokens, blocks, keys)
}

fn spelled_tokens(source: &str, mut ranges: Vec<(Span, Kind)>) -> Vec<Token<'_>> {
    ranges.sort_by_key(|(span, _)| span.start());

    let mut tokens = Vec::new();
    let mut offset = 0;
    for (span, kind) in ranges {
        // Block scalar headers can contain a comment.
        if span.start() < offset {
            continue;
        }
        indicators(&mut tokens, source, offset, span.start());
        tokens.push(Token {
            kind,
            start: span.start(),
            text: span.slice(source).expect("parsed token span"),
        });
        offset = span.end();
    }
    indicators(&mut tokens, source, offset, source.len());
    tokens
}

fn indicators<'a>(tokens: &mut Vec<Token<'a>>, source: &'a str, from: usize, to: usize) {
    for (offset, ch) in source[from..to].char_indices() {
        if !ch.is_ascii_whitespace() {
            let start = from + offset;
            tokens.push(Token {
                kind: Indicator(ch),
                start,
                text: &source[start..start + ch.len_utf8()],
            });
        }
    }
}

fn spaces(output: &mut String, count: usize) {
    output.extend(std::iter::repeat_n(' ', count));
}

fn separation(left: Kind, right: Kind, separated: bool) -> bool {
    match (left, right) {
        (_, Kind::Comment) | (Kind::Property, Indicator(':')) => separated,
        (Indicator('?'), Indicator(']' | '}' | ',')) => true,
        (Open(_), _) | (_, Indicator(']' | '}' | ',')) => false,
        (_, Indicator(':')) => matches!(left, Indicator('?' | '-' | ',')),
        (Indicator(':' | ',' | '-' | '?'), _) => true,
        _ => separated,
    }
}

// Shift only the indentation of continuation lines. Spaces beyond a block
// scalar's content indent, even on otherwise empty lines, can be significant.
fn reindent(
    token: &Token<'_>,
    active: &[Block],
    flow: Option<&Flow>,
    patches: &mut Whitespace<'_, '_>,
    padding: &mut String,
) -> Result<(), Error> {
    let Some((_, lines)) = token.text.split_once('\n') else {
        return Ok(());
    };
    // An outdented comment can move with an enclosing block even if the
    // scalar's parent keeps its indentation.
    if active.iter().all(|block| block.target == block.indent)
        && !patches.repairs_flow(token.start, token.end())
    {
        return Ok(());
    }

    let block = active.last().expect("enclosing block");
    let continuation = flow.map_or(block.target + 2, |flow| flow.indent + 4);
    let mut offset = token.end() - lines.len();
    for line in lines.split_inclusive('\n') {
        // A protected tab prefix belongs to the following comment's line.
        if !line.ends_with('\n')
            && matches!(
                token.kind,
                Kind::Scalar(ScalarStyle::Literal | ScalarStyle::Folded)
            )
            && patches.stream.source()[token.end()..].starts_with('#')
        {
            let indent = comment_indent(active, line.len());
            if indent != line.len() {
                padding.clear();
                padding.push('\t');
                spaces(padding, indent.saturating_sub(1));
                patches.edit(span(offset, token.end()), padding)?;
            }
            break;
        }
        let mut rest = line.trim_start_matches(' ');
        let prefix = line.len() - rest.len();
        let indent = if patches.repairs_flow(offset + prefix, offset + prefix) {
            // Only quoted scalars can have relaxed continuation indentation.
            rest = rest.trim_start_matches([' ', '\t']);
            if rest == "\n" { 0 } else { continuation }
        } else if prefix > 0 {
            // An unterminated blank line still counts for block chomping.
            (prefix + block.target)
                .saturating_sub(block.indent)
                .max(usize::from(rest.is_empty()))
        } else {
            0
        };
        padding.clear();
        spaces(padding, indent);
        patches.edit(span(offset, offset + line.len() - rest.len()), padding)?;
        offset += line.len();
    }
    Ok(())
}

// Adding spaces after commas can push an implicit key over YAML's
// 1024-character limit. Keep the original punctuation in that case.
fn protect_long_keys<'a>(tokens: &mut Vec<Token<'a>>, keys: &[Span], source: &'a str) {
    let mut protected_end = 0;
    for &key in keys {
        if key.start() < protected_end || key.len() <= IMPLICIT_KEY_LIMIT / 2 {
            continue;
        }
        let start = tokens.partition_point(|token| token.start < key.start());
        let end = tokens.partition_point(|token| token.start < key.end());
        let spelling = &tokens[start..end];
        if !fits(spelling, key.end(), source, IMPLICIT_KEY_LIMIT, None) {
            tokens[start].kind = Kind::Verbatim;
            tokens[start].text = key.slice(source).expect("parsed key span");
            protected_end = key.end();
        }
    }
    if protected_end > 0 {
        // Drop the punctuation and scalars covered by a verbatim key.
        tokens.dedup_by(|next, previous| next.start < previous.end());
    }
}

// A flat collection must fit along with everything through the next
// possible break, such as a mapping value or a comma and inline comment.
fn fits(
    tokens: &[Token<'_>],
    end: usize,
    source: &str,
    limit: usize,
    parent: Option<&Flow>,
) -> bool {
    let mut width = tokens[0].text.chars().count();
    for pair in tokens.windows(2) {
        let left = &pair[0];
        let right = &pair[1];
        let gap = &source[left.end()..right.start];
        let suffix = right.start >= end;
        if suffix && line_break(parent, left.kind, right.kind, gap) {
            break;
        }
        if !suffix && right.kind == Kind::Comment {
            return false;
        }

        let space = separation(left.kind, right.kind, !gap.is_empty());
        let line = right.text.split('\n').next().expect("first line");
        width += usize::from(space) + line.chars().count();
        if width > limit {
            return false;
        }
        // A multiline scalar forces expansion inside the collection.
        // After the closing delimiter only its first line counts.
        if line.len() < right.text.len() {
            return suffix;
        }
    }
    true
}

struct Flow {
    expanded: bool,
    indent: usize,
}

fn line_break(flow: Option<&Flow>, left: Kind, right: Kind, gap: &str) -> bool {
    let Some(flow) = flow else {
        return gap.contains('\n');
    };
    flow.expanded
        && match (left, right) {
            (_, Kind::Comment) => gap.contains('\n'),
            (Open(_), Indicator(']' | '}')) => false, // Keep empty collections together.
            (_, Indicator(']' | '}')) | (Open(_) | Indicator(',') | Kind::Comment, _) => true,
            _ => false,
        }
}

// Keep document markers out of column zero. Without a BOM the first
// character must remain ASCII so a byte reader can detect the encoding.
fn needs_indent(source: &str, start: usize) -> bool {
    let (prefix, text) = source.split_at(start);
    starts_document_marker(text)
        || (text.starts_with(requires_bom)
            && !prefix.is_empty()
            && prefix.trim_end_matches([' ', '\t']).is_empty())
}

fn comment_indent(active: &[Block], indent: usize) -> usize {
    // Preserve alignment with the deepest block at or left of the
    // comment, without shifting it into a more deeply nested block.
    let mut column = indent;
    for block in active {
        if indent < block.indent {
            return column.min(block.target.saturating_sub(1));
        }
        column = block.target + indent - block.indent;
    }
    column
}

fn indentation(source: &str, token: &Token<'_>, active: &[Block], indent: usize) -> usize {
    if token.kind == Kind::Comment {
        comment_indent(active, indent)
    } else if let Some(block) = active.last() {
        block.target + usize::from(indent > block.indent) * 2
    } else if token.kind == Kind::Scalar(ScalarStyle::Plain) && needs_indent(source, token.start) {
        2
    } else {
        0
    }
}

// The parser points to the first non-indentation byte, which may be
// immediately after an empty gap. Include both endpoints when classifying it.
struct Whitespace<'s, 'a> {
    stream: &'s Stream<'a>,
    output: Patches<'a>,
    first_layout_edit: Option<Span>,
}

impl Whitespace<'_, '_> {
    fn repairs_flow(&self, start: usize, end: usize) -> bool {
        let offsets = self.stream.under_indented_flow_offsets();
        let index = offsets.partition_point(|&at| at < start);
        offsets.get(index).is_some_and(|&at| at <= end)
    }

    fn edit(&mut self, range: Span, replacement: &str) -> Result<(), Error> {
        let original = range.slice(self.stream.source()).expect("source gap");
        if original == replacement {
            return Ok(());
        }
        self.output
            .replace(range, replacement)
            .map_err(|message| Error::new(message, range))?;
        if self.first_layout_edit.is_none() && !self.repairs_flow(range.start(), range.end()) {
            let common = original
                .bytes()
                .zip(replacement.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let at = range.start() + common;
            self.first_layout_edit = Some(span(at, at));
        }
        Ok(())
    }
}

fn layout<'a>(stream: &Stream<'a>, bytes: usize, limit: usize) -> Result<Formatted<'a>, Error> {
    let source = stream.source();
    let (tokens, blocks, keys) = tokens(stream);
    let mut keys = keys.into_iter().peekable();
    let mut blocks = blocks.into_iter().peekable();
    let mut active: Vec<Block> = Vec::new();
    let mut flows: Vec<Flow> = Vec::new();
    let mut patches = Whitespace {
        stream,
        output: Patches::new(source, bytes),
        first_layout_edit: None,
    };
    let mut gap_text = String::new();
    let mut end = 0;
    let mut previous = Kind::Verbatim;
    for (index, token) in tokens.iter().enumerate() {
        // A trailing comment can terminate a block scalar. Keep it relative
        // to the block until the next content token.
        let opening = blocks.next_if(|b| b.start == token.start);
        while (token.kind != Kind::Comment || opening.is_some())
            && active.last().is_some_and(|b| b.end <= token.start)
        {
            active.pop();
        }
        if let Some(mut block) = opening {
            block.place(active.last(), stream);
            active.push(block);
        }
        let gap = &source[end..token.start];
        gap_text.clear();
        let parent = flows.last();
        let at_start =
            parent.is_none() && (end == 0 || source[..end].ends_with(['\n', '\u{feff}']));
        if at_start || line_break(parent, previous, token.kind, gap) {
            // Blank lines separate detached comments from nearby items.
            gap_text.extend(gap.chars().filter(|&ch| ch == '\n'));
            let indent = if let Some(flow) = parent {
                if gap_text.is_empty() {
                    gap_text.push('\n');
                }
                let close = matches!(token.kind, Indicator(']' | '}'));
                flow.indent + if close { 0 } else { 2 }
            } else {
                let column = gap.rsplit('\n').next().expect("last line").len();
                indentation(source, token, &active, column)
            };
            spaces(&mut gap_text, indent);
        } else if separation(previous, token.kind, !gap.is_empty()) {
            gap_text.push(' ');
        }
        patches.edit(span(end, token.start), &gap_text)?;
        if let Open(close) = token.kind {
            while keys.peek().is_some_and(|key| key.end() <= token.start) {
                keys.next();
            }
            let key = keys.peek().is_some_and(|key| key.start() <= token.start);
            let expanded = !key
                && parent.is_none_or(|flow| flow.expanded)
                && !fits(
                    &tokens[index..],
                    close,
                    source,
                    limit.saturating_sub(patches.output.column(token.start)),
                    parent,
                );
            let indent = match parent {
                Some(flow) => flow.indent + 2,
                None => active.last().map_or(0, |block| block.target + 2),
            };
            flows.push(Flow { expanded, indent });
        } else if matches!(token.kind, Indicator(']' | '}')) {
            flows.pop();
        }
        if !active.is_empty() && matches!(token.kind, Kind::Scalar(_)) {
            reindent(token, &active, flows.last(), &mut patches, &mut gap_text)?;
        }
        previous = token.kind;
        end = token.end();
    }
    let suffix = &source[end..];
    gap_text.clear();
    gap_text.extend(suffix.chars().filter(|&ch| ch == '\n'));
    if gap_text.is_empty()
        && end > 0
        && !source[..end].ends_with('\n')
        && tokens.last().is_some_and(Token::can_append_break)
    {
        gap_text.push('\n');
    }
    patches.edit(span(end, source.len()), &gap_text)?;
    let text = patches
        .output
        .finish()
        .map_err(|message| Error::new(message, stream.span()))?;
    Ok(Formatted {
        text,
        first_layout_edit: patches.first_layout_edit,
    })
}

fn comment_text<'a>(comment: &astral_yaml::Comment<'a>) -> &'a str {
    comment.text.trim_end_matches([' ', '\t'])
}

fn same_content(before: &Stream<'_>, after: &Stream<'_>) -> bool {
    if before.nodes().len() != after.nodes().len()
        || before.documents().len() != after.documents().len()
        || before.document_end_markers().len() != after.document_end_markers().len()
        || before.byte_order_marks().len() != after.byte_order_marks().len()
        || !before
            .comments()
            .iter()
            .map(comment_text)
            .eq(after.comments().iter().map(comment_text))
    {
        return false;
    }
    for (a, b) in before.documents().iter().zip(after.documents()) {
        if a.root != b.root
            || a.start_marker.is_some() != b.start_marker.is_some()
            || a.end_marker.is_some() != b.end_marker.is_some()
            || !a
                .directives
                .iter()
                .map(|d| (d.name, d.arguments))
                .eq(b.directives.iter().map(|d| (d.name, d.arguments)))
        {
            return false;
        }
    }
    // Compare arena edges directly, so recursive aliases never expand.
    before.nodes().iter().zip(after.nodes()).all(|(a, b)| {
        a.anchor.as_ref().map(|p| &p.value) == b.anchor.as_ref().map(|p| &p.value)
            && a.tag.as_ref().map(|p| &p.value) == b.tag.as_ref().map(|p| &p.value)
            && match (&a.kind, &b.kind) {
                (NodeKind::Scalar(a), NodeKind::Scalar(b)) => {
                    a.style == b.style && a.value == b.value
                }
                (
                    NodeKind::Mapping { entries: a, style },
                    NodeKind::Mapping {
                        entries: b,
                        style: other,
                    },
                ) => {
                    style == other
                        && a.iter()
                            .map(|e| (e.key, e.value))
                            .eq(b.iter().map(|e| (e.key, e.value)))
                }
                (a, b) => a == b,
            }
    })
}

fn verify(before: &Stream<'_>, after: &Stream<'_>) -> Result<(), Error> {
    let error = |message| Error::new(message, before.span());
    if after.source().contains('\r') {
        return Err(error("formatter introduced a non-LF line ending"));
    }
    if !same_content(before, after) {
        return Err(error("formatting changed document content"));
    }
    // Text was compared in source order, including comment-only streams.
    let placement = |(id, c): (_, AttachedComment<'_>)| (id, c.placement);
    for document in 0..before.documents().len() {
        let old = attach(before, document)?.map(placement);
        let new = attach(after, document)?.map(placement);
        if !old.eq(new) {
            return Err(error("formatting changed comment ownership or placement"));
        }
    }
    Ok(())
}

// Every changed candidate must parse under the strict policy, preserve the
// input's graph, and eventually stop producing edits.
fn stabilize<'a>(
    stream: &Stream<'a>,
    options: ParseOptions,
    layout: impl for<'s> Fn(&Stream<'s>) -> Result<Formatted<'s>, Error>,
) -> Result<Formatted<'a>, Error> {
    const MAX_PASSES: usize = 8;
    let error = |message| Error::new(message, stream.span());
    let formatted = layout(stream)?;
    let Cow::Owned(mut output) = formatted.text else {
        if !stream.under_indented_flow_offsets().is_empty() {
            return Err(error("formatter did not repair flow indentation"));
        }
        return Ok(formatted);
    };
    let strict = ParseOptions {
        allow_under_indented_flow_nodes: false,
        ..options
    };
    for _ in 0..MAX_PASSES {
        let parsed = astral_yaml::parse_with_options(&output, strict)?;
        verify(stream, &parsed)?;
        let Cow::Owned(next) = layout(&parsed)?.text else {
            return Ok(Formatted {
                text: Cow::Owned(output),
                first_layout_edit: formatted.first_layout_edit,
            });
        };
        output = next;
    }
    Err(error("formatting did not converge"))
}

#[cfg(test)]
mod tests;
