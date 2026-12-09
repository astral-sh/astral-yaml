//! Replace source regions with rendered YAML.
//!
//! Reserve each region before rendering so its whitespace cannot overlap another
//! replacement. [`PatchSet`] checks ranges and output size before assembling the result.

use super::emit::{self, Context, Ending, Fragment};
use super::layout::Layout;
use super::lines::Line;
use super::source::Source;
use super::view::Emission;
use super::{Comment, DocumentSyntax};
use astral_yaml::comments::CommentPlacement;
use astral_yaml::{Error, NodeId, Span};
use std::borrow::Cow;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum OuterComments {
    Include,
    Exclude,
}

/// Return the source range covering `id` and its descendants' comments.
/// `outer` controls whether the node's own comments extend this range.
pub(super) fn region(source: &Source, id: NodeId, outer: OuterComments) -> Span {
    let body = source.body_span(id);
    let mut start = body.start();
    let mut end = body.end();
    let mut pending = vec![id];
    while let Some(current) = pending.pop() {
        let node = &source.nodes[current.index()];
        if current != id || outer == OuterComments::Include {
            for comment in &node.comments {
                start = start.min(comment.span.start());
                end = end.max(comment.span.end());
            }
        }
        node.kind.append_children_to(&mut pending);
    }
    Span::new(start, end).expect("ordered source ranges")
}

pub(super) fn indent(source: &str, at: usize) -> usize {
    Line::at(source, at).indent(at)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Start {
    Node(Context),
    AfterIndicator(usize),
}

pub(super) enum Separator {
    None,
    Space,
    Line(usize),
}

/// Formatting needed to join a rendered node to the surrounding source.
pub(super) struct Placement<'comments, Location> {
    pub(super) comments: &'comments [Comment<Location>],
    pub(super) start: Start,
    pub(super) before: Separator,
    pub(super) at_column_zero: bool,
    pub(super) comment_follows: bool,
    pub(super) diagnostic_span: Span,
}

enum RootLine {
    Standalone { start: usize },
    Shared,
}

/// The source range a replacement is allowed to consume.
///
/// This includes adjacent whitespace needed to end a scalar or comment. Reserve
/// it before checking overlap, even if rendering later leaves some of it unused.
pub(super) struct Boundary<'source> {
    source: &'source str,
    body: Span,
    reserved: Span,
    line: Line,
    erased: Option<RootLine>,
    end_marker: Option<Span>,
}

