use std::fs;
use std::path::PathBuf;
use std::process::Command;
use tempfile::TempDir;

/// A working directory shared by all yamlchk invocations in a test.
struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
        }
    }

    fn input(contents: impl AsRef<[u8]>) -> Self {
        let fixture = Self::new();
        fixture.write("input", contents);
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn text(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    #[track_caller]
    fn run(&self, args: &[&str], status: i32) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_yamlchk"))
            .current_dir(self.dir.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(status),
            "yamlchk {args:?}: {output:?}"
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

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
    fixture.run(&["--output-format", "unknown", "input"], 2);
}

#[test]
fn pretty_end_of_input() {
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
fn pretty_end_of_input_after_blank_lines() {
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

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn under_indented_quoted_scalar() {
    let fixture = Fixture::input("key: 'first\nsecond'\n");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input:2:1: YC002 flow continuation must be indented (flow-indentation)");
}

#[test]
fn invalid_syntax_after_relaxed_indentation() {
    let fixture = Fixture::input("key: [\na,\n}\n");
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input:3:1: expected ',' or ']'");
}

#[test]
fn invalid_encoding() {
    let fixture = Fixture::input([0xff]);
    insta::assert_snapshot!(fixture.run(&["input"], 1), @"input: invalid UTF-8 at bytes 0..1 (line 1, column 1)");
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
fn discovery() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path(".git")).unwrap();
    fixture.write(".gitignore", "ignored.yaml\n");
    fixture.write("ignored.yaml", "&unused x\n");
    fixture.write("other", "&other x\n");
    fixture.write(".github/workflows/test.yml", "&workflow x\n");
    let output = fixture.run(&[".", ".github/workflows/test.yml"], 1);
    insta::assert_snapshot!(output.replace('\\', "/"), @"./.github/workflows/test.yml:1:1: YC004 unused anchor &workflow (unused-anchor)");
    insta::assert_snapshot!(fixture.run(&["other", "ignored.yaml", "missing"], 2), @"
    ignored.yaml:1:1: YC004 unused anchor &unused (unused-anchor)
    other:1:1: YC004 unused anchor &other (unused-anchor)
    ");
    fixture.run(&[], 2);
    fixture.run(&["--line-length", "0", "."], 2);

    fixture.write("-/test.yaml", "&unused x\n");
    fixture.run(&["--", "-"], 1);
}

#[cfg(unix)]
#[test]
fn directory_symlinks_are_rejected_with_or_without_a_trailing_slash() {
    let fixture = Fixture::new();
    fixture.write("target/test.yaml", "&unused x\n");
    std::os::unix::fs::symlink("target", fixture.path("link")).unwrap();
    fixture.run(&["link"], 2);
    fixture.run(&["link/"], 2);
    fixture.run(&["link/."], 2);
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
