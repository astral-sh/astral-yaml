use astral_yaml::{Location, SourceMap, SourceRange, Span};
use std::fmt;

/// The layer that reported an error. Neither kind alone determines YAML validity.
///
/// ```
/// use astral_yaml_serde::{ErrorKind, from_str};
///
/// let malformed = from_str::<Vec<u16>>("[80").unwrap_err();
/// assert_eq!(malformed.kind, ErrorKind::Syntax);
///
/// let wrong_type = from_str::<Vec<u16>>("[http]").unwrap_err();
/// assert_eq!(wrong_type.kind, ErrorKind::Serde);
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    /// A parsing or decoding error, including invalid core tags, duplicate
    /// mapping keys, and parser limit failures.
    Syntax,
    /// A Serde layer error, including type mismatches, deserialization limits,
    /// and serialization or editing failures.
    Serde,
}

/// A YAML error, optionally associated with a path and source location.
#[derive(Clone, Eq, PartialEq)]
pub struct Error {
    /// The layer that reported the error.
    pub kind: ErrorKind,
    /// The diagnostic text without its path or source location.
    ///
    /// Type mismatches reported by the YAML deserializer omit scalar contents.
    /// Messages from Serde and custom visitors can include the rejected value.
    pub message: String,
    /// The position being edited or deserialized, such as `$["ports"][1]`.
    /// A path through an alias describes its use, while the span can refer to its target.
    pub path: Option<String>,
    /// The byte range and, when available, its line and column.
    pub location: Option<Location>,
    source: Option<String>,
}

impl Error {
    pub(crate) fn located(mut self, span: impl Into<Option<Span>>) -> Self {
        self.location = self.location.or_else(|| span.into().map(Location::from));
        self
    }

    pub(crate) fn with_source(mut self, source: &str) -> Self {
        self.location = self.location.map(|location| location.with_source(source));
        self
    }

    pub(crate) fn at(message: impl Into<String>, span: impl Into<Option<Span>>) -> Self {
        Self::new(message).located(span)
    }

    /// Create an [`ErrorKind::Serde`] diagnostic without source information.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::Serde,
            message: message.into(),
            path: None,
            location: None,
            source: None,
        }
    }

    /// Resolve the diagnostic against its retained source, when available.
    ///
    /// Editable documents retain the normalized input or rendered candidate
    /// when parsing or deserialization fails, unless the input is oversized.
    #[must_use]
    pub fn source_range(&self) -> Option<SourceRange<'_>> {
        SourceMap::new(self.source.as_deref()?).range(self.location?.span)
    }

    #[cfg(feature = "editable")]
    pub(crate) fn retain_source(mut self, source: String) -> Self {
        self.source = Some(source);
        self
    }

    // Deserialization discovers the path from leaf to root as it returns the error.
    pub(crate) fn in_path(self, segment: fmt::Arguments<'_>) -> Self {
        self.with_path_prefix(format_args!("${segment}"))
    }

    pub(crate) fn with_path_prefix(mut self, prefix: impl fmt::Display) -> Self {
        let suffix = self
            .path
            .as_deref()
            .and_then(|path| path.strip_prefix('$'))
            .unwrap_or("");
        self.path = Some(format!("{prefix}{suffix}"));
        self
    }
}

impl From<fmt::Error> for Error {
    fn from(_: fmt::Error) -> Self {
        Self::new("display formatting failed")
    }
}

impl From<astral_yaml::Error> for Error {
    fn from(error: astral_yaml::Error) -> Self {
        Self {
            kind: ErrorKind::Syntax,
            location: Some(error.location),
            ..Self::new(error.message)
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Error")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .field("path", &self.path)
            .field("location", &self.location)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(f, "{path}: ")?;
        }
        f.write_str(&self.message)?;
        if let Some(location) = self.location {
            write!(f, " at {location}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Error {}

impl serde::de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }
}

impl serde::ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self::new(message.to_string())
    }
}
