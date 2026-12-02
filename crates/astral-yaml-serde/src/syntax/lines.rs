//! Locate source positions without rescanning a flow line for every node on it.

use std::collections::BTreeMap;

/// A physical line in the editable document's LF-normalized source.
#[derive(Clone, Copy)]
pub(super) struct Line {
    start: usize,
    end: usize,
    column_zero: usize,
    indent_end: usize,
    content: usize,
}

impl Line {
    pub(super) fn at(source: &str, at: usize) -> Self {
        let bytes = source.as_bytes();
        let start = memchr::memrchr(b'\n', &bytes[..at]).map_or(0, |newline| newline + 1);
        let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |newline| at + newline);
        let text = &source[start..end];
        let prefix = astral_yaml::comments::line_prefix(text);
        let column_zero = start + prefix.start();
        let content = start + prefix.end();
        // Tabs separate an own-line comment from the margin, but only
        // spaces before the first tab count toward block indentation.
        let indent_end = source[column_zero..content]
            .find('\t')
            .map_or(content, |tab| column_zero + tab);
        Self {
            start,
            end,
            column_zero,
            indent_end,
            content,
        }
    }

    pub(super) fn column(self, at: usize) -> usize {
        at.saturating_sub(self.column_zero)
    }

    pub(super) fn indent(self, at: usize) -> usize {
        self.column(at.min(self.indent_end))
    }

    pub(super) fn own_line(self, at: usize) -> bool {
        at <= self.content
    }
}

/// Index only lines visited by the planner. A multiline scalar or a run of blank
/// lines can occupy most of the input while contributing just one node.
pub(super) struct LineIndex<'source> {
    source: &'source str,
    by_end: BTreeMap<usize, Line>,
}

impl<'source> LineIndex<'source> {
    pub(super) fn new(source: &'source str) -> Self {
        Self {
            source,
            by_end: BTreeMap::new(),
        }
    }

    pub(super) fn at(&mut self, at: usize) -> Line {
        if let Some((_, &line)) = self.by_end.range(at..).next()
            && line.start <= at
        {
            return line;
        }
        let line = Line::at(self.source, at);
        self.by_end.insert(line.end, line);
        line
    }
}

#[cfg(test)]
mod tests {
    use super::Line;

    // https://yaml.org/spec/1.2.2/#61-indentation-spaces
    #[test_case::test_case("\t# note", 0, true; "tab before a comment")]
    #[test_case::test_case("\u{feff} \t # note", 1, true; "tab after indentation")]
    #[test_case::test_case("  a:\t# note", 2, false; "inline comment")]
    fn comment_lines(source: &str, indent: usize, own_line: bool) {
        let at = source.find('#').unwrap();
        let line = Line::at(source, at);
        assert_eq!(line.indent(at), indent);
        assert_eq!(line.own_line(at), own_line);
    }
}
