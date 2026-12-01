use std::borrow::Cow;

use annotate_snippets::Level;
use astral_yaml::{NodeKind, Span, Stream};

pub(super) struct Finding {
    pub(super) id: &'static str,
    pub(super) slug: &'static str,
    pub(super) level: Level<'static>,
    pub(super) span: Span,
    pub(super) message: String,
}

/// Rules record findings and can return input for the next stage.
pub(super) trait Rule<Input> {
    const ID: &'static str;
    const SLUG: &'static str;
    const LEVEL: Level<'static> = Level::ERROR;

    type Output;

    fn check(self, input: Input, findings: &mut Vec<Finding>) -> Self::Output;

    fn finding(span: Span, message: impl Into<String>) -> Finding {
        Finding {
            id: Self::ID,
            slug: Self::SLUG,
            level: Self::LEVEL,
            span,
            message: message.into(),
        }
    }
}

pub(super) struct LineEndings;

impl<'a> Rule<&'a str> for LineEndings {
    const ID: &'static str = "YC001";
    const SLUG: &'static str = "lineendings";
    type Output = Cow<'a, str>;

    fn check(self, text: &'a str, findings: &mut Vec<Finding>) -> Self::Output {
        let Some(first) = text.find('\r') else {
            return Cow::Borrowed(text);
        };
        let point = Span::new(first, first).unwrap();
        findings.push(Self::finding(point, "expected LF line endings"));
        astral_yaml::normalize_line_endings(text)
    }
}

pub(super) struct Syntax;

impl<'a> Rule<&'a str> for Syntax {
    const ID: &'static str = "YC002";
    const SLUG: &'static str = "syntax";
    type Output = Option<Stream<'a>>;

    fn check(self, text: &'a str, findings: &mut Vec<Finding>) -> Self::Output {
        match astral_yaml::parse(text) {
            Ok(stream) => Some(stream),
            Err(error) => {
                findings.push(Self::finding(error.location.span, error.message));
                None
            }
        }
    }
}

struct Compatibility;

impl Rule<&Stream<'_>> for Compatibility {
    const ID: &'static str = "YC003";
    const SLUG: &'static str = "compatibility";
    const LEVEL: Level<'static> = Level::WARNING;
    type Output = ();

    fn check(self, stream: &Stream<'_>, findings: &mut Vec<Finding>) {
        for warning in stream.warnings() {
            findings.push(Self::finding(warning.span, warning.kind.to_string()));
        }
    }
}

struct UnusedAnchor;

impl Rule<&Stream<'_>> for UnusedAnchor {
    const ID: &'static str = "YC004";
    const SLUG: &'static str = "unused-anchor";
    type Output = ();

    fn check(self, stream: &Stream<'_>, findings: &mut Vec<Finding>) {
        let mut used = vec![false; stream.nodes().len()];
        for node in stream.nodes() {
            if let NodeKind::Alias { target, .. } = node.kind {
                used[target.index()] = true;
            }
        }
        for (node, used) in stream.nodes().iter().zip(used) {
            if let Some(anchor) = &node.anchor
                && !used
            {
                findings.push(Self::finding(
                    anchor.span,
                    format!("unused anchor &{}", anchor.value),
                ));
            }
        }
    }
}

pub(super) struct LineLength(pub(super) usize);

impl Rule<&str> for LineLength {
    const ID: &'static str = "YC005";
    const SLUG: &'static str = "line-length";
    type Output = ();

    fn check(self, text: &str, findings: &mut Vec<Finding>) {
        let limit = self.0;
        let mut offset = 0;
        for line in text.lines() {
            if let Some((column, _)) = line.char_indices().nth(limit) {
                let span = Span::new(offset + column, offset + line.len()).unwrap();
                findings.push(Self::finding(span, format!("line exceeds {limit} columns")));
            }
            offset += line.len() + 1;
        }
    }
}

pub(super) fn lint(stream: &Stream<'_>, limit: usize, findings: &mut Vec<Finding>) {
    LineLength(limit).check(stream.source(), findings);
    Compatibility.check(stream, findings);
    UnusedAnchor.check(stream, findings);
}
