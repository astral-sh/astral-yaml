use crate::{Encoding, Position, Span};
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
