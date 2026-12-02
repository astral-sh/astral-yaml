use super::*;

fn relaxed_options() -> ParseOptions {
    ParseOptions {
        allow_under_indented_flow_nodes: true,
        ..ParseOptions::default()
    }
}

#[test]
fn layout_preserves_scalar_content() {
    let input = "root:  \n    -   key:   [ a,'b,c' ] # note  \n        text: |-\n          keep  ";
    let output = format_stream(&astral_yaml::parse(input).unwrap(), 88)
        .unwrap()
        .text;
    insta::assert_debug_snapshot!(output, @r#""root:\n  - key: [a, 'b,c'] # note\n    text: |-\n      keep  \n""#);
}

#[test]
fn wrap_nested_collections() {
    let stream = astral_yaml::parse("key: [abc, {a: 1,b: 2}, # note\n  def]\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 15).unwrap().text, @"
        key: [
            abc,
            {
              a: 1,
              b: 2
            }, # note
            def
          ]
        ");
}

#[test_case::test_case("[[abc, def], # abc\nx]\n", 13; "comma and comment")]
#[test_case::test_case("{[abc, def]: value}\n", 13; "scalar value")]
#[test_case::test_case("{[abc, def]: [a, b]}\n", 14; "opening delimiter")]
#[test_case::test_case("{[abc, def]: []}\n", 15; "empty collection")]
#[test_case::test_case("{[abc, def]: 'abc\ndef'}\n", 16; "multiline value")]
fn wrap_accounts_for_the_rest_of_the_line(input: &str, limit: usize) {
    let stream = astral_yaml::parse(input).unwrap();
    let output = format_stream(&stream, limit).unwrap().text;
    assert!(
        output.lines().all(|line| line.chars().count() <= limit),
        "{output}"
    );
}

#[test]
fn multiline_value_counts_only_through_first_break() {
    let stream = astral_yaml::parse("{[abc, def]: 'abc\n  def'}\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 18).unwrap().text, @"
        {
          [abc, def]: 'abc
          def'
        }
        ");
}

#[test]
fn width_boundary() {
    let stream = astral_yaml::parse("[é,\n  b]\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 6).unwrap().text, @"[é, b]");
    insta::assert_snapshot!(format_stream(&stream, 5).unwrap().text, @"
        [
          é,
          b
        ]
        ");
}

#[test]
fn wrap_uses_the_edited_column() {
    let stream = astral_yaml::parse("é:    &k [a,b]\n").unwrap();
    // The prefix crosses an edited gap and an untouched anchor.
    insta::assert_snapshot!(layout(&stream, 64, 12).unwrap().text, @"é: &k [a, b]");
    insta::assert_snapshot!(layout(&stream, 64, 11).unwrap().text, @"
    é: &k [
        a,
        b
      ]
    ");
}

#[test]
fn long_implicit_key() {
    let input = format!("[{},b]: value\n", "a".repeat(1020));
    assert_eq!(
        format_stream(&astral_yaml::parse(&input).unwrap(), 88)
            .unwrap()
            .text,
        input
    );
}

#[test]
fn implicit_key_stays_flat_while_its_value_wraps() {
    let stream = astral_yaml::parse("[a,b]: [c,d]\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 5).unwrap().text, @"
    [a, b]: [
        c,
        d
      ]
    ");
}

#[test]
fn corpus() {
    let options = relaxed_options();

    for path in astral_yaml_dev::fixtures::yaml_files(".") {
        let bytes = std::fs::read(&path).unwrap();
        let source = astral_yaml::Source::from_bytes(&bytes).unwrap();
        let Ok(stream) = astral_yaml::parse_with_options(source.text(), options) else {
            continue;
        };
        let name = path.to_string_lossy();
        for limit in [12, 88] {
            let output = format_stream(&stream, limit).expect(&name).text;
            let parsed = astral_yaml::parse(&output).unwrap();
            assert!(
                matches!(
                    format_stream(&parsed, limit).unwrap().text,
                    Cow::Borrowed(_)
                ),
                "{name}"
            );
        }
    }
}

#[test]
fn format_after_edit() {
    let mut doc = crate::EditableYaml::parse("value:  [\"\\x61\",old]\n").unwrap();
    doc.set_at(crate::edit_path!["value", 1], "new").unwrap();
    insta::assert_snapshot!(doc.syntax().formatted_yaml(88).unwrap(), @r#"value: ["\x61", new]"#);
}

// Even when parsing the input was permissive, a changed candidate must
// parse strictly and survive verification before the next pass.
fn reject_candidate(input: &str, candidate: &str) -> Error {
    let options = relaxed_options();
    let stream = astral_yaml::parse_with_options(input, options).unwrap();
    stabilize(&stream, options, |_| Ok(replacement(candidate.to_owned()))).unwrap_err()
}

#[test_case::test_case("changed"; "different scalar")]
#[test_case::test_case("--- original\n"; "different framing")]
#[test_case::test_case("original # x\n"; "extra comment")]
fn reject_changed_content(candidate: &str) {
    let error = reject_candidate("original", candidate);
    assert_eq!(error.message, "formatting changed document content");
}

#[test]
fn reject_non_lf_output() {
    let error = reject_candidate("original", "original\r\n");
    assert_eq!(error.message, "formatter introduced a non-LF line ending");
}

#[test]
fn reject_moved_comment() {
    let error = reject_candidate("a: 1 # note\nb: 2\n", "a: 1\nb: 2 # note\n");
    assert_eq!(
        error.message,
        "formatting changed comment ownership or placement"
    );
}

#[test]
fn reject_under_indented_candidate() {
    let error = reject_candidate("a: [\nb]\n", "a: [b\n]\n");
    assert_eq!(error.message, "flow continuation must be indented");
}

#[test]
fn nonconverging_edits() {
    let stream = astral_yaml::parse("x: 1\n").unwrap();
    let error = stabilize(&stream, ParseOptions::default(), |stream| {
        let next = if stream.source() == "x: 1\n" {
            "x:  1\n"
        } else {
            "x: 1\n"
        };
        Ok(replacement(next.to_owned()))
    })
    .unwrap_err();
    assert_eq!(error.message, "formatting did not converge");
}

#[test_case::test_case(" k: |+\n ", "k: |+\n "; "unterminated blank line")]
#[test_case::test_case("- -    k: |-\n \t# hi\n", "- - k: |-\n \t# hi\n"; "unchanged comment column")]
#[test_case::test_case("k:\n   -\n    k: |-\n     x\n\t # note\n", "k:\n  -\n    k: |-\n     x\n\t# note\n"; "comment follows shifted ancestor")]
#[test_case::test_case("-  k: |-\n\t # hi\n", "- k: |-\n\t# hi\n"; "outdented tab after compact mapping")]
#[test_case::test_case("k:\n a: |-\n  x\n\t# note\n", "k:\n  a: |-\n   x\n\t # note\n"; "aligned tab after mapping")]
#[test_case::test_case("k: |+\n  data\n\t\n", "k: |+\n  data\n\t\n"; "tab terminates kept scalar")]
#[test_case::test_case("--- |2+\n\t\n", "--- |2+\n\t\n"; "tab after empty scalar")]
#[test_case::test_case("k:  |+\n  data\n \t# note\n", "k: |+\n  data\n \t# note\n"; "tab before trailing comment")]
#[test_case::test_case("\t# note\n  - &x 1\n", " # note\n  - &x 1\n"; "outdented tab comment")]
#[test_case::test_case("    --- : x\n", "---: x\n"; "bare marker before colon")]
#[test_case::test_case("a:\n    # item\n    - b\n", "a:\n  # item\n  - b\n"; "indented sequence")]
#[test_case::test_case("a:\n# item\n-  b\n", "a:\n# item\n- b\n"; "indentless sequence")]
#[test_case::test_case("# root\n  a:  1\n", "# root\n  a: 1\n"; "root comment")]
#[test_case::test_case("[?  ]\n", "[? ]\n"; "empty explicit key")]
#[test_case::test_case("    key: a\n    --- foo:  b\n", "  key: a\n  --- foo: b\n"; "marker inside a plain key")]
#[test_case::test_case("    a: 1\n  # note\n    b: 2\n", "  a: 1\n # note\n  b: 2\n"; "outdented comment between keys")]
#[test_case::test_case("    é: 1\n    b: 2", "  é: 1\n  b: 2\n"; "keep ASCII prefix for encoding detection")]
#[test_case::test_case(" é", "  é\n"; "non-ASCII root scalar")]
#[test_case::test_case("  ---", "  ---\n"; "indented start marker")]
#[test_case::test_case("  ...", "  ...\n"; "indented end marker")]
#[test_case::test_case("  a: |2\n    content\n   # c\n", "a: |2\n  content\n # c\n"; "trailing comment")]
fn preserves_syntax(input: &str, expected: &str) {
    assert_eq!(
        format_stream(&astral_yaml::parse(input).unwrap(), 88)
            .unwrap()
            .text,
        expected
    );
}

#[test]
fn count_unicode_characters_in_keys() {
    let key = "é".repeat(700);
    let input = format!("[{key},b]: c\n");
    let stream = astral_yaml::parse(&input).unwrap();
    assert_eq!(
        format_stream(&stream, 88).unwrap().text,
        format!("[{key}, b]: c\n")
    );
}

#[test_case::test_case("[a,b]\n"; "suffix exceeds limit")]
#[test_case::test_case("a"; "insertion exceeds limit")]
fn document_limits(input: &str) {
    let options = ParseOptions {
        max_input_bytes: input.len(),
        ..Default::default()
    };
    let document = crate::syntax::DocumentSyntax::parse_with_options(input, options).unwrap();
    assert_eq!(
        document.formatted_yaml(88).unwrap_err().message,
        "emitted YAML exceeds input byte limit"
    );
}

#[test]
fn quoted_continuation_uses_the_innermost_flow_indent() {
    let stream = astral_yaml::parse_with_options("k: {v: ['a\nb']}\n", relaxed_options()).unwrap();
    insta::assert_snapshot!(format_stream(&stream, 88).unwrap().text, @"
    k: {
        v: [
          'a
            b'
        ]
      }
    ");
}

#[test]
fn flow_comment_remains_detached() {
    let stream = astral_yaml::parse("items: [\n  # note\n\n  a, b]\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 20).unwrap().text, @"
    items: [
        # note

        a,
        b
      ]
    ");
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test]
fn flow_mapping_keys_can_wrap() {
    let stream = astral_yaml::parse("{[abc,def]: value}\n").unwrap();
    insta::assert_snapshot!(format_stream(&stream, 10).unwrap().text, @"
    {
      [
        abc,
        def
      ]: value
    }
    ");
}

fn replacement(output: String) -> Formatted<'static> {
    Formatted {
        text: Cow::Owned(output),
        first_layout_edit: None,
    }
}

#[test]
fn unchanged_relaxed_source_is_not_a_successful_fix() {
    let stream = astral_yaml::parse_with_options("a: [\nb]\n", relaxed_options()).unwrap();
    let error = stabilize(&stream, ParseOptions::default(), |input| {
        Ok(Formatted {
            text: Cow::Borrowed(input.source()),
            first_layout_edit: None,
        })
    })
    .unwrap_err();
    assert_eq!(error.message, "formatter did not repair flow indentation");
}
