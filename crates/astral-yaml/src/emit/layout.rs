use super::flow::FlowWrite;
use super::{EmitOptions, ListIndentation};
use crate::{Collection, CollectionStyle};

/// The location of a node relative to the preceding YAML syntax.
#[derive(Clone, Copy, Debug)]
pub enum Position {
    /// At the root or immediately after a sequence indicator.
    Inline(usize),
    /// After a mapping key, at the mapping's indentation.
    AfterKey(usize),
}

impl Position {
    /// Indentation of a nonempty block collection at this position.
    #[must_use]
    fn indent(self) -> usize {
        match self {
            Self::Inline(indent) => indent,
            Self::AfterKey(indent) => indent + 2,
        }
    }

    /// Write the mapping separator before a value, if needed.
    ///
    /// # Errors
    /// Propagates writer errors.
    #[inline]
    pub fn start<E>(
        self,
        output: &mut impl FlowWrite<E>,
        block_indent: Option<usize>,
    ) -> Result<(), E> {
        match (self, block_indent) {
            (Self::Inline(_), _) => Ok(()),
            (Self::AfterKey(_), None) => output.push_str(": "),
            (Self::AfterKey(_), Some(indent)) => {
                output.push_str(":")?;
                output.newline(indent)
            }
        }
    }
}

/// Layout of one collection.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    kind: Collection,
    block: bool,
    column: usize,
}

impl Layout {
    /// Select block indentation or inline delimiters. Empty collections are inline.
    #[must_use]
    #[inline]
    pub fn new(kind: Collection, position: Position, options: EmitOptions, empty: bool) -> Self {
        if empty || options.collection_style == CollectionStyle::Flow {
            return Self {
                kind,
                block: false,
                column: 0,
            };
        }
        let column = match (kind, position, options.list_indentation) {
            (Collection::Sequence, Position::AfterKey(indent), ListIndentation::MatchParent) => {
                indent
            }
            _ => position.indent(),
        };
        Self {
            kind,
            block: true,
            column,
        }
    }

    /// Column of the first entry, if in block style.
    #[must_use]
    #[inline]
    pub fn indent(self) -> Option<usize> {
        self.block.then_some(self.column)
    }

    /// Write the opening delimiter when needed.
    ///
    /// # Errors
    /// Propagates writer errors.
    pub fn open<E>(self, output: &mut impl FlowWrite<E>) -> Result<(), E> {
        if !self.block {
            return output.push_str(match self.kind {
                Collection::Sequence => "[",
                Collection::Mapping => "{",
            });
        }
        Ok(())
    }

    /// Start an entry and return the position of its value.
    ///
    /// # Errors
    /// Propagates writer errors.
    #[inline]
    pub fn entry<E>(self, output: &mut impl FlowWrite<E>, first: bool) -> Result<Position, E> {
        if !first {
            match self.indent() {
                Some(indent) => output.newline(indent)?,
                None => output.push_str(", ")?,
            }
        }
        let indent = self.column;
        match self.kind {
            Collection::Sequence => {
                if self.block {
                    output.push_str("- ")?;
                }
                Ok(Position::Inline(indent + 2))
            }
            Collection::Mapping => Ok(Position::AfterKey(indent)),
        }
    }

    /// Mark an explicit key if needed and return the range of its spelling.
    ///
    /// # Errors
    /// Propagates writer errors.
    #[inline]
    pub fn mark_key<E>(
        self,
        output: &mut impl FlowWrite<E>,
        start: usize,
    ) -> Result<std::ops::Range<usize>, E> {
        let end = output.as_ref().len();
        if end - start <= crate::parser::IMPLICIT_KEY_LIMIT {
            return Ok(start..end);
        }
        self.mark_long_key(output, start, end)
    }

    #[cold]
    fn mark_long_key<E>(
        self,
        output: &mut impl FlowWrite<E>,
        start: usize,
        end: usize,
    ) -> Result<std::ops::Range<usize>, E> {
        if !output.mark_explicit_key(start)? {
            return Ok(start..end);
        }
        if let Some(indent) = self.indent() {
            output.newline(indent)?;
        }
        Ok(start + 2..end + 2)
    }

    /// Write the closing delimiter when needed.
    ///
    /// # Errors
    /// Propagates writer errors.
    pub fn close<E>(self, output: &mut impl FlowWrite<E>) -> Result<(), E> {
        if !self.block {
            return output.push_str(match self.kind {
                Collection::Sequence => "]",
                Collection::Mapping => "}",
            });
        }
        Ok(())
    }
}

/// Separate a node from its anchor or tag.
///
/// # Errors
/// Propagates writer errors.
pub fn separate<E>(output: &mut impl FlowWrite<E>, block_indent: Option<usize>) -> Result<(), E> {
    match block_indent {
        Some(indent) => output.newline(indent),
        None => output.push_str(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    /// [Explicit keys](https://yaml.org/spec/1.2.2/#822-block-mappings)
    #[test_case(true, 1024)]
    #[test_case(true, 1025)]
    #[test_case(false, 1025)]
    fn key_range_excludes_indicators_and_indentation(block: bool, length: usize) {
        let layout = Layout {
            kind: Collection::Mapping,
            column: 14,
            block,
        };
        let key = "é".repeat(length);
        let mut output = key.clone();
        let range = layout.mark_key::<std::fmt::Error>(&mut output, 0).unwrap();
        Position::AfterKey(14)
            .start::<std::fmt::Error>(&mut output, block.then_some(16))
            .unwrap();
        assert_eq!(&output[range], key);
        assert_eq!(output.starts_with("? "), length > 1024);
    }
}
