use super::Fixture;
use astral_yaml::Encoding;

#[test]
fn fix_line_endings_only() {
    let input = "text: |+\r\n  é\r\r\nescaped: \"\\r\"\n";
    let fixture = Fixture::input(input);
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input:1:9: YC001 expected LF line endings (lineendings)");
    fixture.run(&["--fix", "input"], 0);
    assert_eq!(fixture.text("input"), "text: |+\n  é\n\nescaped: \"\\r\"\n");
    fixture.run(&["input"], 0);
}

// https://yaml.org/spec/1.2.2/#73-flow-scalar-styles
// https://yaml.org/spec/1.2.2/#74-flow-collection-styles
#[test_case::test_case("key: [\r\na,\r{b: c}\n]\n", "key: [a, {b: c}]\n"; "nested collections")]
#[test_case::test_case("outer:\n  key: [a\n  ]\n", "outer:\n  key: [a]\n"; "closing delimiter")]
#[test_case::test_case("key: \"a\\\r\nb\"\n", "key: \"a\\\n  b\"\n"; "escaped break")]
#[test_case::test_case("key: 'a\n\t\n\t b'\n", "key: 'a\n\n  b'\n"; "tabs and blank line")]
#[test_case::test_case(
    "outer:\n  key: ['a\nb'\n, {c:\nd\n}\n]\n",
    "outer:\n  key: [\n      'a\n        b',\n      {c: d}\n    ]\n";
    "quoted scalar inside a collection"
)]
fn fix_flow_indentation(input: &str, expected: &str) {
    let fixture = Fixture::input(input);
    assert!(fixture.run(&["input"], 1).contains("YC002"));
    fixture.run(&["--fix", "input"], 0);
    assert_eq!(fixture.text("input"), expected);
    fixture.run(&["input"], 0);
}

#[test]
fn output_errors_allow_later_fixes() {
    let fixture = Fixture::input("[a,b]");
    fixture.write("bad", "[");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = fixture
        .command(&["--fix", "bad", "input"])
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(fixture.text("input"), "[a, b]\n");
}

#[test]
fn fix_reports_remaining_findings() {
    let fixture = Fixture::input(
        "x: [abc,def]\nx: https://example.com\n# long comment\ny: |\n  long content\n",
    );
    insta::assert_snapshot!(fixture.run(&["--fix", "--line-length", "10", "input"], 1), @"
    input:5:1: YC006 duplicate mapping key (mapping-keys)
    input:5:11: YC005 line exceeds 10 columns (line-length)
    input:6:11: YC005 line exceeds 10 columns (line-length)
    input:8:11: YC005 line exceeds 10 columns (line-length)
    ");
}

#[test_case::test_case(Encoding::Utf16Be, "\u{feff}", "\r\n")]
#[test_case::test_case(Encoding::Utf16Le, "\u{feff}", "\r\n")]
#[test_case::test_case(Encoding::Utf32Be, "", "\r")]
#[test_case::test_case(Encoding::Utf32Le, "", "\r")]
fn fix_preserves_encoding(encoding: Encoding, bom: &str, newline: &str) {
    let input = format!("{bom}[é,🦀]{newline}");
    let fixture = Fixture::input(encoding.encode(&input));
    fixture.run(&["--fix", "input"], 0);
    let expected = format!("{bom}[é, 🦀]\n");
    assert_eq!(fixture.bytes("input"), encoding.encode(&expected).as_ref());
}

#[cfg(unix)]
#[test]
fn permissions_and_symlinks() {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::input("ok");
    let path = fixture.path("input");
    symlink(&path, fixture.path("link.yml")).unwrap();
    fixture.run(&["--fix", "."], 0);
    assert_eq!(fixture.text("input"), "ok");

    // The group can write even though the owner only has read access.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o464)).unwrap();
    if fs::File::options().write(true).open(&path).is_err() {
        fixture.run(&["--fix", "input"], 2);
        assert_eq!(fixture.text("input"), "ok");
    }

    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    fixture.run(&["--fix", "input"], 0);
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o640);
}

#[test]
fn pretty_after_fix() {
    let fixture = Fixture::input("x: [abc,def]\r\nx:  1\r");
    insta::assert_snapshot!(fixture.run(&["--fix", "--line-length", "10", "--output-format", "pretty", "input"], 1), @"
    error[YC006]: duplicate mapping key (mapping-keys)
     --> input:5:1
      |
    3 |     def
    4 |   ]
    5 | x: 1
      | ^
    ");
}

#[test]
fn combined_fixes_reach_a_fixed_point() {
    let fixture = Fixture::input("x: [ abc,def ]\r\n");
    let check = ["--line-length", "10", "input"];
    let fix = ["--fix", "--line-length", "10", "input"];
    insta::assert_snapshot!(fixture.run(&check, 1), @"
    input:1:5: YC007 file needs formatting (format)
    input:1:11: YC005 line exceeds 10 columns (line-length)
    input:1:15: YC001 expected LF line endings (lineendings)
    --- input
    +++ input
    @@ -1 +1,4 @@
    -x: [ abc,def ]
    +x: [
    +    abc,
    +    def
    +  ]
    ");
    fixture.run(&fix, 0);
    fixture.run(&check, 0);
    let fixed = fixture.bytes("input");
    let path = fixture.path("input");
    let modified = path.metadata().unwrap().modified().unwrap();
    fixture.run(&fix, 0);
    assert_eq!(fixture.bytes("input"), fixed);
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
}

#[test]
fn failed_verification_preserves_input_and_independent_findings() {
    // Exhaust the comment index's line budget while verifying a spacing edit.
    let input = format!("k:  &unused 1\r\n# note\n{}", "\n".repeat(1_000_000));
    let fixture = Fixture::input(&input);
    insta::assert_snapshot!(fixture.run(&["--fix", "input"], 2), @"
    input:1:5: YC004 unused anchor &unused (unused-anchor)
    input:1:14: YC001 expected LF line endings (lineendings)
    ");
    assert_eq!(fixture.text("input"), input);
}
