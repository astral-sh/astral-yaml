use std::io::{self, IsTerminal};
use std::path::Path;

use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};
use astral_yaml::{SourceMap, Span};
use clap::ValueEnum;

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum OutputFormat {
    /// Print one path, line, column, and message per finding.
    Terse,
    /// Highlight the affected source in each diagnostic.
    Pretty,
}

pub(super) struct Finding {
    span: Span,
    message: String,
    level: Level<'static>,
}

impl Finding {
    pub(super) fn error(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            level: Level::ERROR,
        }
    }

    pub(super) fn warning(warning: astral_yaml::Warning) -> Self {
        Self {
            span: warning.span,
            message: warning.kind.to_string(),
            level: Level::WARNING,
        }
    }

    fn pretty(self, path: &Path, map: &SourceMap<'_>, renderer: &Renderer) -> String {
        let excerpt = map
            .excerpt(self.span, 2, 2)
            .expect("finding belongs to this source");
        // Keep the context visible while folding the middle of long highlights.
        let before = AnnotationKind::Visible.span(0..excerpt.highlight.start);
        let after = AnnotationKind::Visible.span(excerpt.highlight.end..excerpt.text.len());
        let mut annotation = AnnotationKind::Primary.span(excerpt.highlight);
        if excerpt.eof {
            annotation = annotation.label("end of input");
        }
        let snippet = Snippet::source(excerpt.text)
            .line_start(excerpt.first_line)
            .path(path.to_string_lossy())
            .annotations([before, annotation, after]);
        renderer.render(&[self.level.primary_title(self.message).element(snippet)])
    }
}

fn renderer() -> Renderer {
    if io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
    {
        Renderer::styled()
    } else {
        Renderer::plain()
    }
}

impl OutputFormat {
    pub(super) fn decoding_error(self, path: &Path, error: astral_yaml::Error) {
        let message = format!("{}: {error}", path.display());
        match self {
            Self::Terse => println!("{message}"),
            Self::Pretty => {
                let group = Group::with_title(Level::ERROR.primary_title(message));
                println!("{}", renderer().render(&[group]));
            }
        }
    }
}

pub(super) fn report(
    path: &Path,
    text: &str,
    args: &super::Args,
    mut findings: Vec<Finding>,
) -> bool {
    let limit = args.line_length.get();
    let mut offset = 0;
    for line in text.split(['\r', '\n']) {
        if let Some((column, _)) = line.char_indices().nth(limit) {
            let span = Span::new(offset + column, offset + line.len()).unwrap();
            findings.push(Finding::error(
                span,
                format!("line exceeds {limit} columns"),
            ));
        }
        offset += line.len() + 1;
    }
    if findings.is_empty() {
        return false;
    }
    findings.sort_by(|a, b| (a.span.start(), &a.message).cmp(&(b.span.start(), &b.message)));
    let map = SourceMap::new(text);
    let renderer = renderer();
    for finding in findings {
        match args.output_format {
            OutputFormat::Terse => {
                let pos = map.position(finding.span.start()).unwrap();
                println!(
                    "{}:{}:{}: {}",
                    path.display(),
                    pos.line,
                    pos.column,
                    finding.message
                );
            }
            OutputFormat::Pretty => println!("{}", finding.pretty(path, &map, &renderer)),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str, span: Span) -> String {
        let map = SourceMap::new(text);
        Finding::error(span, "finding").pretty(Path::new("input"), &map, &Renderer::plain())
    }

    #[test]
    fn point_on_blank_line() {
        let text = "first\r\nsecond\r\né\r\n\r\nnext\rlast\noutside\n";
        let offset = text.find("\r\nnext").unwrap();
        insta::assert_snapshot!(render(text, Span::new(offset, offset).unwrap()), @"
        error: finding
         --> input:4:1
          |
        2 | second
        3 | é
        4 |
          | ^
        5 | next
        6 | last
          |
        ");
    }

    #[test]
    fn multiline_span_folds_between_context_lines() {
        let text = "before\n  [é,\n   b,\n   c,\n   d,\n   e,\n   f,\n   g,\n   h,\n   i]\nafter\n";
        let span = Span::new(text.find('[').unwrap(), text.find(']').unwrap() + 1).unwrap();
        insta::assert_snapshot!(render(text, span), @"
        error: finding
          --> input:2:3
           |
         1 |   before
         2 | /   [é,
         3 | |    b,
         4 | |    c,
         5 | |    d,
        ...  |
         9 | |    h,
        10 | |    i]
           | |_____^
        11 |   after
           |
        ");
    }
}
