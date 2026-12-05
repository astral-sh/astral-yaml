//! Decoding or parsing failures stop checks on that file before any rule runs.
//! Diagnostics have no rule ID, even if the parser encountered under-indented flow lines.

use super::Fixture;

#[test]
fn parse_error_at_end_of_input() {
    let fixture = Fixture::input("[\n");
    insta::assert_snapshot!(fixture.run(&["--output-format", "pretty", "input"], 1), @"
    error: unterminated flow sequence
     --> input:1:2
      |
    1 | [
      |  ^ end of input
    ");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input:2:1: unterminated flow sequence");
}

#[test]
fn parse_error_after_trailing_blank_lines() {
    let fixture = Fixture::input("# config\nitems: [\n  a,\n  é,\n\n  ");
    insta::assert_snapshot!(fixture.run(&["--output-format", "pretty", "input"], 1), @"
    error: unterminated flow sequence
     --> input:4:5
      |
    2 | items: [
    3 |   a,
    4 |   é,
      |     ^ end of input
    ");
}

#[test]
fn parse_failure_suppresses_flow_indentation_findings() {
    let fixture = Fixture::input("key: [\na,\n}\n");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input:3:1: expected ',' or ']'");
}

#[test]
fn invalid_utf8() {
    let fixture = Fixture::input([0xff]);
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input: invalid UTF-8 at bytes 0..1 (line 1, column 1)");
}

#[test]
fn fix_preserves_crlf_on_parse_failure() {
    let fixture = Fixture::input("[\r\n");
    insta::assert_snapshot!(fixture.run(&["--fix", "input"], 1), @"input:2:1: unterminated flow sequence");
    assert_eq!(fixture.bytes("input"), b"[\r\n");
}

#[test_case::test_case("key: [\r\na,\n}\n"; "malformed collection")]
#[test_case::test_case("key: [first\nsecond]\n"; "plain scalar continuation")]
fn syntax_errors_prevent_fixes(input: &str) {
    let fixture = Fixture::input(input);
    let error = fixture.run(&["--fix", "input"], 1);
    assert!(!error.contains("YC"));
    assert_eq!(fixture.text("input"), input);
}

#[test]
fn parse_failure_does_not_prevent_fixes_in_other_files() {
    let fixture = Fixture::new();
    fixture.write("good.yml", "key: [ a,b ]");
    fixture.write("bad.yaml", "[");
    fixture.run(&["--fix", "."], 1);
    assert_eq!(fixture.text("bad.yaml"), "[");
    assert_eq!(fixture.text("good.yml"), "key: [a, b]\n");
}
