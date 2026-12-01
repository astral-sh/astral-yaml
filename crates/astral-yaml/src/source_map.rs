use crate::{Encoding, Position, Span};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;

const CHECKPOINT_BYTES: usize = 1024;

/// Resolves byte spans against a particular YAML source.
///
/// Reuse a map when resolving many spans in the same source. It builds a
/// sparse index on demand. Both endpoints of a range follow the same
/// coordinate rules as [`Position`].
#[derive(Debug)]
pub struct SourceMap<'source> {
    text: &'source str,
    encoding: Option<Encoding>,
    checkpoints: OnceLock<Vec<(usize, Position)>>,
    display_text: OnceLock<Cow<'source, str>>,
}

impl<'source> SourceMap<'source> {
    /// Create a map for UTF-8 text.
    #[must_use]
    pub const fn new(text: &'source str) -> Self {
        Self::with_encoding(text, None)
    }

    pub(crate) const fn with_encoding(text: &'source str, encoding: Option<Encoding>) -> Self {
        Self {
            text,
            encoding,
            checkpoints: OnceLock::new(),
            display_text: OnceLock::new(),
        }
    }

    /// Resolve a UTF-8 byte offset, including the end of the source.
    ///
    /// Returns `None` for offsets outside the source or inside a character.
    #[must_use]
    pub fn position(&self, offset: usize) -> Option<Position> {
        self.text
            .is_char_boundary(offset)
            .then(|| self.position_at_boundary(offset))
    }

    /// Bind a span to this source and resolve its start and exclusive end.
    ///
    /// Returns `None` if either endpoint is outside the source or inside a character.
    #[must_use]
    pub fn range(&self, span: Span) -> Option<SourceRange<'source>> {
        let text = span.slice(self.text)?;
        Some(SourceRange {
            source: self.text,
            text,
            span,
            start: self.position_at_boundary(span.start()),
            end: self.position_at_boundary(span.end()),
            encoding: self.encoding,
        })
    }

    /// Select source lines for displaying a diagnostic, with up to
    /// `before` and `after` lines around the span's endpoints.
    ///
    /// For a point at EOF, the excerpt omits trailing spaces, tabs, and line breaks.
    /// Use [`Self::range`] for exact source text and coordinates.
    ///
    /// Returns `None` for spans outside the source or inside a UTF-8 character.
    #[must_use]
    pub fn excerpt(&self, span: Span, before: usize, after: usize) -> Option<SourceExcerpt<'_>> {
        span.slice(self.text)?;
        let text = self
            .display_text
            .get_or_init(|| {
                // Renderers commonly recognize LF and CRLF. Replacing only bare
                // CR preserves all byte offsets and borrows ordinary input.
                let mut text = Cow::Borrowed(self.text);
                for (offset, _) in self.text.match_indices('\r') {
                    if !self.text[offset + 1..].starts_with('\n') {
                        text.to_mut().replace_range(offset..=offset, "\n");
                    }
                }
                text
            })
            .as_ref();

        let eof = span.is_empty() && span.start() == text.len();
        let (text, highlight) = if eof {
            let tail = text.trim_end_matches([' ', '\t', '\r', '\n']);
            (tail, tail.len()..tail.len())
        } else {
            // Position treats the boundary between CR and LF as column one
            // of the next line. Display it after the complete line break.
            let boundary = |offset| offset + usize::from(text[..offset].ends_with('\r'));
            (text, boundary(span.start())..boundary(span.end()))
        };

        let start = text[..highlight.start]
            .rmatch_indices('\n')
            .nth(before)
            .map_or(0, |(i, _)| i + 1);
        let end = text[highlight.end..]
            .match_indices('\n')
            .nth(after)
            .map_or(text.len(), |(i, _)| highlight.end + i + 1);
        Some(SourceExcerpt {
            text: &text[start..end],
            first_line: self.position_at_boundary(start).line,
            highlight: highlight.start - start..highlight.end - start,
            eof,
        })
    }

    fn position_at_boundary(&self, offset: usize) -> Position {
        // Early positions need no index, even in a large source.
        if offset < CHECKPOINT_BYTES {
            return Position::after(&self.text[..offset]);
        }

        let checkpoints = self.checkpoints.get_or_init(|| self.build_checkpoints());
        let index = checkpoints.partition_point(|&(at, _)| at <= offset);
        let (start, position) = checkpoints[index - 1];
        self.advance(position, start, offset)
    }

    fn build_checkpoints(&self) -> Vec<(usize, Position)> {
        let mut checkpoints = vec![(0, Position::START)];
        let mut start = 0;
        let mut position = Position::START;
        for mut end in (CHECKPOINT_BYTES..self.text.len()).step_by(CHECKPOINT_BYTES) {
            while !self.text.is_char_boundary(end) {
                end += 1;
            }
            position = self.advance(position, start, end);
            checkpoints.push((end, position));
            start = end;
        }
        checkpoints
    }

    fn advance(&self, position: Position, start: usize, end: usize) -> Position {
        let after_cr = self.text.as_bytes()[..start].last() == Some(&b'\r');
        position.advance(&self.text[start..end], after_cr)
    }
}

