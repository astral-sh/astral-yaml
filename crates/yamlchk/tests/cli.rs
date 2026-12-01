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
fn discovery() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::create_dir(root.join(".git")).unwrap();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(root.join(".gitignore"), "ignored.yaml\n").unwrap();
    fs::write(root.join("ignored.yaml"), "&unused x\n").unwrap();
    fs::write(root.join("other"), "&other x\n").unwrap();
    fs::write(root.join(".github/workflows/test.yml"), "&workflow x\n").unwrap();
    insta::assert_snapshot!(run(&dir, &[".", ".github/workflows/test.yml"], 1), @"./.github/workflows/test.yml:1:1: unused anchor &workflow");
    insta::assert_snapshot!(run(&dir, &["other", "ignored.yaml", "missing"], 2), @"
    ignored.yaml:1:1: unused anchor &unused
    other:1:1: unused anchor &other
    ");
    run(&dir, &[], 2);
    run(&dir, &["--line-length", "0", "."], 2);
}

#[test]
fn findings() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("input"),
        "%YAML 1.3\r\n---\r\n- &x first\r\n- &x last\r\n- *x\r\n- ééééééééé\r\n",
    )
    .unwrap();
    insta::assert_snapshot!(run(&dir, &["--line-length", "10", "input"], 1), @"
    input:1:1: higher YAML minor version processed as YAML 1.2
    input:3:3: unused anchor &x
    input:6:11: line exceeds 10 columns
    ");
    fs::write(dir.path().join("input"), "[\n").unwrap();
    run(&dir, &["input"], 1);
    fs::write(dir.path().join("input"), "ok\n").unwrap();
    run(&dir, &["input"], 0);
}
