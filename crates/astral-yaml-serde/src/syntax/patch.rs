//! Assemble ordered source replacements, borrowing the source when there are no edits.

use astral_yaml::{
    Span,
    emit::{FlowWrite, LimitedWriter},
};
use std::borrow::Cow;

pub(super) struct Patches<'a> {
    source: &'a str,
    output: LimitedWriter<fn() -> &'static str>,
    end: usize,
}

impl<'a> Patches<'a> {
    pub(super) fn new(source: &'a str, limit: usize) -> Self {
        Self {
            source,
            output: LimitedWriter::new(limit, || "emitted YAML exceeds input byte limit"),
            end: 0,
        }
    }

    /// Column at a source offset after the last edit. The current line can
    /// straddle the assembled output and the source we have yet to copy.
    pub(super) fn column(&self, at: usize) -> usize {
        self.source[self.end..at]
            .chars()
            .rev()
            .chain(self.output.as_ref().chars().rev())
            .take_while(|&ch| ch != '\n')
            .count()
    }

    /// Copy the untouched prefix and replace the next range. Ranges must be
    /// disjoint, in source order, and on UTF-8 boundaries.
    pub(super) fn replace(&mut self, span: Span, text: &str) -> Result<(), &'static str> {
        let prefix = self
            .source
            .get(self.end..span.start())
            .ok_or("overlapping or invalid source patches")?;
        if !self.source.is_char_boundary(span.end()) {
            return Err("overlapping or invalid source patches");
        }
        self.output.push_str(prefix)?;
        self.output.push_str(text)?;
        self.end = span.end();
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Cow<'a, str>, &'static str> {
        let suffix = &self.source[self.end..];
        if self.end == 0 && self.output.as_ref().is_empty() {
            self.output.check(suffix.len())?;
            return Ok(Cow::Borrowed(self.source));
        }
        self.output.push_str(suffix)?;
        self.output.finish().map(Cow::Owned)
    }
}

pub(super) fn apply_patches(
    source: &str,
    mut patches: Vec<(Span, String)>,
    limit: usize,
) -> Result<String, &'static str> {
    // Insertions precede replacements at the same offset and retain their order.
    patches.sort_by_key(|(span, _)| (span.start(), span.end()));
    let mut output = Patches::new(source, limit);
    for (span, replacement) in patches {
        output.replace(span, &replacement)?;
    }
    output.finish().map(Cow::into_owned)
}
