use std::borrow::Cow;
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

// YAML accepts bare carriage returns. Convert these to LF for the renderer
// while retaining CRLF pairs and the parser's byte offsets.
fn snippet_text(text: &str) -> Cow<'_, str> {
    let mut source = Cow::Borrowed(text);
    for (offset, _) in text.match_indices('\r') {
        if !text[offset + 1..].starts_with('\n') {
            source.to_mut().replace_range(offset..=offset, "\n");
        }
    }
    source
}

fn snippet<'a>(
    path: &'a Path,
    text: &'a str,
    map: &SourceMap<'_>,
    span: Span,
) -> Snippet<'a, annotate_snippets::Annotation<'a>> {
    let eof = span.is_empty() && span.start() == text.len();
    let (text, range) = if eof {
        // Blank lines after the last token have no useful insertion point.
        let tail = text.trim_end_matches([' ', '\t', '\r', '\n']);
        (tail, tail.len()..tail.len())
    } else {
        (text, span.start()..span.end())
    };

    // Keep two lines on either side of the finding. Visible annotations
    // retain this context while allowing long multiline spans to fold.
    let start = text[..range.start]
        .rmatch_indices('\n')
        .nth(2)
        .map_or(0, |(i, _)| i + 1);
    let end = text[range.end..]
        .match_indices('\n')
        .nth(2)
        .map_or(text.len(), |(i, _)| range.end + i + 1);
    let source = &text[start..end];
    let range = range.start - start..range.end - start;
    let mut annotation = AnnotationKind::Primary.span(range.clone());
    if eof {
        annotation = annotation.label("end of input");
    }
    Snippet::source(source)
        .line_start(map.position(start).unwrap().line)
        .path(path.to_string_lossy())
        .annotation(AnnotationKind::Visible.span(0..range.start))
        .annotation(annotation)
        .annotation(AnnotationKind::Visible.span(range.end..source.len()))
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
    let source = match args.output_format {
        OutputFormat::Terse => Cow::Borrowed(text),
        OutputFormat::Pretty => snippet_text(text),
    };
    for finding in findings {
        let span = finding.span;
        match args.output_format {
            OutputFormat::Terse => {
                let pos = map.position(span.start()).unwrap();
                println!(
                    "{}:{}:{}: {}",
                    path.display(),
                    pos.line,
                    pos.column,
                    finding.message
                );
            }
            OutputFormat::Pretty => {
                let snippet = snippet(path, &source, &map, span);
                let group = finding
                    .level
                    .primary_title(finding.message)
                    .element(snippet);
                println!("{}", renderer.render(&[group]));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(text: &str, span: Span) -> String {
        let source = snippet_text(text);
        let snippet = snippet(Path::new("input"), &source, &SourceMap::new(text), span);
        Renderer::plain().render(&[Level::ERROR.primary_title("finding").element(snippet)])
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
    fn multiline_span() {
        let text = "before\n  [é,\n   b]\nafter\n";
        let span = Span::new(text.find('[').unwrap(), text.find(']').unwrap() + 1).unwrap();
        insta::assert_snapshot!(render(text, span), @"
        error: finding
         --> input:2:3
          |
        1 |   before
        2 | /   [é,
        3 | |    b]
          | |_____^
        4 |   after
          |
        ");
    }
}
