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

fn line_start(text: &str) -> usize {
    text.rfind(['\r', '\n']).map_or(0, |i| i + 1)
}

fn snippet<'a>(
    path: &'a Path,
    text: &'a str,
    map: &SourceMap<'_>,
    span: Span,
) -> Snippet<'a, annotate_snippets::Annotation<'a>> {
    let (start, end, annotation) = if span.is_empty() && span.start() == text.len() {
        // Point just past the last visible character, even after trailing blank lines.
        let tail = text.trim_end_matches([' ', '\t', '\r', '\n']);
        let mut start = line_start(tail);
        for _ in 0..2 {
            let prefix = &tail[..start];
            let previous = prefix
                .strip_suffix("\r\n")
                .or_else(|| prefix.strip_suffix(['\r', '\n']));
            let Some(previous) = previous else { break };
            start = line_start(previous);
        }
        let offset = tail.len() - start;
        let annotation = AnnotationKind::Primary
            .span(offset..offset)
            .label("end of input");
        (start, tail.len(), annotation)
    } else {
        let start = line_start(&text[..span.start()]);
        let end = text[span.end()..]
            .find(['\r', '\n'])
            .map_or(text.len(), |i| span.end() + i);
        let annotation = AnnotationKind::Primary.span(span.start() - start..span.end() - start);
        (start, end, annotation)
    };
    Snippet::source(snippet_text(&text[start..end]))
        .line_start(map.position(start).unwrap().line)
        .path(path.to_string_lossy())
        .fold(!span.is_empty())
        .annotation(annotation)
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
                let snippet = snippet(path, text, &map, span);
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
