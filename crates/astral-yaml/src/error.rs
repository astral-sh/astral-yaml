use crate::{Location, Span};
use std::fmt;

/// An error with a source location.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error {
    /// The diagnostic text without its source location.
    pub message: &'static str,
    /// The byte range and, when available, its line and column.
    pub location: Location,
}

impl Error {
    /// Create an error with a byte span and no line or column.
    #[must_use]
    pub fn new(message: &'static str, span: Span) -> Self {
        Self {
            message,
            location: span.into(),
        }
    }

    /// Resolve the start of the span using the UTF-8 source that supplied it.
    ///
    /// Keeps an existing position. Spans in encoded bytes, such as decoding
    /// error spans, require the decoder to supply the position.
    #[must_use]
    pub fn with_source(mut self, source: &str) -> Self {
        self.location = self.location.with_source(source);
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.message, self.location)
    }
}

impl std::error::Error for Error {}
