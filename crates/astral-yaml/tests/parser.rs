use test_case::{test_case, test_matrix};

use std::borrow::Cow;

use astral_yaml::{
    Error, NodeKind, ParseOptions, Position, Scalar, ScalarStyle, Span, Stream, parse,
    parse_with_options,
};
use astral_yaml_dev::{diagnostic_snapshot, span_snapshot};

// https://yaml.org/spec/1.2.2/#51-character-set
#[test_case(0)]
#[test_case(7)]
#[test_case(8)]
#[test_case(15)]
#[test_case(16)]
#[test_case(31)]
#[test_case(32)]
#[test_case(63)]
#[test_case(64)]
#[test_case(65)]
#[test_case(127)]
fn ascii_character_checks_cover_chunk_boundaries(padding: usize) {
    for byte in 0..=127 {
        let character = char::from(byte);
        let source = format!("# {}{character}\n", "a".repeat(padding));
        let allowed = matches!(byte, b'\t' | b'\r' | b'\n' | b' '..=b'~');
        let result = parse(&source);
        assert_eq!(result.is_ok(), allowed, "{source:?}");

        if let Err(error) = result {
            let expected = character.to_string();
            assert_eq!(error.location.span.slice(&source), Some(expected.as_str()));
        }
    }
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test]
fn an_empty_explicit_flow_pair_can_precede_another_item() {
    let events = astral_yaml_dev::events(&parse("[? , x]").unwrap());
    insta::assert_snapshot!(events, @"
    +STR
    +DOC
    +SEQ []
    +MAP {}
    =VAL :
    =VAL :
    -MAP
    =VAL :x
    -SEQ
    -DOC
    -STR
    ");
}

// https://yaml.org/spec/1.2.2/#912-document-markers
#[test_case("{a:\n---\n}")]
#[test_case("[a:\n... # end\n]")]
#[test_case("{a: &anchor\n---\r\n}")]
#[test_case("[?\r...\r]")]
fn a_document_marker_cannot_supply_a_flow_node(source: &str) {
    assert_eq!(
        parse(source).unwrap_err().message,
        "document marker inside flow collection"
    );
}

// https://yaml.org/spec/1.2.2/#rule-c-forbidden
#[test_case("{a:\n ---\n}", "---")]
#[test_case("{a:\n...suffix\n}", "...suffix")]
fn flow_values_can_resemble_document_markers(source: &str, expected: &str) {
    let parsed = parse(source).unwrap();
    let NodeKind::Scalar(value) = &parsed.nodes()[2].kind else {
        panic!("expected scalar")
    };
    assert_eq!(value.value, expected);
}

// https://yaml.org/spec/1.2.2/#rule-ns-plain-multi-line
// https://yaml.org/spec/1.2.2/#54-line-break-characters
#[test_case("\n")]
#[test_case("\r")]
#[test_case("\r\n")]
fn line_tracking_survives_scalar_lookahead(newline: &str) {
    let template = "\u{feff}first: one\nsecond:\n  - two\n  - three\nfolded: four\n  five\nlast: six\n---\n[seven,\n eight]\n";

    let source = template.replace('\n', newline);
    let stream = parse(&source).unwrap();
    assert_eq!(stream.documents().len(), 2);
    let scalars: Vec<_> = stream
        .nodes()
        .iter()
        .filter_map(|node| match &node.kind {
            NodeKind::Scalar(scalar) => Some(scalar.value.as_ref()),
            _ => None,
        })
        .collect();
    assert_eq!(
        scalars,
        [
            "first",
            "one",
            "second",
            "two",
            "three",
            "folded",
            "four five",
            "last",
            "six",
            "seven",
            "eight",
        ]
    );
}

// https://yaml.org/spec/1.2.2/#54-line-break-characters
// https://yaml.org/spec/1.2.2/#73-flow-scalar-styles
// With the "key: " prefix, 4090 padding bytes place é across a 4 KiB boundary.
#[test_matrix(["\n", "\r", "\r\n"], [0, 15, 31, 64, 4090])]
fn scalar_scans_preserve_content_and_spans_across_line_endings(newline: &str, padding: usize) {
    let prefix = format!("{}é", "a".repeat(padding));

    for (body, expected) in [
        (
            format!("{prefix}:url#fragment \t"),
            format!("{prefix}:url#fragment"),
        ),
        (
            format!("{prefix}\n  continued\t"),
            format!("{prefix} continued"),
        ),
        (format!("'{prefix}''tail'"), format!("{prefix}'tail")),
        (format!("\"{prefix}\\\"tail\""), format!("{prefix}\"tail")),
        (
            format!("\"{prefix}\n  continued\""),
            format!("{prefix} continued"),
        ),
    ] {
        let body = body.replace('\n', newline);
        let source = format!("key: {body} # {prefix}comment{newline}last: done{newline}");
        let stream = parse(&source).unwrap();
        let root = stream.node(stream.documents()[0].root).unwrap();
        let NodeKind::Mapping { entries, .. } = &root.kind else {
            panic!("expected mapping");
        };
        let value = stream.node(entries[0].value).unwrap();
        let NodeKind::Scalar(scalar) = &value.kind else {
            panic!("expected scalar");
        };

        assert_eq!(scalar.value, expected, "{source:?}");
        assert_eq!(
            value.scalar_span().unwrap().slice(&source),
            Some(body.trim_end_matches([' ', '\t']))
        );
        assert_eq!(stream.comments().len(), 1);
        assert_eq!(stream.comments()[0].text, format!(" {prefix}comment"));
        assert_eq!(entries.len(), 2);
    }
}

// JSON can escape a supplementary character as a UTF-16 surrogate pair.
// https://yaml.org/spec/1.2.2/#57-escaped-characters
// https://datatracker.ietf.org/doc/html/rfc8259#section-7
#[test_case(0x10000_u32)]
#[test_case(0x1d11e_u32)]
#[test_case(0x1f30d_u32)]
#[test_case(0x0010_ffff_u32)]
fn json_surrogate_pairs(value: u32) {
    let character = char::from_u32(value).unwrap();
    let mut units = [0; 2];
    character.encode_utf16(&mut units);
    let source = format!(r#""before\u{:04X}\u{:04X}after""#, units[0], units[1]);
    let stream = parse(&source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected scalar");
    };

    assert_eq!(scalar.value, format!("before{character}after"));
    assert_eq!(
        stream.nodes()[0].scalar_span().unwrap().slice(&source),
        Some(source.as_str())
    );
}

// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test_case(r#""\uD800""#)]
#[test_case(r#""\uD800"#)]
#[test_case(r#""\uDC00""#)]
#[test_case(r#""\uDC00\uD800""#)]
#[test_case(r#""\uD800\uD800""#)]
#[test_case(r#""\uD800\u0041""#)]
#[test_case(r#""\uD800\uFFFF""#)]
#[test_case(r#""\uD800x""#)]
#[test_case(r#""\uD800\n""#)]
#[test_case(r#""\uD800\u""#)]
#[test_case(r#""\uD800\uZZZZ""#)]
#[test_case(r#""\uD800 \uDC00""#)]
#[test_case(r#""\uD800\U0000DC00""#)]
#[test_case(r#""\U0000D800\uDC00""#)]
fn malformed_surrogate_escapes(source: &str) {
    let error = parse(source).unwrap_err();
    assert!(error.location.span.slice(source).is_some(), "{source}");
}

// https://yaml.org/spec/1.2.2/#8111-block-indentation-indicator
// https://yaml.org/spec/1.2.2/#8112-block-chomping-indicator
#[test_case("|")]
#[test_case(">")]
fn block_scalar_eof_and_indentation_follow_the_test_suite(style: &str) {
    // Follow the suite's EOF-as-line-break interpretation (yaml/yaml-test-suite#118).
    for (body, clipped, kept) in [
        ("  text", "text\n", "text\n"),
        ("  text\n", "text\n", "text\n"),
        ("  text\r", "text\n", "text\n"),
        ("  text\r\n", "text\n", "text\n"),
        ("  text\n ", "text\n", "text\n\n"),
        ("  text\n   ", "text\n \n", "text\n \n"),
        ("", "", ""),
        ("  ", "", "\n"),
    ] {
        for (chomp, expected) in [
            ("", clipped),
            ("+", kept),
            ("-", clipped.trim_end_matches('\n')),
        ] {
            let source = format!("{style}{chomp}\n{body}");
            let stream = parse(&source).unwrap();
            let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
                panic!("expected scalar")
            };

            assert_eq!(scalar.value, expected, "{source:?}");
            assert_eq!(
                stream.nodes()[0].scalar_span().unwrap().slice(&source),
                Some(source.as_str())
            );
        }
    }

    // yaml/yaml-test-suite#37: an indented # is the first content line,
    // not a trailing comment. Prior empty lines must not be more indented.
    let source = format!("key: {style}\n\n   \n  # content\n");
    assert_eq!(
        parse(&source).unwrap_err().message,
        "leading empty line is over-indented"
    );
}

// https://yaml.org/spec/1.2.2/#911-document-prefix
#[test]
fn tabs_can_separate_a_completed_block_scalar_from_the_next_document() {
    let source = "|2-\n x\n\t# between documents\n---\nk: >2+\n  y\n \t\r\n...\n";
    let stream = parse(source).unwrap();
    insta::assert_snapshot!(astral_yaml_dev::events(&stream), @r"
    +STR
    +DOC
    =VAL |x
    -DOC
    +DOC ---
    +MAP
    =VAL :k
    =VAL >y\n
    -MAP
    -DOC ...
    -STR
    ");
    assert!(matches!(stream.comments(), [comment] if comment.text == " between documents"));
}

// https://yaml.org/spec/1.2.2/#61-indentation-spaces
// https://yaml.org/spec/1.2.2/#rule-l-trail-comments
#[test_case("\t# comment\nnext: y")]
#[test_case("\t\nnext: y")]
#[test_case("\t# comment\n  more")]
#[test_case("\t--- y")]
fn a_tab_outside_block_scalar_indentation_cannot_introduce_more_content(tail: &str) {
    let source = format!("k: |2-\n  x\n{tail}");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.message, "tab in block scalar indentation");
    assert_eq!(error.location.span.slice(&source), Some("\t"));
}

// https://yaml.org/spec/1.2.2/#911-document-prefix
#[test_case("|1-", "first\n", "first")]
#[test_case(">", "", "")]
fn a_root_block_scalar_stops_at_the_next_document_bom(header: &str, body: &str, expected: &str) {
    let source = format!("{header}\n{body}\u{feff}--- second");
    let stream = parse(&source).unwrap();
    let [first, second] = stream.documents() else {
        panic!("expected two documents")
    };
    let scalar = |id| match &stream.node(id).unwrap().kind {
        NodeKind::Scalar(s) => s.value.as_ref(),
        _ => panic!("expected scalar"),
    };
    assert_eq!(
        (scalar(first.root), scalar(second.root)),
        (expected, "second")
    );
    assert_eq!(
        stream.byte_order_marks()[0].slice(&source),
        Some("\u{feff}")
    );
}

// https://yaml.org/spec/1.2.2/#8112-block-chomping-indicator
#[test_case("|-")]
#[test_case(">-")]
fn stripping_a_long_run_of_blank_lines(header: &str) {
    let source = format!("{header}\n{}", "\n".repeat(128 * 1024));
    let parsed = parse(&source).unwrap();
    let NodeKind::Scalar(value) = &parsed.nodes()[0].kind else {
        panic!("expected scalar")
    };
    assert_eq!(value.value, "");
}

// https://yaml.org/spec/1.2.2/#913-bare-documents
// https://yaml.org/spec/1.2.2/#8111-block-indentation-indicator
#[test_case("|1\ntext\n", "text\n")]
#[test_case("|2\n  foo\n", " foo\n")]
#[test_case("|2-\n x\n\t", "x")]
#[test_case("--- &root >2\n  foo\n", " foo\n")]
fn explicit_root_block_indentation_starts_at_minus_one(source: &str, expected: &str) {
    let parsed = parse(source).unwrap();
    let NodeKind::Scalar(value) = &parsed.nodes()[0].kind else {
        panic!("expected scalar")
    };
    assert_eq!(value.value, expected);
}

// https://yaml.org/spec/1.2.2/#example-block-indentation-indicator
#[test_case("|\n  \ttext\n", "\ttext\n")]
#[test_case(">\n  \t\n  text\n", "\t\ntext\n")]
fn block_scalar_tabs_after_indentation_are_content(source: &str, expected: &str) {
    let stream = parse(source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected scalar")
    };

    assert_eq!(scalar.value, expected);
}

// https://yaml.org/spec/1.2.2/#51-character-set
// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test]
fn prefix_boms_and_multiple_restricted_quoted_characters() {
    let stream = parse("# prefix\n\u{feff}").unwrap();
    assert_eq!(stream.documents(), []);
    assert_eq!(stream.byte_order_marks().len(), 1);

    let stream =
        parse("\u{feff}['\u{80}': \"\u{feff}\", '\u{7f}']\n\u{feff}--- '\u{ffff}'").unwrap();
    assert_eq!(stream.byte_order_marks().len(), 2);

    let source = "[\"\u{7f}\", \u{80}, 'next']";
    let error = parse(source).unwrap_err();
    assert_eq!(error.location.span.slice(source), Some("\u{80}"));
}

// https://yaml.org/spec/1.2.2/#51-character-set
#[test_case("&a # \u{7f}\n  'ok'", false; "in a comment after the anchor")]
#[test_case("&a # ok\n  '\u{7f}'", true; "in the quoted token")]
#[test_case("!!str # \u{7f}\n  'ok'", false; "in a comment after the tag")]
fn restricted_characters_after_properties(source: &str, allowed: bool) {
    assert_eq!(parse(source).is_ok(), allowed);
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn under_indented_quoted_scalars_require_an_opt_in() {
    let source = "with:\n  json: '{\n    \"key\": \"npm-remote\"\n  }'\n";
    let error = parse(source).unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @r#"
      |
    2 |   json: '{
    3 |     "key": "npm-remote"
    4 |   }'
      |   ^ invalid continuation of quoted scalar
    "#);

    let stream = parse_with_relaxed_flow_indentation(source).unwrap();
    let (scalar, span) = quoted_scalar(&stream);
    let label = format!("{:?} {:?}", scalar.style, scalar.value);
    insta::assert_snapshot!(span_snapshot(source, [(label, span)]), @r#"
      |
    1 |   with:
    2 |     json: '{
      |  _________^
    3 | |     "key": "npm-remote"
    4 | |   }'
      | |____^ SingleQuoted "{ \"key\": \"npm-remote\" }"
    "#);
}

// https://yaml.org/spec/1.2.2/#73-flow-scalar-styles
#[test_case("outer:\n  key: \"first\n  second\"\n", "first second"; "same column")]
#[test_case("key: \"first\\\r\nsecond\"\n", "firstsecond"; "escaped break")]
#[test_case("key: 'first\n\t\n\t second'\n", "first\nsecond"; "tab prefix and blank line")]
fn opted_in_quoted_continuations_use_normal_folding(source: &str, expected: &str) {
    assert!(parse(source).is_err());
    let stream = parse_with_relaxed_flow_indentation(source).unwrap();
    assert_eq!(quoted_scalar(&stream).0.value, expected);
}

// https://yaml.org/spec/1.2.2/#74-flow-collection-styles
#[test_case("foo: [\nbar,\nbaz,\n]\n", "foo: [bar, baz]"; "sequence")]
#[test_case("foo: {\nbar: baz,\na: b,\n}\n", "foo: {bar: baz, a: b}"; "mapping")]
#[test_case(
    "outer:\n  key: ['first\nsecond'\n, {a:\nb\n}\n]\n",
    "outer:\n  key: ['first second', {a: b}]";
    "nested collections and quoted scalar at column zero"
)]
fn under_indented_flow_collections_require_an_opt_in(source: &str, inline: &str) {
    assert!(parse(source).is_err());
    let stream = parse_with_relaxed_flow_indentation(source).unwrap();
    assert_eq!(
        astral_yaml_dev::events(&stream),
        astral_yaml_dev::events(&parse(inline).unwrap())
    );
}