/// Source lines and a highlight for displaying a diagnostic.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceExcerpt<'a> {
    /// Display text with bare carriage returns replaced by line feeds.
    pub text: &'a str,
    /// One-based source line number of the first displayed line.
    pub first_line: usize,
    /// UTF-8 byte range relative to the display text.
    pub highlight: Range<usize>,
    /// Whether the original span was a point at the end of the input.
    pub eof: bool,
}

/// A span resolved against the exact UTF-8 text it describes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceRange<'source> {
    source: &'source str,
    text: &'source str,
    span: Span,
    start: Position,
    end: Position,
    encoding: Option<Encoding>,
}

impl<'source> SourceRange<'source> {
    /// The complete source containing this range.
    #[must_use]
    pub const fn source(self) -> &'source str {
        self.source
    }

    /// The selected text.
    #[must_use]
    pub const fn text(self) -> &'source str {
        self.text
    }

    /// The selected range in UTF-8 bytes.
    #[must_use]
    pub const fn span(self) -> Span {
        self.span
    }

    /// The inclusive start and exclusive end positions.
    #[must_use]
    pub const fn positions(self) -> (Position, Position) {
        (self.start, self.end)
    }

    /// The span in the original encoding, for ranges resolved by a
    /// [`crate::Source`] map.
    ///
    /// UTF-16 and UTF-32 mappings scan the source through the end of the span.
    #[must_use]
    pub fn original_span(self) -> Option<Span> {
        let encoding = self.encoding?;
        Some(encoding.original_span(&self.source[..self.span.start()], self.text))
    }
}

#[cfg(test)]
mod tests {
    use super::CHECKPOINT_BYTES;
    use crate::parse;

    #[test]
    fn excerpts_use_source_lines_and_relative_byte_offsets() {
        let text = "zero\r\none\rtwo\né\r\nfour\nfive\n";
        let map = super::SourceMap::new(text);
        let offset = text.find('é').unwrap();
        let span = crate::Span::new(offset, offset + 2).unwrap();
        let excerpt = map.excerpt(span, 2, 1).unwrap();
        insta::assert_debug_snapshot!(excerpt, @r#"
        SourceExcerpt {
            text: "one\ntwo\né\r\nfour\n",
            first_line: 2,
            highlight: 8..10,
            eof: false,
        }
        "#);
        assert!(
            map.excerpt(crate::Span::new(offset, offset + 1).unwrap(), 0, 0)
                .is_none()
        );

        let between = text.find('\n').unwrap();
        let point = crate::Span::new(between, between).unwrap();
        let excerpt = map.excerpt(point, 0, 0).unwrap();
        assert_eq!(excerpt.first_line, map.position(between).unwrap().line);
        assert_eq!(excerpt.highlight, 0..0);
    }

    #[test]
    fn eof_excerpt_omits_trailing_blank_lines() {
        let text = "items: [\r\n  é,\n\n  ";
        let map = super::SourceMap::new(text);
        let eof = crate::Span::new(text.len(), text.len()).unwrap();
        insta::assert_debug_snapshot!(map.excerpt(eof, 1, 0).unwrap(), @r#"
        SourceExcerpt {
            text: "items: [\r\n  é,",
            first_line: 1,
            highlight: 15..15,
            eof: true,
        }
        "#);
        assert_eq!(map.range(eof).unwrap().positions().0.line, 4);
    }

    #[test]
    fn checkpoints_preserve_utf8_boundaries_and_crlf() {
        // Put one byte checkpoint inside é and the next between CR and LF.
        let comment_prefix = "# ";
        let before_unicode = "x".repeat(CHECKPOINT_BYTES - comment_prefix.len() - 1);
        let before_crlf = "x".repeat(CHECKPOINT_BYTES - "é".len());
        let text = format!("{comment_prefix}{before_unicode}é{before_crlf}\r\nz");
        let stream = parse(&text).unwrap();
        let map = stream.source_map();
        for offset in 0..=text.len() + 1 {
            assert_eq!(
                map.position(offset),
                stream.position(offset),
                "offset {offset}"
            );
        }
    }
}
