use std::borrow::Cow;

use astral_yaml::{NodeKind, Span, Stream};

#[derive(Clone, Copy)]
pub(super) enum Rule {
    LineEndings,
    Syntax,
    Compatibility,
    UnusedAnchor,
    LineLength,
}

impl Rule {
    /// Stable diagnostic code and slug, independent of execution order.
    pub(super) fn identity(self) -> (&'static str, &'static str) {
        match self {
            Self::LineEndings => ("YC001", "lineendings"),
            Self::Syntax => ("YC002", "syntax"),
            Self::Compatibility => ("YC003", "compatibility"),
            Self::UnusedAnchor => ("YC004", "unused-anchor"),
            Self::LineLength => ("YC005", "line-length"),
        }
    }

    pub(super) fn finding(self, span: Span, message: impl Into<String>) -> Finding {
        Finding {
            rule: self,
            span,
            message: message.into(),
        }
    }
}

pub(super) struct Finding {
    pub(super) rule: Rule,
    pub(super) span: Span,
    pub(super) message: String,
}

// Normalize before parsing so all subsequent rules share one set of offsets.
pub(super) fn line_endings<'a>(text: &'a str, findings: &mut Vec<Finding>) -> Cow<'a, str> {
    let Some(first) = text.find('\r') else {
        return Cow::Borrowed(text);
    };
    let point = Span::new(first, first).unwrap();
    findings.push(Rule::LineEndings.finding(point, "expected LF line endings"));
    astral_yaml::normalize_line_endings(text)
}

pub(super) fn line_length(text: &str, limit: usize, findings: &mut Vec<Finding>) {
    let mut offset = 0;
    for line in text.lines() {
        if let Some((column, _)) = line.char_indices().nth(limit) {
            let span = Span::new(offset + column, offset + line.len()).unwrap();
            findings.push(Rule::LineLength.finding(span, format!("line exceeds {limit} columns")));
        }
        offset += line.len() + 1;
    }
}

pub(super) fn lint(stream: &Stream<'_>, limit: usize, findings: &mut Vec<Finding>) {
    line_length(stream.source(), limit, findings);
    for warning in stream.warnings() {
        findings.push(Rule::Compatibility.finding(warning.span, warning.kind.to_string()));
    }
    unused_anchors(stream, findings);
}

fn unused_anchors(stream: &Stream<'_>, findings: &mut Vec<Finding>) {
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
            findings.push(
                Rule::UnusedAnchor.finding(anchor.span, format!("unused anchor &{}", anchor.value)),
            );
        }
    }
}