// https://yaml.org/spec/1.2.2/#66-comments
// https://yaml.org/spec/1.2.2/#912-document-markers
// https://yaml.org/spec/1.2.2/#731-double-quoted-style
#[test_case("key: 'first\n---\nsecond'\n", "invalid continuation of quoted scalar"; "start marker")]
#[test_case("key: 'first\n...\nsecond'\n", "invalid continuation of quoted scalar"; "end marker")]
#[test_case("key: 'first\n", "invalid continuation of quoted scalar"; "eof after break")]
#[test_case("key: 'first\nsecond", "unterminated quoted scalar"; "missing closing quote")]
#[test_case("key: \"first\n\\q\"\n", "unknown escape"; "invalid escape")]
#[test_case("key: \"first\n\\\nsecond\"\n", "expected content before another escaped line break"; "empty escaped continuation")]
#[test_case("key: [\n---\n]\n", "document marker inside flow collection"; "marker in a collection")]
#[test_case("key: [\na,# comment\nb]\n", "comments must be separated by whitespace"; "adjacent comment")]
fn opted_in_flow_continuations_still_check_other_syntax(source: &str, expected: &str) {
    let error = parse_with_relaxed_flow_indentation(source).unwrap_err();
    assert_eq!(error.message, expected);
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test_case("key:\n'first'\n"; "opening quote")]
#[test_case("key:\n[first]\n"; "opening bracket")]
#[test_case("key: first\nsecond\n"; "plain scalar")]
#[test_case("key: [first\nsecond]\n"; "plain scalar in a flow sequence")]
#[test_case("key: |\n  first\nsecond\n"; "block scalar")]
fn opt_in_only_relaxes_quoted_and_collection_continuation_indentation(source: &str) {
    assert!(parse_with_relaxed_flow_indentation(source).is_err());
}

fn parse_with_relaxed_flow_indentation(source: &str) -> Result<Stream<'_>, Error> {
    parse_with_options(
        source,
        ParseOptions {
            allow_under_indented_flow_nodes: true,
            ..ParseOptions::default()
        },
    )
}