impl<'source> Boundary<'source> {
    pub(super) fn new(
        source: &'source str,
        body: Span,
        line: Line,
        erase_root: bool,
        end_marker: Option<Span>,
    ) -> Self {
        let erased = (erase_root && !body.is_empty()).then(|| {
            let prefix = &source[body.start() - line.column(body.start())..body.start()];
            if prefix.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
                RootLine::Standalone {
                    start: body.start() - prefix.len(),
                }
            } else {
                RootLine::Shared
            }
        });
        let start = match erased {
            Some(RootLine::Standalone { start }) => start,
            _ => body.start(),
        };
        Self {
            source,
            body,
            reserved: super::span(start, following_line_breaks(source, body.end())),
            erased,
            end_marker,
            line,
        }
    }

    pub(super) fn body(&self) -> Span {
        self.body
    }

    pub(super) fn reserved(&self) -> Span {
        self.reserved
    }

    fn placement<'comments, Location: Copy + Into<Option<Span>>>(
        &self,
        start: Start,
        comments: &'comments [Comment<Location>],
        all_comments: &[Comment<Location>],
        own_line: bool,
    ) -> Placement<'comments, Location> {
        let at = self.body.start();
        let line_start = at - self.line.column(at);
        let terminated = self.body.is_empty()
            && all_comments.iter().any(|comment| {
                comment.span.into().is_some_and(|span| {
                    span.start() >= line_start && span.end() <= self.body.start()
                })
            });
        let before = if let Start::Node(context) = start
            && (terminated || (own_line && !self.line.own_line(at)))
        {
            Separator::Line(context.indent)
        } else if self.body.is_empty()
            && matches!(
                self.source.as_bytes()[..self.body.start()].last(),
                Some(b':' | b'-' | b'?')
            )
        {
            Separator::Space
        } else {
            Separator::None
        };
        Placement {
            comments,
            start,
            before,
            at_column_zero: self.line.column(at) == 0,
            comment_follows: self.body.is_empty()
                && self.source.as_bytes().get(self.body.end()) == Some(&b'#'),
            diagnostic_span: self.body,
        }
    }

    /// Finish the fragment's line break and choose its replacement range.
    /// The range must stay within the whitespace reserved before rendering.
    fn complete(&self, mut fragment: Fragment, limit: usize) -> Result<Replacement, Error> {
        let mut span = self.body;
        match fragment.ending {
            Ending::BlockScalar => span = super::span(span.start(), self.reserved.end()),
            _ if self.erased.is_some() => {
                span = self.reserved;
                if matches!(self.erased, Some(RootLine::Shared))
                    && self.source[self.body.start()..span.end()].contains('\n')
                {
                    // The root's token disappears, but a retained document
                    // marker still needs its line terminator.
                    let without_indent = fragment.text.trim_end_matches(' ');
                    if without_indent.ends_with('\n') {
                        fragment.text.truncate(without_indent.len());
                    } else {
                        fragment.text.push('\n');
                    }
                    fragment.ending = Ending::Token;
                }
            }
            _ => {}
        }
        let suffix = &self.source[span.end()..];
        let trimmed = suffix.trim_start_matches([' ', '\t']);
        let suffix_has_break = trimmed.starts_with('\n');
        // A property-only node can end with an emitted separator. Reuse the
        // original spacing when it lies outside the replacement.
        if matches!(fragment.ending, Ending::Token)
            && fragment.text.ends_with(' ')
            && suffix.starts_with([' ', '\t'])
        {
            fragment.text.pop();
        }
        if matches!(fragment.ending, Ending::Comment) && suffix_has_break {
            // Reuse the retained terminator, excluding spaces that would
            // otherwise become part of the emitted comment's text.
            span = super::span(span.start(), span.end() + (suffix.len() - trimmed.len()));
        }
        let needs_break = matches!(fragment.ending, Ending::Comment)
            || suffix.starts_with('\u{feff}')
            || self
                .end_marker
                .is_some_and(|marker| marker.start() == span.end())
            || (!span.is_empty() && self.source[..span.end()].ends_with('\n'));
        if needs_break
            && !fragment.text.is_empty()
            && !fragment.text.ends_with('\n')
            && !suffix_has_break
        {
            fragment.text.push('\n');
        }
        if fragment.text.len() > limit {
            return Err(Error::new(
                "emitted YAML exceeds input byte limit",
                self.body,
            ));
        }
        Ok(Replacement {
            span,
            text: fragment.text,
            last_block_child_indent: fragment.last_block_child_indent,
        })
    }
}

/// Rendered text and the source range it replaces.
#[derive(Debug)]
pub(super) struct Replacement {
    pub(super) text: String,
    pub(super) span: Span,
    last_block_child_indent: Option<usize>,
}

/// Normalize the root while keeping its retained suffix comments outside the final child.
pub(super) fn normalize(document: &DocumentSyntax, region: Span) -> Result<String, Error> {
    let source = &document.source;
    let rendered = render(document, source.root, region)?;
    let mut patches = vec![(rendered.span, rendered.text)];
    if let Some(child_indent) = rendered.last_block_child_indent {
        let root_indent = indent(&source.text, region.start());
        let end = source.end_marker.map_or(source.text.len(), Span::start);
        let suffix = rendered.span.end()..end;
        for comment in &source.nodes[source.root.index()].comments {
            let at = comment.span.start();
            if !matches!(
                comment.placement,
                CommentPlacement::Trailing | CommentPlacement::Detached
            ) || !suffix.contains(&at)
            {
                continue;
            }
            let column = Line::at(&source.text, at).column(at);
            if column >= child_indent {
                let start = at - (column - root_indent);
                patches.push((super::span(start, at), String::new()));
            }
        }
    }
    apply(source, patches, region, |error, _| error)
}

