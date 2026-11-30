use crate::{Position, Span};
use std::fmt;

/// An error with a source span and an optional line and column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    /// The range in the input to the failing operation. Decoding uses the original bytes.
    pub span: Span,
    /// The diagnostic text without its source location.
    pub message: &'static str,
    /// The position at the start of `span`, when it can be resolved.
    pub position: Option<Position>,
}

impl Error {
    /// Create an error with a byte span and no line or column.
    #[must_use]
    pub const fn new(message: &'static str, span: Span) -> Self {
        Self {
            span,
            message,
            position: None,
        }
    }

    /// Resolve the start of `span` using the UTF-8 source that supplied the span.
    ///
    /// Keeps an existing position. Spans in encoded bytes, such as decoding
    /// error spans, require the decoder to supply the position.
    #[must_use]
    pub fn with_source(mut self, source: &str) -> Self {
        self.position = self
            .position
            .or_else(|| Position::from_offset(source, self.span.start()));
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = self.message;
        let (start, end) = (self.span.start(), self.span.end());
        write!(f, "{message} at bytes {start}..{end}")?;
        if let Some(position) = self.position {
            write!(f, " ({position})")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}