fn quoted_scalar<'stream, 'source>(
    stream: &'stream Stream<'source>,
) -> (&'stream Scalar<'source>, Span) {
    stream
        .nodes()
        .iter()
        .find_map(|node| {
            let NodeKind::Scalar(scalar) = &node.kind else {
                return None;
            };
            match scalar.style {
                ScalarStyle::SingleQuoted | ScalarStyle::DoubleQuoted => {
                    Some((scalar, node.scalar_span().unwrap()))
                }
                _ => None,
            }
        })
        .expect("expected a quoted scalar")
}

// https://yaml.org/spec/1.2.2/#66-comments
// https://yaml.org/spec/1.2.2/#731-double-quoted-style
#[test]
fn spans_comments_and_locations() {
    let source = "# lead\r\nkey: &a \"v\\n\" # tail\r\ncopy: *a\n";
    let stream = parse(source).unwrap();
    assert_eq!(stream.span().slice(source), Some(source));
    assert_eq!(stream.source(), source);

    let root = stream.node(stream.documents()[0].root).unwrap();
    let NodeKind::Mapping { entries, .. } = &root.kind else {
        panic!("expected map")
    };

    assert_eq!(root.scalar_span(), None);
    assert_eq!(stream.node(entries[1].value).unwrap().scalar_span(), None);
    let value = stream.node(entries[0].value).unwrap();
    assert_eq!(value.span.slice(source), Some("&a \"v\\n\""));
    assert_eq!(value.anchor().unwrap().span().slice(source), Some("&a"));

    let NodeKind::Scalar(scalar) = &value.kind else {
        panic!("expected scalar")
    };

    assert_eq!(value.scalar_span().unwrap().slice(source), Some("\"v\\n\""));
    assert_eq!(scalar.value, "v\n");
    assert_eq!(scalar.style, ScalarStyle::DoubleQuoted);
    assert_eq!(
        stream
            .comments()
            .iter()
            .map(|c| c.span.slice(source).unwrap())
            .collect::<Vec<_>>(),
        ["# lead", "# tail"]
    );

    assert_eq!(stream.position(8), Some(Position { line: 2, column: 1 }));
    assert_eq!(stream.position(source.len() + 1), None);
}

#[test]
fn scalar_borrowing_and_unicode() {
    for source in ["café", "'café'", "\"café\""] {
        let stream = parse(source).unwrap();
        let NodeKind::Scalar(s) = &stream.nodes()[0].kind else {
            panic!("expected scalar")
        };

        assert!(matches!(s.value, Cow::Borrowed("café")));
        assert_eq!(stream.position(1), Some(Position { line: 1, column: 2 }));
    }

    let stream = parse("é\r\nx").unwrap();
    assert_eq!(stream.position(1), None);
    assert_eq!(stream.position(2), Some(Position { line: 1, column: 2 }));
    assert_eq!(stream.position(3), Some(Position { line: 2, column: 1 }));
    assert_eq!(stream.position(4), Some(Position { line: 2, column: 1 }));
    assert_eq!(stream.position(5), Some(Position { line: 2, column: 2 }));
}

// https://yaml.org/spec/1.2.2/#51-character-set
// https://yaml.org/spec/1.2.2/#54-line-break-characters
#[test_case("\n"; "LF")]
#[test_case("\r"; "CR")]
#[test_case("\r\n"; "CRLF")]
fn error_positions_count_unicode_scalars_and_line_breaks(newline: &str) {
    let source = format!("# header{newline}# é\0");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.location.span.slice(&source), Some("\0"));
    assert_eq!(
        error.location.position,
        Some(Position { line: 2, column: 4 })
    );
}

// https://yaml.org/spec/1.2.2/#733-plain-style
#[test]
fn plain_scalars_preserve_unicode_and_embedded_indicators() {
    let source = "café:λ 中#文 🌍{x,y}  \n";
    let stream = parse(source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected scalar")
    };

    assert_eq!(scalar.value, "café:λ 中#文 🌍{x,y}");
    assert_eq!(
        stream.nodes()[0].scalar_span().unwrap().slice(source),
        Some(scalar.value.as_ref())
    );
    assert!(matches!(scalar.value, Cow::Borrowed(_)));

    let source = "[café:λ, 中#文, 🌍, fin]";
    let stream = parse(source).unwrap();
    let NodeKind::Sequence { items, .. } = &stream.nodes()[0].kind else {
        panic!("expected sequence")
    };

    for (&id, expected) in items.iter().zip(["café:λ", "中#文", "🌍", "fin"]) {
        let node = stream.node(id).unwrap();
        let NodeKind::Scalar(scalar) = &node.kind else {
            panic!("expected scalar")
        };

        assert_eq!(scalar.value, expected);
        assert_eq!(node.scalar_span().unwrap().slice(source), Some(expected));
    }

    assert_eq!(items.len(), 4);
}

#[test]
fn span_construction() {
    assert!(Span::new(2, 1).is_none());

    let span = Span::new(1, 3).unwrap();
    assert_eq!((span.start(), span.end(), span.len()), (1, 3, 2));
    assert!(!span.is_empty());
    assert!(Span::default().is_empty());
    assert_eq!(span.slice("abc"), Some("bc"));
    assert_eq!(span.slice("é"), None);
}

#[test_case(2, 5, true; "equal")]
#[test_case(2, 2, true; "empty at start")]
#[test_case(5, 5, true; "empty at end")]
#[test_case(1, 3, false; "overlaps start")]
#[test_case(4, 6, false; "overlaps end")]
#[test_case(5, 6, false; "adjacent")]
fn span_contains_the_entire_range(start: usize, end: usize, expected: bool) {
    let outer = Span::new(2, 5).unwrap();
    let inner = Span::new(start, end).unwrap();
    assert_eq!(outer.contains(inner), expected);
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test_case("[a: []]", "[{a: []}]", 3)]
#[test_case("[[[]]: v]", "[{[[]]: v}]", 4)]
#[test_case("[? [a: []] : [b: []]]", "[{? [{a: []}] : [{b: []}]}]", 5)]
#[test_case("[[[x]], a: b]", "[[[x]], {a: b}]", 4)]
fn compact_flow_pairs_have_the_same_depth_as_braced_mappings(
    compact: &str,
    braced: &str,
    required: usize,
) {
    for max_depth in 1..=required {
        let options = ParseOptions {
            max_depth,
            ..ParseOptions::default()
        };
        for source in [compact, braced] {
            assert_eq!(
                parse_with_options(source, options).is_ok(),
                max_depth == required,
                "{source} at depth {max_depth}"
            );
        }
    }
}

#[test_case("&a value", 1)]
#[test_case("&a\n!local\nvalue", 1)]
#[test_case("&a\n[]", 1)]
#[test_case("- &a\n  value", 2)]
#[test_case("k: &a\n  - value", 3)]
#[test_case("-", 2)]
#[test_case("-\n- x", 2)]
#[test_case(": ", 2)]
#[test_case("?", 2)]
#[test_case("outer:\n  -", 3)]
fn node_depth_is_independent_of_properties_and_omitted_content(source: &str, required: usize) {
    for max_depth in 1..=required {
        let options = ParseOptions {
            max_depth,
            ..ParseOptions::default()
        };
        let result = parse_with_options(source, options);
        assert_eq!(
            result.err().map(|error| error.message),
            (max_depth < required).then_some("nesting limit exceeded"),
            "{source:?} at {max_depth}"
        );
    }
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn multiline_properties_at_the_maximum_block_depth() {
    use std::fmt::Write;

    let options = ParseOptions {
        max_depth: 128,
        ..ParseOptions::default()
    };
    let mut source = String::new();
    for depth in 1..options.max_depth {
        let indent = " ".repeat(depth - 1);
        writeln!(source, "{indent}key: &item\n{indent} !local").unwrap();
    }

    // The final tagged empty scalar is at the depth limit.
    parse_with_options(&source, options).unwrap();

    // Giving that node a child would exceed the limit.
    writeln!(source, "{}key: value", " ".repeat(options.max_depth - 1)).unwrap();
    assert_eq!(
        parse_with_options(&source, options).unwrap_err().message,
        "nesting limit exceeded"
    );
}

#[test]
fn budgets_and_adversarial_nesting() {
    let mut options = ParseOptions::default();

    for max_depth in [0, 129, usize::MAX] {
        options.max_depth = max_depth;
        assert!(parse_with_options("", options).is_err());
    }

    options = ParseOptions::default();
    options.max_nodes = 0;
    assert!(parse_with_options("null", options).is_err());

    options = ParseOptions::default();
    options.max_input_bytes = 2;
    let error = parse_with_options("abc", options).unwrap_err();
    insta::assert_snapshot!(error, @"input byte limit exceeded at bytes 0..0 (line 1, column 1)");
    assert!(parse_with_options("ab", options).is_ok());

    let deep = format!("{}0{}", "[".repeat(10_000), "]".repeat(10_000));
    assert_eq!(parse(&deep).unwrap_err().message, "nesting limit exceeded");

    let mut deep_blocks = String::new();

    for i in 0..1_000 {
        deep_blocks.push_str(&" ".repeat(i));
        deep_blocks.push_str("-\n");
    }

    assert_eq!(
        parse(&deep_blocks).unwrap_err().message,
        "nesting limit exceeded"
    );
}

// https://yaml.org/spec/1.2.2/#321-representation-graph
// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn aliases_preserve_identity_and_cycles() {
    let stream = parse("&root [*root]").unwrap();
    let id = stream.documents()[0].root;
    let NodeKind::Sequence { items, .. } = &stream.node(id).unwrap().kind else {
        panic!("expected seq")
    };

    assert!(
        matches!(stream.node(items[0]).unwrap().kind, NodeKind::Alias { target, .. } if target == id)
    );
    assert_eq!(stream.nodes().len(), 2);

    assert!(parse("&x a\n---\n*x").is_err());
    assert!(parse("[*missing]").is_err());
}