pub(super) fn render<'syntax, Location: Copy + Into<Option<Span>> + 'syntax>(
    document: impl Into<Emission<'syntax, Location>>,
    id: NodeId,
    region: Span,
) -> Result<Replacement, Error> {
    let document = document.into();
    let Emission { syntax, source } = document;
    let root = id == syntax.root;
    let node = &syntax.nodes[id.index()];
    let line = Line::at(&source.text, region.start());
    let indent = line.indent(region.start());
    let layout = Layout::new(syntax);
    let region = if root && layout.tail(id).is_some() {
        let parent = if matches!(node.kind, super::NodeKind::Scalar { .. }) {
            0
        } else {
            indent
        };
        include_scalar_trailing_comments(&source.text, region, &node.comments, parent + 2)
    } else {
        region
    };
    let boundary = Boundary::new(
        &source.text,
        region,
        line,
        root && emit::omitted(node),
        source.end_marker,
    );
    render_with_comments(
        document,
        id,
        &boundary,
        Start::Node(Context::block(indent, if root { 0 } else { indent })),
        &node.comments,
        &layout,
    )
}

/// Include suffix comments that could become content or attach to a nested
/// collection when a block scalar and its parent move to shallower indentation.
fn include_scalar_trailing_comments<Location: Copy + Into<Option<Span>>>(
    source: &str,
    region: Span,
    comments: &[Comment<Location>],
    minimum_indent: usize,
) -> Span {
    let mut region_end = region.end();
    let mut previous_end = region_end;
    for comment in comments {
        let Some(span) = comment
            .span
            .into()
            .filter(|span| span.start() >= region.end())
        else {
            continue;
        };
        if comment.placement != CommentPlacement::Trailing
            || !source
                .get(previous_end..span.start())
                .is_some_and(|gap| gap.bytes().all(|byte| byte.is_ascii_whitespace()))
        {
            break;
        }
        if indent(source, span.start()) >= minimum_indent {
            region_end = span.end();
        }
        previous_end = span.end();
    }
    super::span(region.start(), region_end)
}

pub(super) fn render_with_comments<'syntax, Location: Copy + Into<Option<Span>> + 'syntax>(
    Emission { syntax, source }: Emission<'syntax, Location>,
    id: NodeId,
    boundary: &Boundary<'_>,
    start: Start,
    root_comments: &'syntax [Comment<Location>],
    layout: &Layout,
) -> Result<Replacement, Error> {
    let region = boundary.body();
    let visible: Vec<_> = root_comments
        .iter()
        .filter(|comment| comment.span.into().is_none_or(|span| region.contains(span)))
        .cloned()
        .collect();
    let own_line = id == syntax.root
        && (emit::block_collection(&syntax.nodes[id.index()].kind, layout.flow(id))
            || visible
                .iter()
                .any(|comment| comment.placement == CommentPlacement::Leading));
    let placement = boundary.placement(start, &visible, root_comments, own_line);
    let fragment = emit::render(syntax, source.options, id, &placement, layout)?;
    boundary.complete(fragment, source.options.max_input_bytes)
}

/// Skip whitespace through the last line break before the next token.
/// Leave that token's indentation untouched. At EOF, consume all remaining whitespace.
fn following_line_breaks(source: &str, start: usize) -> usize {
    let suffix = &source[start..];
    match suffix.bytes().position(|byte| !byte.is_ascii_whitespace()) {
        Some(index) => suffix[..index]
            .rfind('\n')
            .map_or(start, |offset| start + offset + 1),
        None => source.len(),
    }
}

