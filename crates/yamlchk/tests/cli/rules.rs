//! Rule diagnostics for inputs that parse, including recoverable flow indentation.

use super::Fixture;

#[test]
fn output_formats() {
    let fixture = Fixture::input("%YAML 1.3\n---\né: &x abcdef\n");
    assert_eq!(
        fixture.run(&["--output-format", "terse", "input"], 1),
        fixture.run(&["input"], 1),
    );
    insta::assert_snapshot!(fixture.run(&["--output-format", "pretty", "--line-length", "10", "input"], 1), @"
    warning[YC003]: higher YAML minor version processed as YAML 1.2 (compatibility)
     --> input:1:1
      |
    1 | %YAML 1.3
      | ^^^^^^^^^
    2 | ---
    3 | é: &x abcdef
      |
    error[YC004]: unused anchor &x (unused-anchor)
     --> input:3:4
      |
    1 | %YAML 1.3
    2 | ---
    3 | é: &x abcdef
      |    ^^
    error[YC005]: line exceeds 10 columns (line-length)
     --> input:3:11
      |
    1 | %YAML 1.3
    2 | ---
    3 | é: &x abcdef
      |           ^^
    ");
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn under_indented_quoted_scalar() {
    let fixture = Fixture::input("key: 'first\nsecond'\n");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @r"
    input:2:1: YC002 flow continuation must be indented (flow-indentation)
    --- input
    +++ input
    @@ -1,2 +1,2 @@
     key: 'first
    -second'
    +  second'
    ");
}

#[test]
fn mixed_line_endings() {
    let input = "a: 1\né: 2\r\nb: &x 3\r";
    let fixture = Fixture::input(input);
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"
    input:2:5: YC001 expected LF line endings (lineendings)
    input:3:4: YC004 unused anchor &x (unused-anchor)
    ");
    insta::assert_snapshot!(fixture.run(&["--output-format", "pretty", "input"], 1), @"
    error[YC001]: expected LF line endings (lineendings)
     --> input:2:5
      |
    1 | a: 1
    2 | é: 2
      |     ^
    3 | b: &x 3
      |
    error[YC004]: unused anchor &x (unused-anchor)
     --> input:3:4
      |
    1 | a: 1
    2 | é: 2
    3 | b: &x 3
      |    ^^
    ");
    assert_eq!(fixture.text("input"), input);
}

#[test]
fn findings() {
    let fixture = Fixture::input("%YAML 1.3\n---\n- &x first\n- &x last\n- *x\n- ééééééééé\n");
    insta::assert_snapshot!(fixture.run(&["--line-length", "10", "input"], 1), @"
    input:1:1: YC003 higher YAML minor version processed as YAML 1.2 (compatibility)
    input:3:3: YC004 unused anchor &x (unused-anchor)
    input:6:11: YC005 line exceeds 10 columns (line-length)
    ");
}

#[test]
fn clean_file() {
    assert_eq!(Fixture::input("ok\n").run(&["input"], 0), "");
}

#[test]
fn duplicate_keys() {
    let fixture = Fixture::input("{1: a, 01: b, '1': c}\n---\nx: a\nx: b\n");
    insta::assert_snapshot!(fixture.run(&["--output-format", "pretty", "input"], 1), @"
    error[YC006]: duplicate mapping key (mapping-keys)
     --> input:1:8
      |
    1 | {1: a, 01: b, '1': c}
      |        ^^
    2 | ---
    3 | x: a
      |
    error[YC006]: duplicate mapping key (mapping-keys)
     --> input:4:1
      |
    2 | ---
    3 | x: a
    4 | x: b
      | ^
    ");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"
    input:1:8: YC006 duplicate mapping key (mapping-keys)
    input:4:1: YC006 duplicate mapping key (mapping-keys)
    ");
}

#[test]
fn flow_repairs_do_not_hide_other_edits() {
    let fixture = Fixture::input("a: [\nb,\nc]\nd:  e\n");
    let output = fixture.run(&["input"], 1);
    let (diagnostics, _) = output.split_once("--- input").unwrap();
    insta::assert_snapshot!(diagnostics, @"
    input:2:1: YC002 flow continuation must be indented (flow-indentation)
    input:3:1: YC002 flow continuation must be indented (flow-indentation)
    input:4:4: YC007 file needs formatting (format)
    ");
}

#[test]
fn check_shows_diff() {
    let input = "key: [ a,b ]\n";
    let fixture = Fixture::input(input);
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"
    input:1:7: YC007 file needs formatting (format)
    --- input
    +++ input
    @@ -1 +1 @@
    -key: [ a,b ]
    +key: [a, b]
    ");
    assert_eq!(fixture.text("input"), input);
}