// https://yaml.org/spec/1.2.2/#51-character-set
// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test_case("\0")]
#[test_case("\u{7f}")]
#[test_case("\u{80}")]
#[test_case("\u{fffe}")]
#[test_case("\"\\é\"")]
#[test_case("\"\\uD800\"")]
#[test_case("\"\\U00110000\"")]
#[test_case("\"\\u000X\"")]
fn invalid_unicode_and_escape_regressions(source: &str) {
    let error = parse(source).unwrap_err();
    assert!(
        error.location.span.slice(source).is_some(),
        "{source:?}: {error:?}"
    );
    assert!(error.to_string().contains(error.message));
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("key")]
#[test_case("'key'")]
#[test_case("[key]")]
#[test_case("é")]
#[test_case("'🌍'")]
fn implicit_key_limits_include_separation_before_the_colon(key: &str) {
    for length in [1024, 1025] {
        let padding = " ".repeat(length - key.chars().count());

        for (context, source, accepted) in [
            (
                "block mapping",
                format!("{key}{padding}: value"),
                length == 1024,
            ),
            (
                "flow pair",
                format!("[{key}{padding}: value]"),
                length == 1024,
            ),
            ("flow mapping", format!("{{{key}{padding}: value}}"), true),
            (
                "explicit block key",
                format!("? {key}{padding}\n: value"),
                true,
            ),
        ] {
            assert_eq!(
                parse(&source).is_ok(),
                accepted,
                "{context}: {key:?}, {length} characters"
            );
        }
    }
}

// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("[", "]")]
#[test_case("'", "'")]
fn implicit_block_key_lookahead_allows_four_byte_characters(open: &str, close: &str) {
    let text = "🌍".repeat(1022);
    parse(&format!("{open}{text}{close}: value")).unwrap();

    let long = format!("{open}{text}🌍🌍🌍{close}");
    parse(&long).unwrap();
    assert!(parse(&format!("{long}: value")).is_err());
}

// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case(1019, false; "at the limit")]
#[test_case(1020, true; "over the limit")]
#[test_case(1023, true; "properties and padding alone exceed the limit")]
fn emitted_key_length_includes_properties_and_padding(padding: usize, too_long: bool) {
    let key = "'é'";
    let tag = "! ";
    let source = format!("{tag}{key}{}: value", "\t".repeat(padding));
    assert_eq!(
        astral_yaml::emit::__private::exceeds_implicit_key_limit(key, tag.len() + padding),
        too_long
    );
    assert_eq!(parse(&source).is_err(), too_long);
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("\n")]
#[test_case("\r")]
#[test_case("\r\n")]
fn implicit_keys_restrict_physical_line_breaks(newline: &str) {
    for (source, accepted) in [
        ("{key\n: value}", true),
        ("[key\n: value]", false),
        ("'key\n  tail': value", false),
        ("\"key\\\n  tail\": value", false),
        ("[key,\n  tail]: value", false),
        ("\"key\\ntail\": value", true),
    ] {
        let source = source.replace('\n', newline);
        assert_eq!(parse(&source).is_ok(), accepted, "{source:?}");
    }
}

// https://yaml.org/spec/1.2.2/#812-literal-style
#[test]
fn block_scalar_ranges_exclude_following_node() {
    let source = "a: |\n  text\nb: next\n";
    let stream = parse(source).unwrap();
    let scalar = stream
        .nodes()
        .iter()
        .find(|n| matches!(&n.kind, NodeKind::Scalar(s) if s.style == ScalarStyle::Literal))
        .unwrap();
    assert_eq!(scalar.span.slice(source), Some("|\n  text\n"));
}

// https://yaml.org/spec/1.2.2/#731-double-quoted-style
#[test_case("\"a\n  \\\n  b\""; "after a folded break")]
#[test_case("\"a\\\r\n  \\\r  b\""; "after an escaped break")]
fn a_double_quoted_continuation_requires_content_before_an_escaped_break(source: &str) {
    let error = parse(source).unwrap_err();
    assert_eq!(
        error.message,
        "expected content before another escaped line break"
    );
    assert_eq!(error.location.span.slice(source), Some("\\"));
}

// https://yaml.org/spec/1.2.2/#rule-s-double-next-line
// https://yaml.org/spec/1.2.2/#rule-s-single-next-line
#[test_case("\"\\\n  b\"", "b")]
#[test_case("\"a\n  x\\\n  b\"", "a xb")]
#[test_case("\"a\n  \\ \\\n  b\"", "a  b")]
#[test_case("\"a\\\n\n  b\"", "a\nb")]
#[test_case("'a\n  \\\n  b'", "a \\ b")]
fn quoted_breaks_can_follow_content_or_start_a_scalar(source: &str, expected: &str) {
    let stream = parse(source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected a scalar")
    };
    assert_eq!(scalar.value, expected);
}

// https://yaml.org/spec/1.2.2/#51-character-set
#[test]
fn json_compatible_quoted_characters() {
    for c in [
        '\u{7f}', '\u{80}', '\u{9f}', '\u{fffe}', '\u{ffff}', '\u{feff}',
    ] {
        for quote in ['\'', '"'] {
            let source = format!("{quote}a{c}b{quote}");
            let stream = parse(&source).unwrap();
            let NodeKind::Scalar(s) = &stream.nodes()[0].kind else {
                panic!("scalar")
            };

            assert_eq!(s.value, format!("a{c}b"));
        }

        assert!(parse(&format!("a{c}b")).is_err());
        assert!(parse(&format!("# a{c}b")).is_err());
    }

    assert!(parse("\"\u{1f}\"").is_err());
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_case('\'', false)]
#[test_case('"', false)]
#[test_case('"', true)]
fn byte_order_marks_are_content_inside_quoted_continuations(quote: char, escaped: bool) {
    for line_break in ["\n", "\r\n", "\r"] {
        let escape = if escaped { "\\" } else { "" };
        let separator = if escaped { "" } else { " " };
        let source = format!("{quote}a{escape}{line_break}\u{feff}b{quote}");
        let stream = parse(&source).unwrap();
        let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
            panic!("expected a scalar");
        };

        assert_eq!(scalar.value, format!("a{separator}\u{feff}b"));
        assert_eq!(
            stream.nodes()[0].scalar_span().unwrap().slice(&source),
            Some(source.as_str())
        );
        assert_eq!(stream.byte_order_marks(), []);
    }
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test]
fn document_byte_order_marks() {
    for source in [
        "\u{feff}---\nx\n",
        "x\n...\n\u{feff}---\ny\n",
        "x\n\u{feff}---\ny\n",
        "\u{feff}# comment\n",
    ] {
        let stream = parse(source).unwrap();
        assert_eq!(stream.byte_order_marks().len(), 1);
        assert_eq!(stream.byte_order_marks()[0].slice(source), Some("\u{feff}"));
    }

    assert!(parse("- x\n\u{feff}- y\n").is_err());
    assert!(parse("[x,\u{feff}y]").is_err());
}

#[test]
fn growing_a_dense_sequence_respects_the_element_budget() {
    let options = ParseOptions {
        max_nodes: 601,
        ..ParseOptions::default()
    };
    let items = "- x\n".repeat(options.max_nodes - 2);
    let mut source = format!("{items}- {}\n", "y".repeat(8192));
    let stream = parse_with_options(&source, options).unwrap();
    assert_eq!(stream.nodes().len(), options.max_nodes);

    source.push_str("- z\n");
    let error = parse_with_options(&source, options).unwrap_err();
    assert_eq!(error.message, "syntax element limit exceeded");
}

#[test]
fn metadata_respects_the_element_budget() {
    let options = ParseOptions {
        max_nodes: 2,
        ..ParseOptions::default()
    };

    for source in ["# a\n# b\n# c\n", "%A\n%B\n%C\n---\n", "# a\n[a,b]"] {
        assert_eq!(
            parse_with_options(source, options).unwrap_err().message,
            "syntax element limit exceeded"
        );
    }

    assert!(parse_with_options("# a\n# b\n", options).is_ok());
}

// https://yaml.org/spec/1.2.2/#68-directives
#[test_case("%FOO", "", None)]
#[test_case("%FOO # comment", "", Some(" comment"))]
#[test_case("%FOO\t# comment", "", Some(" comment"))]
#[test_case("%FOO bar#hash # comment", "bar#hash", Some(" comment"))]
#[test_case("%FOO bar baz", "bar baz", None)]
fn directive_parameters_and_comments_are_separate(
    header: &str,
    arguments: &str,
    comment: Option<&str>,
) {
    for newline in ["\n", "\r", "\r\n"] {
        let source = format!("{header}{newline}--- value{newline}");
        let stream = parse(&source).unwrap();
        let directive = &stream.documents()[0].directives[0];
        assert_eq!(directive.arguments, arguments, "{source:?}");
        assert_eq!(
            stream.comments().first().map(|comment| comment.text),
            comment,
            "{source:?}"
        );

        for comment in stream.comments() {
            assert_eq!(
                comment.span.slice(&source),
                Some(format!("#{}", comment.text).as_str())
            );
        }
    }
}

