use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn run(dir: &TempDir, args: &[&str], status: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_yamlchk"))
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    String::from_utf8(output.stdout).unwrap().replace('\\', "/")
}

#[test]
fn output_formats() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("input"), "%YAML 1.3\n---\né: &x abcdef\n").unwrap();
    assert_eq!(
        run(&dir, &["--output-format", "terse", "input"], 1),
        run(&dir, &["input"], 1),
    );
    insta::assert_snapshot!(run(&dir, &["--output-format", "pretty", "--line-length", "10", "input"], 1), @"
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
    run(&dir, &["--output-format", "unknown", "input"], 2);
}

#[test]
fn pretty_end_of_input() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("input"), "[\n").unwrap();
    insta::assert_snapshot!(run(&dir, &["--output-format", "pretty", "input"], 1), @"
    error: unterminated flow sequence
     --> input:1:2
      |
    1 | [
      |  ^ end of input
    ");
    insta::assert_snapshot!(run(&dir, &["input"], 1), @"input:2:1: unterminated flow sequence");
}

#[test]
fn pretty_end_of_input_after_blank_lines() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("input"),
        "# config\nitems: [\n  a,\n  é,\n\n  ",
    )
    .unwrap();
    insta::assert_snapshot!(run(&dir, &["--output-format", "pretty", "input"], 1), @"
    error: unterminated flow sequence
     --> input:4:5
      |
    2 | items: [
    3 |   a,
    4 |   é,
      |     ^ end of input
    ");
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn under_indented_quoted_scalar() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("input"), "key: 'first\nsecond'\n").unwrap();
    insta::assert_snapshot!(run(&dir, &["input"], 1), @"input:2:1: YC002 flow continuation must be indented (flow-indentation)");
}

#[test]
fn invalid_syntax_after_relaxed_indentation() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("input"), "key: [\na,\n}\n").unwrap();
    insta::assert_snapshot!(run(&dir, &["input"], 1), @"input:3:1: expected ',' or ']'");
}

#[test]
fn invalid_encoding() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("input"), [0xff]).unwrap();
    insta::assert_snapshot!(run(&dir, &["input"], 1), @"input: invalid UTF-8 at bytes 0..1 (line 1, column 1)");
}

#[test]
fn mixed_line_endings() {
    let dir = TempDir::new().unwrap();
    let input = "a: 1\né: 2\r\nb: &x 3\r";
    let path = dir.path().join("input");
    fs::write(&path, input).unwrap();
    insta::assert_snapshot!(run(&dir, &["input"], 1), @"
    input:2:5: YC001 expected LF line endings (lineendings)
    input:3:4: YC004 unused anchor &x (unused-anchor)
    ");
    insta::assert_snapshot!(run(&dir, &["--output-format", "pretty", "input"], 1), @"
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
    assert_eq!(fs::read_to_string(path).unwrap(), input);
}

#[test]
fn discovery() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(root.join(".gitignore"), "ignored.yaml\n").unwrap();
    fs::write(root.join("ignored.yaml"), "&unused x\n").unwrap();
    fs::write(root.join("other"), "&other x\n").unwrap();
    fs::write(root.join(".github/workflows/test.yml"), "&workflow x\n").unwrap();
    insta::assert_snapshot!(run(&dir, &[".", ".github/workflows/test.yml"], 1), @"./.github/workflows/test.yml:1:1: YC004 unused anchor &workflow (unused-anchor)");
    insta::assert_snapshot!(run(&dir, &["other", "ignored.yaml", "missing"], 2), @"
    ignored.yaml:1:1: YC004 unused anchor &unused (unused-anchor)
    other:1:1: YC004 unused anchor &other (unused-anchor)
    ");
    run(&dir, &[], 2);
    run(&dir, &["--line-length", "0", "."], 2);
}

#[test]
fn findings() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("input"),
        "%YAML 1.3\n---\n- &x first\n- &x last\n- *x\n- ééééééééé\n",
    )
    .unwrap();
    insta::assert_snapshot!(run(&dir, &["--line-length", "10", "input"], 1), @"
    input:1:1: YC003 higher YAML minor version processed as YAML 1.2 (compatibility)
    input:3:3: YC004 unused anchor &x (unused-anchor)
    input:6:11: YC005 line exceeds 10 columns (line-length)
    ");
    fs::write(dir.path().join("input"), "[\n").unwrap();
    run(&dir, &["input"], 1);
    fs::write(dir.path().join("input"), "ok\n").unwrap();
    run(&dir, &["input"], 0);
}