/// Preserve stream marks crossed by a rewrite, including those between its comments.
/// Prefix lines are counted from the start of the stream and suffix lines from the end.
/// When an edit removes those lines, the marks stay outside the document content.
pub(super) fn apply<E: From<Error>>(
    source: &Source,
    patches: Vec<(Span, String)>,
    span: Span,
    parse_error: impl FnOnce(Error, String) -> E,
) -> Result<String, E> {
    let error = |message| E::from(Error::new(message, span));
    let marks = &source.byte_order_marks;
    let mut regions = Vec::new();
    if !marks.is_empty() {
        regions.extend(patches.iter().map(|(span, _)| *span));
    }
    let limit = source.options.max_input_bytes;
    let set = PatchSet::new(&source.text, patches, limit).map_err(error)?;
    let mut covered = Vec::new();
    for region in regions {
        let first = marks.partition_point(|mark| mark.start() < region.start());
        let last = marks.partition_point(|mark| mark.start() < region.end());
        covered.extend_from_slice(&marks[first..last]);
    }
    if covered.is_empty() {
        return Ok(set.apply());
    }
    if covered.len() > (limit - set.length) / '\u{feff}'.len_utf8() {
        return Err(error("emitted YAML exceeds input byte limit"));
    }

    let output = set.apply();
    // A failed parse refers to the candidate before the marks are restored.
    let stream = match astral_yaml::parse_with_options(&output, source.options) {
        Ok(stream) => stream,
        Err(error) => return Err(parse_error(error, output)),
    };
    let [document] = stream.documents() else {
        return Err(error("expected exactly one document"));
    };
    let root = &stream.nodes()[document.root.index()];
    let mut insertions = std::collections::BTreeMap::<usize, usize>::new();
    covered.sort_unstable_by_key(|mark| mark.start());
    let split =
        covered.partition_point(|mark| mark.start() < source.body_span(source.root).start());
    let (prefix, suffix) = covered.split_at(split);

    let mut lines = memchr::memchr_iter(b'\n', &output.as_bytes()[..document.span.start()]);
    let mut at = 0;
    let mut previous = 0;
    for mark in prefix {
        for _ in memchr::memchr_iter(b'\n', &source.text.as_bytes()[previous..mark.start()]) {
            if let Some(newline) = lines.next() {
                at = newline + 1;
            }
        }
        *insertions.entry(at).or_default() += 1;
        previous = mark.start();
    }

    let end = root.span.end();
    let boundary = if output[..end].ends_with('\n') {
        end
    } else {
        output[end..]
            .find('\n')
            .map_or(output.len(), |newline| end + newline + 1)
    };
    let mut lines = memchr::memrchr_iter(b'\n', &output.as_bytes()[boundary..])
        .map(|newline| boundary + newline + 1);
    let mut at = lines.next().unwrap_or(boundary);
    let mut previous = source.text.len();
    for mark in suffix.iter().rev() {
        for _ in memchr::memchr_iter(b'\n', &source.text.as_bytes()[mark.start()..previous]) {
            at = lines.next().unwrap_or(boundary);
        }
        *insertions.entry(at).or_default() += 1;
        previous = mark.start();
    }

    let patches = insertions
        .into_iter()
        .map(|(at, count)| {
            let mut text = String::new();
            if at == output.len() && !output.ends_with('\n') {
                text.push('\n');
            }
            text.extend(std::iter::repeat_n('\u{feff}', count));
            (super::span(at, at), text)
        })
        .collect();
    PatchSet::new(&output, patches, limit)
        .map(PatchSet::apply)
        .map_err(error)
}

/// Source replacements ready to apply.
///
/// Construction checks for overlapping ranges, invalid UTF-8 boundaries, and
/// excessive output size. Applying the patches only concatenates the checked segments.
struct PatchSet<'source> {
    segments: Vec<Cow<'source, str>>,
    length: usize,
}

impl<'source> PatchSet<'source> {
    fn new(
        source: &'source str,
        mut patches: Vec<(Span, String)>,
        limit: usize,
    ) -> Result<Self, &'static str> {
        // Stable order preserves multiple insertions at the same boundary.
        // Insertions precede nonempty replacements starting at that boundary.
        patches.sort_by_key(|(span, _)| (span.start(), span.end()));
        let mut segments = Vec::new();
        let mut position = 0;
        let mut length = 0usize;
        for (span, replacement) in patches {
            let prefix = source
                .get(position..span.start())
                .ok_or("overlapping or invalid source patches")?;
            source
                .get(span.start()..span.end())
                .ok_or("overlapping or invalid source patches")?;
            length = length
                .checked_add(prefix.len())
                .and_then(|size| size.checked_add(replacement.len()))
                .filter(|&size| size <= limit)
                .ok_or("emitted YAML exceeds input byte limit")?;
            segments.extend([Cow::Borrowed(prefix), Cow::Owned(replacement)]);
            position = span.end();
        }
        let suffix = &source[position..];
        length = length
            .checked_add(suffix.len())
            .filter(|&size| size <= limit)
            .ok_or("emitted YAML exceeds input byte limit")?;
        segments.push(Cow::Borrowed(suffix));
        Ok(Self { segments, length })
    }

    fn apply(self) -> String {
        let mut output = String::with_capacity(self.length);
        for segment in self.segments {
            output.push_str(&segment);
        }
        output
    }
}
