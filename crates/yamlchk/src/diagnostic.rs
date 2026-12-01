use std::io::{self, IsTerminal};
use std::path::Path;

use crate::rules::Finding;
use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet, Title};
use astral_yaml::{SourceMap, Span};
use clap::ValueEnum;

#[derive(Clone, Copy, ValueEnum)]
pub(super) enum OutputFormat {
    /// Print one path, line, column, and message per finding.
    Terse,
    /// Highlight the affected source in each diagnostic.
    Pretty,
}

fn pretty(
    path: &Path,
    map: &SourceMap<'_>,
    renderer: &Renderer,
    span: Span,
    title: Title<'_>,
) -> String {
    let excerpt = map
        .excerpt(span, 2, 2)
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
    renderer.render(&[title.element(snippet)])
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
    pub(super) fn syntax_error(self, path: &Path, text: &str, error: astral_yaml::Error) {
        let span = error.location.span;
        let map = SourceMap::new(text);
        match self {
            Self::Terse => {
                let pos = map.position(span.start()).unwrap();
                println!(
                    "{}:{}:{}: {}",
                    path.display(),
                    pos.line,
                    pos.column,
                    error.message
                );
            }
            Self::Pretty => {
                let title = Level::ERROR.primary_title(error.message);
                println!("{}", pretty(path, &map, &renderer(), span, title));
            }
        }
    }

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
    format: OutputFormat,
    mut findings: Vec<Finding>,
) -> bool {
    if findings.is_empty() {
        return false;
    }
    findings.sort_by(|a, b| (a.span.start(), &a.message).cmp(&(b.span.start(), &b.message)));
    let map = SourceMap::new(text);
    let renderer = renderer();
    for finding in findings {
        match format {
            OutputFormat::Terse => {
                let pos = map.position(finding.span.start()).unwrap();
                println!(
                    "{}:{}:{}: {} {} ({})",
                    path.display(),
                    pos.line,
                    pos.column,
                    finding.id,
                    finding.message,
                    finding.slug
                );
            }
            OutputFormat::Pretty => {
                let title = finding
                    .level
                    .primary_title(format!("{} ({})", finding.message, finding.slug))
                    .id(finding.id);
                println!("{}", pretty(path, &map, &renderer, finding.span, title));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str, span: Span) -> String {
        let map = SourceMap::new(text);
        pretty(
            Path::new("input"),
            &map,
            &Renderer::plain(),
            span,
            Level::ERROR.primary_title("finding"),
        )
    }

    #[test]
    fn point_on_blank_line() {
        let text = "first\nsecond\né\n\nnext\nlast\noutside\n";
        let offset = text.find("\nnext").unwrap();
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