// https://yaml.org/spec/1.2.2/#68-directives
#[test_case("%OLD")]
#[test_case("%OLD\tfirst  second")]
fn replacing_a_directive_preserves_its_comment(directive: &str) {
    let mut source = format!("{directive} \t# keep\n--- value");
    let stream = parse(&source).unwrap();
    let span = stream.documents()[0].directives[0].span;
    assert_eq!(stream.warnings().next().unwrap().span, span);

    source.replace_range(span.start()..span.end(), "%NEW");
    assert_eq!(source, "%NEW \t# keep\n--- value");
}

// https://yaml.org/spec/1.2.2/#68-directives
#[test_case("APP", None)]
#[test_case("YAML 1.2", Some("invalid YAML version directive"))]
#[test_case("TAG !e! !prefix/", Some("invalid TAG directive"))]
fn directive_with_many_parameters(header: &str, error: Option<&str>) {
    let arguments = " x".repeat(32_768);
    let source = format!("%{header}{arguments}\n--- value");
    match parse(&source) {
        Ok(stream) => {
            assert_eq!(error, None);
            assert_eq!(
                stream.documents()[0].directives[0].arguments,
                arguments.trim_start()
            );
        }
        Err(err) => assert_eq!(Some(err.message), error),
    }
}

// https://yaml.org/spec/1.2.2/#6821-tag-handles
#[test]
fn undefined_tag_handle_span() {
    let source = "key: !missing!type";
    let error = parse(source).unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @"
      |
    1 | key: !missing!type
      |      ^^^^^^^^^ undefined tag handle
    ");
}

// https://yaml.org/spec/1.2.2/#681-yaml-directives
#[test_case("1.1", true)]
#[test_case("1.2", true)]
#[test_case("1.3", true)]
#[test_case("01.02", true)]
#[test_case("0001.0002", true)]
#[test_case("2.0", false)]
#[test_case("1", false)]
#[test_case("1.", false)]
#[test_case(".2", false)]
#[test_case("+1.2", false)]
#[test_case("1.2.3", false)]
#[test_case("1.2 extra", false)]
#[test_case("1.２", false; "non ASCII minor version")]
fn yaml_versions_have_decimal_components(version: &str, accepted: bool) {
    let source = format!("%YAML {version}\n--- value\n");
    assert_eq!(parse(&source).is_ok(), accepted, "{source:?}");
}

// https://yaml.org/spec/1.2.2/#68-directives
// https://yaml.org/spec/1.2.2/#69-node-properties
#[test]
fn invalid_directives_properties_and_keys() {
    for source in [
        "%TAG invalid x\n--- x",
        "%TAG !e! x\n%TAG !e! y\n--- x",
        "%TAG !e! %GG\n--- x",
        "%\n--- x",
        "& x",
        "[&a &b x]",
        "[!a !b x]",
        "!<> x",
        "!<%GG> x",
        "!a%GG x",
        "!!str!x x",
        "%TAG !e! x\n--- !e! x",
        "!a\n!b x",
        "&a\n*a",
        // https://yaml.org/spec/1.2.2/#742-flow-mappings
        "{",
        "{,}",
        // https://yaml.org/spec/1.2.2/#731-double-quoted-style
        "\"\\",
        "\"\\q\"",
    ] {
        assert!(parse(source).is_err(), "accepted {source:?}");
    }

    // https://yaml.org/spec/1.2.2/#822-block-mappings
    assert!(parse(&format!("{}: x", "a".repeat(1025))).is_err());
}

// https://yaml.org/spec/1.2.2/#57-escaped-characters
// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test]
fn escape_repertoire_and_empty_pairs() {
    let source = "\"\\0\\a\\b\\t\\n\\v\\f\\r\\e\\ \\\"\\/\\\\\\N\\_\\L\\P\\x41\\u03bb\\U0001F30D\"";
    let stream = parse(source).unwrap();
    let NodeKind::Scalar(s) = &stream.nodes()[0].kind else {
        panic!("scalar")
    };

    assert_eq!(
        s.value,
        "\0\u{7}\u{8}\t\n\u{b}\u{c}\r\u{1b} \"/\\\u{85}\u{a0}\u{2028}\u{2029}Aλ🌍"
    );

    // https://yaml.org/spec/1.2.2/#rule-ns-flow-pair
    // https://yaml.org/spec/1.2.2/#822-block-mappings
    // https://yaml.org/spec/1.2.2/#731-double-quoted-style
    for source in ["[? a]", "[a: ]", "[? : ]", "?\n: a\n", "\"a\\\n\n  b\""] {
        assert!(parse(source).is_ok(), "{source:?}");
    }
}

