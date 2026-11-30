use std::fmt;

/// A one-based position in YAML source text.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Position {
    /// The line number.
    pub line: usize,
    /// The column, counted in Unicode scalar values.
    pub column: usize,
}

impl Position {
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
        let mut line = 1;
        let mut column = 1;
        let mut cr = false;

        for c in prefix.chars() {
            match c {
                '\n' if cr => {}
                '\r' | '\n' => {
                    line += 1;
                    column = 1;
                }
                _ => column += 1,
            }

            cr = c == '\r';
        }

        Self { line, column }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}
