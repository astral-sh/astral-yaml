use crate::Span;
use std::fmt;

/// A byte span and the line and column at its start, when available.
///
/// When the span refers to encoded bytes, the position refers to the decoded text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Location {
    /// The byte range in the source.
    pub span: Span,
    /// The position at the start of the span.
    pub position: Option<Position>,
}

impl Location {
    /// Resolve the start of the span using the UTF-8 source that supplied it.
    ///
    /// Keeps an existing position.
    #[must_use]
    pub fn with_source(mut self, source: &str) -> Self {
        self.position = self
            .position
            .or_else(|| Position::from_offset(source, self.span.start()));
        self
    }
}

impl From<Span> for Location {
    fn from(span: Span) -> Self {
        Self {
            span,
            position: None,
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (start, end) = (self.span.start(), self.span.end());
        write!(f, "bytes {start}..{end}")?;
        if let Some(Position { line, column }) = self.position {
            write!(f, " (line {line}, column {column})")?;
        }
        Ok(())
    }
}

/// A one-based position in YAML source text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Position {
    /// The line number.
    pub line: usize,
    /// The column, counted in Unicode scalar values.
    pub column: usize,
}

impl Position {
    pub(crate) const START: Self = Self { line: 1, column: 1 };

    /// Resolve a UTF-8 byte offset to a line and column.
    ///
    /// LF, CR, and CRLF each count as one line break. An offset at the end of
    /// the text is valid. An offset past the end or inside a character returns
    /// `None`.
    #[must_use]
    pub fn from_offset(source: &str, offset: usize) -> Option<Self> {
        source.get(..offset).map(Self::after)
    }

    pub(crate) fn after(prefix: &str) -> Self {
        Self::START.advance(prefix, false)
    }

    pub(crate) fn advance(mut self, text: &str, mut cr: bool) -> Self {
        for c in text.chars() {
            match c {
                '\n' if cr => {}
                '\r' | '\n' => {
                    self.line += 1;
                    self.column = 1;
                }
                _ => self.column += 1,
            }

            cr = c == '\r';
        }

        self
    }
}