// https://yaml.org/spec/1.2.2/#75-flow-nodes
#[test]
fn a_verbatim_tag_can_end_an_empty_mapping_key() {
    let source = concat!(
        "!<urn:example:block>: value\n",
        "mapping: {&a !<urn:example:flow>:, next: *a}\n",
        "sequence: [!<urn:example:pair>: value]\n",
        "!<urn:example:end>:",
    );
    insta::assert_snapshot!(astral_yaml_dev::events(&parse(source).unwrap()), @"
    +STR
    +DOC
    +MAP
    =VAL <urn:example:block> :
    =VAL :value
    =VAL :mapping
    +MAP {}
    =VAL &a <urn:example:flow> :
    =VAL :
    =VAL :next
    =ALI *a
    -MAP
    =VAL :sequence
    +SEQ []
    +MAP {}
    =VAL <urn:example:pair> :
    =VAL :value
    -MAP
    -SEQ
    =VAL <urn:example:end> :
    =VAL :
    -MAP
    -DOC
    -STR
    ");
}

// https://yaml.org/spec/1.2.2/#rule-ns-flow-yaml-node
#[test_case("!<urn:example:key>:text")]
#[test_case("{!<urn:example:key>:text}")]
fn a_verbatim_tag_still_needs_separation_before_scalar_content(source: &str) {
    assert!(parse(source).is_err());
}

// https://yaml.org/spec/1.2.2/#56-miscellaneous-characters
// https://yaml.org/spec/1.2.2/#691-node-tags
#[test_case("! value", "!")]
#[test_case("!local%21 value", "!local%21")]
#[test_case("!<tag:example.com,2000:%c3%a9> value", "tag:example.com,2000:%c3%a9")]
fn unchanged_tags_borrow_their_spelling(source: &str, spelling: &str) {
    let stream = parse(source).unwrap();
    let tag = stream.nodes()[0].tag().unwrap();
    let Cow::Borrowed(value) = tag.value else {
        panic!("expected a borrowed tag");
    };
    assert_eq!(value, spelling);
}

// https://yaml.org/spec/1.2.2/#682-tag-directives
#[test_case("!!str x", "tag:yaml.org,2002:str"; "default handle")]
#[test_case("%TAG !! tag:example.org,2000:\n--- !!str x", "tag:example.org,2000:str"; "overridden handle")]
#[test_case("%TAG !y! tag:yaml.org,2002:\n--- !y!str x", "tag:yaml.org,2002:str"; "named handle")]
fn expand_core_tag_suffix_using_the_active_handle(source: &str, expanded: &str) {
    let stream = parse(source).unwrap();
    let tag = stream.nodes()[0].tag().unwrap();
    assert_eq!(tag.value, expanded);
}

// https://yaml.org/spec/1.2.2/#682-tag-directives
#[test]
fn tag_expansion_preserves_percent_escapes() {
    let stream = parse("%TAG !e! tag:example:%FF\n--- !e!suffix value").unwrap();
    let tag = stream.nodes()[0].tag().unwrap();
    assert_eq!(tag.value, "tag:example:%FFsuffix");
}

// https://yaml.org/spec/1.2.2/#691-node-tags
// https://yaml.org/spec/1.2.2/#6822-tag-prefixes
#[test_case("!é x")]
#[test_case("!<tag:a|b> x")]
#[test_case("!<!> x")]
#[test_case("!<$:?> x")]
#[test_case("!<relative> x")]
#[test_case("%TAG !e! relative\n--- !e!path x")]
fn invalid_tag_uris_are_rejected(source: &str) {
    assert!(parse(source).is_err(), "{source}");
}

// https://yaml.org/spec/1.2.2/#691-node-tags
// https://datatracker.ietf.org/doc/html/rfc3986#section-3
#[test_case("tag:example,a:b", true)]
#[test_case("https://user:pw@host:123/a?one?two#part?", true)]
#[test_case("file://", true)]
#[test_case("https://host:", true)]
#[test_case("https://[2001:db8::1]:443", true)]
#[test_case("https://[::ffff:192.0.2.1]", true)]
#[test_case("x://[Va.next:host+name]", true)]
#[test_case("https://host/%5B%23%5D", true)]
#[test_case("!local[brackets]#one#two", true)]
#[test_case("https://[not-an-ip]", false)]
#[test_case("https://[::1", false)]
#[test_case("https://[::1]extra", false)]
#[test_case("https://user[name]@host", false)]
#[test_case("https://user@other@host", false)]
#[test_case("https://ho]st", false)]
#[test_case("https://host:port", false)]
#[test_case("https://[::1]:port", false)]
#[test_case("x://[v.name]", false)]
#[test_case("x://[vG.name]", false)]
#[test_case("x://[v1.]", false)]
#[test_case("x://[v1.%20]", false)]
#[test_case("https://host/a[b]", false)]
#[test_case("tag:a[b]", false)]
#[test_case("tag:a?q[x]", false)]
#[test_case("tag:a#x#y", false)]
fn verbatim_and_expanded_tags_obey_uri_syntax(prefix: &str, accepted: bool) {
    let verbatim = format!("!<{prefix}/x> value");
    let shorthand = format!("%TAG !e! {prefix}\n--- !e!/x value");
    for source in [verbatim, shorthand] {
        assert_eq!(parse(&source).is_ok(), accepted, "{source}");
    }
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test_case("!!seq\n&a [*a]")]
#[test_case("&a\n!!seq [*a]")]
#[test_case("&a\n- *a")]
#[test_case("!!seq\n&a\n- *a")]
fn multiline_properties_preserve_anchor_identity(source: &str) {
    let stream = parse(source).unwrap();
    let root = stream.documents()[0].root;
    assert_eq!(stream.nodes().len(), 2, "{source}");
    let NodeKind::Sequence { items, .. } = &stream.node(root).unwrap().kind else {
        panic!("sequence")
    };

    assert!(
        matches!(stream.node(items[0]).unwrap().kind, NodeKind::Alias { target, .. } if target == root)
    );
}

// https://yaml.org/spec/1.2.2/#69-node-properties
#[test_case("!!str &café value"; "tag first")]
#[test_case("&café\n!!str value"; "anchor first")]
fn property_spans_include_the_indicators(source: &str) {
    let stream = parse(source).unwrap();
    let root = stream.node(stream.documents()[0].root).unwrap();
    assert_eq!(root.anchor().unwrap().name(), "café");
    let properties = root
        .property_spans()
        .map(|span| span.slice(source).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(properties, ["&café", "!!str"]);
}

// https://yaml.org/spec/1.2.2/#692-node-anchors
#[test_case("&café\t'λ'")]
#[test_case("&café # note\r\n  'λ'")]
#[test_case("&café\n  # note\n  'λ'")]
fn anchor_name_excludes_separation_before_the_scalar(source: &str) {
    let stream = parse(source).unwrap();
    let root = stream.node(stream.documents()[0].root).unwrap();
    let anchor = root.anchor().unwrap();
    assert_eq!(anchor.name(), "café");
    assert_eq!(anchor.span().slice(source), Some("&café"));
    assert_eq!(root.scalar_span().unwrap().slice(source), Some("'λ'"));
}

// https://yaml.org/spec/1.2.2/#72-empty-nodes
// https://yaml.org/spec/1.2.2/#75-flow-nodes
#[test_case("- &a\n- x\n", "&a", ""; "block sequence item")]
#[test_case("!!str #keep", "!!str", ""; "tag at end of file")]
#[test_case("? &a #keep\n: x\n", "&a", ""; "explicit block key")]
#[test_case("[&a #keep\r\n, x]", "&a", ""; "flow sequence item")]
#[test_case("{&a  : value}", "&a", ""; "flow mapping key")]
#[test_case("{key: &a !!str  }", "&a !!str", ""; "flow mapping value")]
#[test_case("!!str # first\n&a #keep\n", "!!str # first\n&a", ""; "properties on separate lines")]
#[test_case("&a '' #keep\n", "&a ''", "''"; "quoted empty scalar")]
#[test_case("&a #keep\n  text\n", "&a #keep\n  text", "text"; "content on a later line")]
#[test_case("a: &x |\n  text\n# after\nb: next\n", "&x |\n  text\n", "|\n  text\n"; "block scalar before a comment")]
fn scalar_spans_after_properties(source: &str, node_text: &str, scalar_text: &str) {
    let stream = parse(source).unwrap();
    let node = stream
        .nodes()
        .iter()
        .find(|node| node.anchor().is_some() || node.tag().is_some())
        .unwrap();
    let token = node.scalar_span().unwrap();
    assert_eq!(node.span.slice(source), Some(node_text));
    assert_eq!(token.slice(source), Some(scalar_text));
    assert_eq!(token.end(), node.span.end());
}

#[test_case("!!str foo", 7, 9)]
#[test_case("&a foo", usize::MAX, usize::MAX)]
fn a_shortened_node_cannot_report_a_token_outside_its_span(source: &str, start: usize, end: usize) {
    let mut node = parse(source).unwrap().into_nodes().pop().unwrap();
    node.span = Span::new(start, end).unwrap();
    assert_eq!(node.scalar_span(), None);
}

// https://yaml.org/spec/1.2.2/#rule-ns-flow-node
// https://yaml.org/spec/1.2.2/#rule-s-l-comments
#[test]
fn inserting_at_an_empty_scalar_span_preserves_its_trailing_comment() {
    let mut source = String::from("&a #keep\n");
    let stream = parse(&source).unwrap();
    source.insert_str(stream.nodes()[0].scalar_span().unwrap().start(), " text");

    assert_eq!(source, "&a text #keep\n");
    let stream = parse(&source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected scalar");
    };
    assert_eq!(scalar.value, "text");
}

// These empty nodes precede the trailing comment. Inserting at the reported
// span adds content while preserving the comment.
// https://yaml.org/spec/1.2.2/#72-empty-nodes
// https://yaml.org/spec/1.2.2/#rule-l-explicit-document
#[test_case("---", " #keep", " text"; "empty document at EOF")]
#[test_case("---", " #keep\r\n...", " text"; "empty document before its end marker")]
// Block values and sequence entries can omit content after their indicator.
// https://yaml.org/spec/1.2.2/#rule-c-l-block-map-implicit-value
// https://yaml.org/spec/1.2.2/#rule-s-l+block-indented
#[test_case("k:", " #keep\n", " text"; "block mapping value")]
#[test_case("-", " #keep\n", " text"; "block sequence item")]
#[test_case("?", " #keep\n: v", " text"; "explicit block mapping key")]
#[test_case("? k\n:", " #keep", " text"; "explicit block mapping value")]
// A flow value may be empty after the colon. In a braced entry or an explicit
// pair, the colon can also be omitted.
// https://yaml.org/spec/1.2.2/#rule-c-ns-flow-map-separate-value
// https://yaml.org/spec/1.2.2/#rule-ns-flow-map-yaml-key-entry
// https://yaml.org/spec/1.2.2/#rule-ns-flow-map-explicit-entry
#[test_case("{k:", " #keep\n}", " text"; "flow mapping value")]
#[test_case("[k:", " #keep\n]", " text"; "compact flow mapping value")]
#[test_case("{k", " #keep\n}", ": text"; "flow mapping without a colon")]
#[test_case("[? k", " #keep\n]", ": text"; "explicit flow pair without a colon")]
fn omitted_scalar_spans_precede_trailing_separation(before: &str, after: &str, insertion: &str) {
    let mut source = format!("{before}{after}");
    let stream = parse(&source).unwrap();
    let span = stream
        .nodes()
        .iter()
        .find_map(|node| match &node.kind {
            NodeKind::Scalar(scalar) if scalar.value.is_empty() => node.scalar_span(),
            _ => None,
        })
        .unwrap();
    assert_eq!(span, Span::new(before.len(), before.len()).unwrap());

    source.insert_str(span.start(), insertion);
    let stream = parse(&source).unwrap();
    assert!(
        stream.nodes().iter().any(|node| {
            matches!(&node.kind, NodeKind::Scalar(scalar) if scalar.value == "text")
        })
    );
    assert_eq!(stream.comments()[0].text, "keep");
}

// Both an explicit mapping entry and an explicit pair require separation after
// the question mark, even when the key is empty.
// https://yaml.org/spec/1.2.2/#rule-ns-flow-map-entry
// https://yaml.org/spec/1.2.2/#rule-ns-flow-pair
#[test_case("{? #key\n", ": v}"; "mapping with a value")]
#[test_case("[? #key\n", ": v]"; "pair with a value")]
#[test_case("{? #key\n", "}"; "empty mapping entry")]
#[test_case("[? #key\n", "]"; "empty pair")]
fn empty_explicit_flow_keys_follow_the_required_separation(before: &str, after: &str) {
    let source = format!("{before}{after}");
    let stream = parse(&source).unwrap();
    let key = stream
        .nodes()
        .iter()
        .find_map(|node| match &node.kind {
            NodeKind::Mapping { entries, .. } => Some(entries[0].key),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        stream.node(key).unwrap().span,
        Span::new(before.len(), before.len()).unwrap()
    );
}

// https://yaml.org/spec/1.2.2/#61-indentation-spaces
// https://yaml.org/spec/1.2.2/#63-line-prefixes
// https://yaml.org/spec/1.2.2/#64-empty-lines
#[test_case("a: plain\n\tcontinued")]
#[test_case("a: plain\n\t\n  continued")]
#[test_case("a: 'first\n\t\n  second'")]
#[test_case("outer:\n  a: \"first\\\n \t\n    second\"")]
#[test_case("a: \"first\\\nsecond\"")]
#[test_case("\"first\\\n---\nsecond\"")]
fn tab_indented_continuations_are_rejected(source: &str) {
    assert!(parse(source).is_err(), "{source:?}");
}

// https://yaml.org/spec/1.2.2/#rule-s-flow-line-prefix
#[test_case("a: plain\n \tcontinued")]
#[test_case("a: \"first\\\n \tsecond\"")]
#[test_case("outer:\n  a: \"first\\\n   \t\n    second\"")]
fn tabs_after_continuation_indentation_are_content(source: &str) {
    assert!(parse(source).is_ok(), "{source:?}");
}

// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("\"a\" extra: b")]
#[test_case("[a] extra: b")]
#[test_case("{a: b} extra: c")]
fn implicit_key_must_end_at_the_mapping_separator(source: &str) {
    assert_eq!(
        parse(source).unwrap_err().message,
        "expected ':' after mapping key"
    );
}

// https://yaml.org/spec/1.2.2/#733-plain-style
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test]
fn collection_keys_allow_quotes_inside_plain_scalars() {
    for source in [
        "[flo']: block",
        "[f\"ow]: block",
        "[http:\"foo]: block",
        "[{firs\"t: Sammy}]: block",
        "[\"a]b\", 'c''d']: block",
        "[!local 'a]b']: block",
        "[{\"key\":'a]b'}]: block",
    ] {
        let stream = parse(source).unwrap_or_else(|error| panic!("{source:?}: {error}"));
        let root = stream.node(stream.documents()[0].root).unwrap();
        let NodeKind::Mapping { entries, .. } = &root.kind else {
            panic!("expected a mapping: {source:?}");
        };
        assert_eq!(entries.len(), 1, "{source:?}");
        assert!(matches!(
            stream.node(entries[0].key).unwrap().kind,
            NodeKind::Sequence { .. }
        ));
        let NodeKind::Scalar(value) = &stream.node(entries[0].value).unwrap().kind else {
            panic!("expected a scalar value: {source:?}");
        };
        assert_eq!(value.value, "block", "{source:?}");
    }

    let stream = parse("[flo']: block").unwrap();
    insta::assert_snapshot!(astral_yaml_dev::events(&stream), @"
    +STR
    +DOC
    +MAP
    +SEQ []
    =VAL :flo'
    -SEQ
    =VAL :block
    -MAP
    -DOC
    -STR
    ");
}

// https://yaml.org/spec/1.2.2/#61-indentation-spaces
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("a: [b, c]: d")]
#[test_case("a: {b: c} : d")]
#[test_case("a: 'b': c")]
#[test_case(r#"a: "b" : c"#)]
#[test_case("a: ?")]
#[test_case("a: ? # comment\n")]
#[test_case("- a: ?\n")]
#[test_case("foo:\n  a: 1\n \tb: 2\n")]
#[test_case("foo:\n  a: 1\n\t b: 2\n")]
#[test_case("foo:\n - a: 1\n  \tb: 2\n")]
#[test_case("foo:\n  - a\n \t- b\n")]
#[test_case(" ? key\n\t: value")]
#[test_case("outer:\n  ? key\n \t: value")]
#[test_case("outer:\n  ? key\n\t : value")]
fn block_collections_reject_invalid_indentation_and_compact_values(source: &str) {
    assert!(parse(source).is_err(), "{source:?}");
}

// https://yaml.org/spec/1.2.2/#rule-ns-plain-first
// https://yaml.org/spec/1.2.2/#64-empty-lines
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("a: ?foo")]
#[test_case("a: plain\n\t\nb: next")]
#[test_case("a: '?'")]
#[test_case("a:\n  ?\n")]
#[test_case("? a\n: ?\n")]
#[test_case(" ?\tkey\n :\tvalue")]
#[test_case("[\n\ta,\n\tb\n]")]
#[test_case("foo:\n  a: 1\n\t\n  b: 2\n")]
fn collection_indicators_and_blank_line_tabs_are_accepted(source: &str) {
    assert!(parse(source).is_ok(), "{source:?}");
}

#[test_case(0, true; "at the limit")]
#[test_case(1, false; "one byte over")]
fn expanded_tag_budget_spans_documents(shortfall: usize, accepted: bool) {
    let prefix = format!("tag:example.org,2000:{}", "a".repeat(64));
    let local = "!local";
    let document = format!("%TAG !t! {prefix}\n---\n- !t!x v\n- !t!x v\n- {local} v\n...\n");
    let source = document.repeat(2);
    let document_tag_bytes = 2 * (prefix.len() + 1) + local.len();
    let options = ParseOptions {
        max_input_bytes: 2 * document_tag_bytes - shortfall,
        ..ParseOptions::default()
    };
    let result = parse_with_options(&source, options);
    assert_eq!(
        result.err().map(|error| error.message),
        (!accepted).then_some("expanded tag byte limit exceeded")
    );
}

// https://yaml.org/spec/1.2.2/#682-tag-directives
#[test]
fn tag_handle_lookup_in_a_large_directive_list() {
    use std::fmt::Write;

    let mut directives = String::new();
    for index in 0..16_384 {
        writeln!(directives, "%TAG !h{index}! !prefix{index}/").unwrap();
    }
    let source = format!("{directives}--- !h12345!suffix value");
    let stream = parse(&source).unwrap();
    assert_eq!(
        stream.nodes()[0].tag().unwrap().value,
        "!prefix12345/suffix"
    );

    let duplicate = format!("{directives}%TAG !h12345! !other/\n--- value");
    assert_eq!(
        parse(&duplicate).unwrap_err().message,
        "duplicate TAG directive"
    );
}

// Each document starts a new scope. An alias needs a preceding anchor in that
// document, and a named tag handle needs a directive there.
// https://yaml.org/spec/1.2.2/#91-documents
// https://yaml.org/spec/1.2.2/#71-alias-nodes
// https://yaml.org/spec/1.2.2/#6821-tag-handles
#[test_case("*x", "unknown alias")]
#[test_case("!x!value", "undefined tag handle")]
fn document_boundaries_clear_sparse_tables(last: &str, expected: &str) {
    use std::fmt::Write;

    let mut source = String::new();
    for i in 0..32 {
        writeln!(source, "%TAG !t{i}! !example/").unwrap();
    }
    source.push_str("---\n");
    for i in 0..32 {
        writeln!(source, "- &a{i} value").unwrap();
    }
    writeln!(source, "...\n%TAG !x! !example/\n--- &x value\n--- {last}").unwrap();

    assert_eq!(parse(&source).unwrap_err().message, expected);
}

// https://yaml.org/spec/1.2.2/#6822-tag-prefixes
#[test_case(",tag:example")]
#[test_case("[tag:example")]
#[test_case("]tag:example")]
#[test_case("tag:example,[prefix]")]
#[test_case("%74ag:example,")]
#[test_case("https://example.org/#one#two")]
#[test_case("relative/path")]
#[test_case("https://user:pass/path")]
#[test_case("https://user:pass?query")]
#[test_case("x://user@host:bad")]
#[test_case("x://[abcde")]
#[test_case("x://[vZ")]
#[test_case("x://[1:2:3:4:5:6:7:8:9")]
#[test_case("x://[::ffff:192.999.")]
#[test_case("x://[0000:0000:0000:0000:0000:0000:255.255.255.2550")]
fn invalid_global_tag_prefixes_are_rejected_even_if_unused(prefix: &str) {
    let source = format!("%TAG !e! {prefix}\n---\nvalue\n");
    assert_eq!(
        parse(&source).unwrap_err().message,
        "invalid global tag prefix"
    );
}

// https://yaml.org/spec/1.2.2/#6822-tag-prefixes
#[test_case("!")]
#[test_case("![]")]
#[test_case("tag:example,%5Bprefix%5D")]
#[test_case("https://example.org/#one")]
fn tag_prefixes_accept_local_and_global_forms(prefix: &str) {
    let source = format!("%TAG !e! {prefix}\n---\nvalue\n");
    parse(&source).unwrap();
}

// https://yaml.org/spec/1.2.2/#6822-tag-prefixes
// https://datatracker.ietf.org/doc/html/rfc3986#section-3.2.2
#[test_case("x://[1:2:3:4:5:6:7:8]")]
#[test_case("x://[::1:2]")]
#[test_case("x://[::ffff:192.0.2.1]")]
#[test_case("x://[Vff.name]")]
fn a_tag_prefix_can_end_anywhere_in_an_ip_literal(uri: &str) {
    for end in 1..=uri.len() {
        let prefix = &uri[..end];
        let source = format!("%TAG !e! {prefix}\n--- value");
        parse(&source).unwrap_or_else(|error| panic!("{prefix}: {error}"));
    }
}

// https://yaml.org/spec/1.2.2/#6822-tag-prefixes
// https://yaml.org/spec/1.2.2/#691-node-tags
#[test_case("htt", "ps://example.org/")]
#[test_case("https://user:pa", "ss@example.org/")]
fn shorthand_tags_can_complete_a_scheme_or_authority(prefix: &str, suffix: &str) {
    let source = format!("%TAG !e! {prefix}\n--- !e!{suffix} value");
    let stream = parse(&source).unwrap();
    assert_eq!(
        stream.nodes()[0].tag().unwrap().value,
        format!("{prefix}{suffix}")
    );
}

// https://yaml.org/spec/1.2.2/#911-document-prefix
#[test_case("\u{feff}\n\u{feff}\n\u{feff}\n", &[])]
#[test_case("\u{feff}\u{feff}--- value", &["value"])]
#[test_case("\u{feff}\n# before\n\u{feff}\n\u{feff}value", &["value"])]
#[test_case("one\n\u{feff}\n\u{feff}--- two", &["one", "two"])]
#[test_case("one\n...\n\u{feff}\n\u{feff}two", &["one", "two"])]
fn document_prefixes_do_not_create_nodes(source: &str, expected: &[&str]) {
    let stream = parse(source).unwrap();
    let roots: Vec<_> = stream
        .documents()
        .iter()
        .map(|doc| {
            let NodeKind::Scalar(scalar) = &stream.node(doc.root).unwrap().kind else {
                panic!("expected scalar");
            };
            scalar.value.as_ref()
        })
        .collect();
    assert_eq!(roots, expected);
    let marks: Vec<_> = stream
        .byte_order_marks()
        .iter()
        .map(|span| span.start())
        .collect();
    assert_eq!(
        marks,
        source
            .match_indices('\u{feff}')
            .map(|(at, _)| at)
            .collect::<Vec<_>>()
    );
}

// The comma ends the compact pair. The comment index uses that boundary to assign ownership.
// https://yaml.org/spec/1.2.2/#rule-ns-s-flow-seq-entries
// https://yaml.org/spec/1.2.2/#rule-ns-flow-pair
// https://yaml.org/spec/1.2.2/#3233-comments
#[test]
fn comments_on_a_compact_pair_stay_on_their_side_of_the_comma() {
    use astral_yaml::comments::{CommentIndex, CommentPlacement};
    use std::collections::BTreeMap;

    let stream = parse("[key:\n # value\n, # pair\n next]").unwrap();
    let root = stream.node(stream.documents()[0].root).unwrap();
    let NodeKind::Sequence { items, .. } = &root.kind else {
        panic!("expected sequence");
    };
    let pair = items[0];
    let NodeKind::Mapping { entries, .. } = &stream.node(pair).unwrap().kind else {
        panic!("expected pair");
    };
    let comments = CommentIndex::new(&stream, 0).unwrap();
    let owners: BTreeMap<_, _> = comments
        .direct()
        .map(|(owner, comment)| (comment.comment.text, (owner, comment.placement)))
        .collect();
    assert_eq!(
        owners[" value"],
        (entries[0].value, CommentPlacement::Leading)
    );
    assert_eq!(owners[" pair"], (pair, CommentPlacement::Inline));
}

// https://yaml.org/spec/1.2.2/#92-streams
// https://yaml.org/spec/1.2.2/#3233-comments
#[test_case("\n"; "LF")]
#[test_case("\r"; "CR")]
#[test_case("\r\n"; "CRLF")]
fn comment_ownership_retains_indentation_in_later_bare_documents(newline: &str) {
    use astral_yaml::comments::{CommentIndex, CommentPlacement};

    // A document suffix can precede a bare document. CommentIndex assigns its comments to nodes.
    let source = [
        "first",
        "... # first end",
        "  a: one",
        "  # next value",
        "  b: two",
        "... # second end",
        "... # suffix",
        "--- third",
    ]
    .join(newline);
    let stream = parse(&source).unwrap();
    let doc = &stream.documents()[1];
    let NodeKind::Mapping { entries, .. } = &stream.node(doc.root).unwrap().kind else {
        panic!("expected mapping");
    };
    let index = CommentIndex::new(&stream, 1).unwrap();
    let mut comments: Vec<_> = index.direct().collect();
    comments.sort_by_key(|(_, comment)| comment.comment.span.start());
    let attachments: Vec<_> = comments
        .iter()
        .map(|(owner, comment)| (*owner, comment.comment.text, comment.placement))
        .collect();
    assert_eq!(
        attachments,
        [
            (entries[1].value, " next value", CommentPlacement::Leading),
            (doc.root, " second end", CommentPlacement::Inline),
            (doc.root, " suffix", CommentPlacement::Inline),
        ]
    );
}

// https://yaml.org/spec/1.2.2/#92-streams
#[test]
fn standalone_document_end_markers_retain_spans_and_use_the_budget() {
    let source = "...\n---\nvalue\n...\n... # suffix\n";
    let stream = parse(source).unwrap();
    assert_eq!(stream.documents().len(), 1);

    let markers = stream
        .document_end_markers()
        .iter()
        .enumerate()
        .map(|(index, &span)| (format!("end marker {}", index + 1), span));
    insta::assert_snapshot!(span_snapshot(source, markers), @"
      |
    1 | ...
      | ^^^ end marker 1
    2 | ---
    3 | value
    4 | ...
      | ^^^ end marker 2
    5 | ... # suffix
      | ^^^ end marker 3
    ");
    assert_eq!(
        stream.documents()[0].end_marker,
        Some(stream.document_end_markers()[1])
    );

    for source in ["...\n...", "\u{feff}\n\u{feff}"] {
        let options = ParseOptions {
            max_nodes: 1,
            ..ParseOptions::default()
        };

        assert_eq!(
            parse_with_options(source, options).unwrap_err().message,
            "syntax element limit exceeded"
        );
    }
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test]
fn flow_values_require_separation_after_yaml_keys() {
    for source in ["{a:[]}", "[a:[]]", "{:[]}", "[:[]]", "[&a x, {*a :value}]"] {
        assert!(parse(source).is_err(), "{source}");
    }

    for source in [
        "{:foo}",
        "{? :foo}",
        "[:foo]",
        "{: foo}",
        "{a: [b]}",
        "{'a':[b]}",
        "{[]:value}",
    ] {
        parse(source).unwrap();
    }

    let stream = parse("{:foo}").unwrap();
    let scalars: Vec<_> = stream
        .nodes()
        .iter()
        .filter_map(|node| {
            if let NodeKind::Scalar(s) = &node.kind {
                Some(s.value.as_ref())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(scalars, [":foo", ""]);
}

// https://yaml.org/spec/1.2.2/#741-flow-sequences
// https://yaml.org/spec/1.2.2/#733-plain-style
// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test]
fn large_flow_collections_and_line_backtracking() {
    for item in ["0,", "\"\\n\","] {
        let source = format!("[{}]", item.repeat(30_000));
        let stream = parse(&source).unwrap();
        assert_eq!(stream.nodes().len(), 30_001);
    }

    for (source, expected) in [
        ("a#".repeat(30_000), "a#".repeat(30_000)),
        (format!("\"{}\"", "\\n".repeat(30_000)), "\n".repeat(30_000)),
    ] {
        let stream = parse(&source).unwrap();
        let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
            panic!("expected scalar");
        };

        assert_eq!(scalar.value, expected);
    }

    for ending in ["\n", "\r", "\r\n"] {
        let source = format!(
            "a: >{ending}  one{ending}  two{ending}b: [x,{ending}    y]{ending}c: plain{ending}  continued{ending}"
        );
        let stream = parse(&source).unwrap();
        assert_eq!(stream.documents().len(), 1);

        for node in stream.nodes() {
            assert!(node.span.slice(&source).is_some());
        }
    }
}

// https://yaml.org/spec/1.2.2/#8111-block-indentation-indicator
// https://yaml.org/spec/1.2.2/#813-folded-style
#[test_case("|", "\n")]
#[test_case(">", " ")]
fn large_block_scalars_with_leading_empty_lines(style: &str, separator: &str) {
    let blank_lines = "\n".repeat(30_000);
    let content = "  text\n".repeat(30_000);

    let source = format!("{style}\n{blank_lines}{content}");
    let stream = parse(&source).unwrap();
    let NodeKind::Scalar(scalar) = &stream.nodes()[0].kind else {
        panic!("expected scalar");
    };

    let expected = format!(
        "{blank_lines}{}text\n",
        format!("text{separator}").repeat(29_999)
    );
    assert_eq!(scalar.value, expected);
    assert_eq!(
        stream.nodes()[0].scalar_span().unwrap().slice(&source),
        Some(source.as_str())
    );
}

// https://yaml.org/spec/1.2.2/#733-plain-style
#[test]
fn generated_plain_block_keys_agree_with_the_parser() {
    use astral_yaml::emit::__private::plain_block_string_key;
    use astral_yaml::schema::{ScalarType, classify};

    fn parses_as_string_key(key: &str) -> bool {
        let yaml = format!("{key}: value");
        let Ok(stream) = parse(&yaml) else {
            return false;
        };
        let [doc] = stream.documents() else {
            return false;
        };
        let NodeKind::Mapping { entries, .. } = &stream.node(doc.root).unwrap().kind else {
            return false;
        };
        let [entry] = entries.as_ref() else {
            return false;
        };
        let node = stream.node(entry.key).unwrap();
        matches!(&node.kind, NodeKind::Scalar(scalar)
            if scalar.style == ScalarStyle::Plain && scalar.value == key)
            && classify(key) == ScalarType::String
    }

    let alphabet = "a0-?:# \t,[]{}&*!|>'\"%@\x60.é";
    let mut key = String::new();
    for a in alphabet.chars() {
        for b in alphabet.chars() {
            for c in alphabet.chars() {
                key.clear();
                key.extend([a, b, c]);
                assert_eq!(
                    plain_block_string_key(&key),
                    parses_as_string_key(&key),
                    "{key:?}"
                );
            }
        }
    }
}
