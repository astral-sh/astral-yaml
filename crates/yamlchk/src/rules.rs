use annotate_snippets::Level;
use astral_yaml::{NodeKind, Span, Stream};
use std::borrow::Cow;

pub(super) struct Finding {
    pub(super) id: &'static str,
    pub(super) slug: &'static str,
    pub(super) level: Level<'static>,
    pub(super) span: Span,
    pub(super) message: Cow<'static, str>,
}

trait Rule<Input> {
    const ID: &'static str;
    const SLUG: &'static str;
    const LEVEL: Level<'static> = Level::ERROR;

    fn check(self, input: Input, findings: &mut Vec<Finding>);

    fn finding(span: Span, message: impl Into<Cow<'static, str>>) -> Finding {
        Finding {
            id: Self::ID,
            slug: Self::SLUG,
            level: Self::LEVEL,
            span,
            message: message.into(),
        }
    }
}

struct LineEndings;

impl Rule<usize> for LineEndings {
    const ID: &'static str = "YC001";
    const SLUG: &'static str = "lineendings";

    fn check(self, first: usize, findings: &mut Vec<Finding>) {
        let point = Span::new(first, first).unwrap();
        findings.push(Self::finding(point, "expected LF line endings"));
    }
}

struct FlowIndentation;

impl Rule<&Stream<'_>> for FlowIndentation {
    const ID: &'static str = "YC002";
    const SLUG: &'static str = "flow-indentation";

    fn check(self, stream: &Stream<'_>, findings: &mut Vec<Finding>) {
        for &offset in stream.under_indented_flow_offsets() {
            let point = Span::new(offset, offset).unwrap();
            findings.push(Self::finding(point, "flow continuation must be indented"));
        }
    }
}

struct Compatibility;

impl Rule<&Stream<'_>> for Compatibility {
    const ID: &'static str = "YC003";
    const SLUG: &'static str = "compatibility";
    const LEVEL: Level<'static> = Level::WARNING;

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

struct LineLength(usize);

impl Rule<&str> for LineLength {
    const ID: &'static str = "YC005";
    const SLUG: &'static str = "line-length";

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

struct MappingKeys;

impl Rule<&Stream<'_>> for MappingKeys {
    const ID: &'static str = "YC006";
    const SLUG: &'static str = "mapping-keys";

    fn check(self, stream: &Stream<'_>, findings: &mut Vec<Finding>) {
        let scan = astral_yaml_serde::mapping_key_errors(stream);
        for error in scan.findings {
            findings.push(Self::finding(error.span, error.message));
        }
        if let Some(error) = scan.incomplete {
            findings.push(Self::finding(
                error.span,
                format!("{} before all keys were checked", error.message),
            ));
        }
    }
}

struct Format;

impl Rule<Span> for Format {
    const ID: &'static str = "YC007";
    const SLUG: &'static str = "format";

    fn check(self, first: Span, findings: &mut Vec<Finding>) {
        findings.push(Self::finding(first, "file needs formatting"));
    }
}

pub(super) fn lint(
    stream: &Stream<'_>,
    limit: usize,
    first_cr: Option<usize>,
    first_edit: Option<Span>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(first) = first_cr {
        LineEndings.check(first, &mut findings);
    }
    FlowIndentation.check(stream, &mut findings);
    Compatibility.check(stream, &mut findings);
    UnusedAnchor.check(stream, &mut findings);
    LineLength(limit).check(stream.source(), &mut findings);
    MappingKeys.check(stream, &mut findings);
    if let Some(first) = first_edit {
        Format.check(first, &mut findings);
    }
    findings
}
