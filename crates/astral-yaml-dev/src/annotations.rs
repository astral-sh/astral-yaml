use annotate_snippets::{Annotation, AnnotationKind, Group, Level, Renderer, Snippet};
use astral_yaml::{SourceMap, Span};
use std::borrow::Cow;

/// Renders labeled source spans without terminal colors or machine-specific paths.
/// Labels can describe decoded values, field names, or comment ownership.
/// Render overlapping spans separately so each endpoint remains visible. Retain
/// byte-level assertions for line endings and other invisible source differences.
pub fn span_snapshot<'a, L>(source: &'a str, spans: impl IntoIterator<Item = (L, Span)>) -> String
where
    L: Into<Cow<'a, str>>,
{
    let snippet = Snippet::source(source)
        .fold(false)
        .annotations(spans.into_iter().map(|(label, span)| {
            let label: Cow<'a, str> = label.into();
            AnnotationKind::Primary
                .span(span.start()..span.end())
                .label(label)
        }));
    render(snippet)
}

/// Renders a located diagnostic with its YAML path and the lines leading up to the error.
///
/// # Panics
///
/// Panics if the error has no span or the span cannot slice `source`.
pub fn diagnostic_snapshot(source: &str, error: impl Into<astral_yaml_serde::Error>) -> String {
    let error = error.into();
    let span = error
        .location
        .expect("diagnostic must have a source span")
        .span;
    let map = SourceMap::new(source);
    let excerpt = map
        .excerpt(span, 2, 0)
        .expect("diagnostic span must slice the source");
    let label = match error.path {
        Some(path) => format!("{path}: {}", error.message),
        None => error.message,
    };
    // Parser snapshots use original byte spans. Keep CRLF pairs intact.
    let mut text = Cow::Borrowed(excerpt.text);
    for (offset, _) in excerpt.text.match_indices('\r') {
        if !excerpt.text[offset..].starts_with("\r\n") {
            text.to_mut().replace_range(offset..=offset, "\n");
        }
    }
    let snippet = Snippet::source(text)
        .line_start(excerpt.first_line)
        .annotation(AnnotationKind::Visible.span(0..excerpt.highlight.start))
        .annotation(AnnotationKind::Primary.span(excerpt.highlight).label(label));
    render(snippet)
}

fn render(snippet: Snippet<'_, Annotation<'_>>) -> String {
    Renderer::plain()
        .term_width(120)
        .render(&[Group::with_level(Level::NOTE).element(snippet)])
}
