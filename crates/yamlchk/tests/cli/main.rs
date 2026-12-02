mod fix;
mod input_errors;
mod rules;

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

    fn bytes(&self, name: &str) -> Vec<u8> {
        fs::read(self.path(name)).unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_yamlchk"));
        command.current_dir(self.dir.path()).args(args);
        command
    }

    #[track_caller]
    fn run(&self, args: &[&str], status: i32) -> String {
        let output = self.command(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(status),
            "yamlchk {args:?}: {output:?}"
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

#[test]
fn invalid_arguments() {
    let fixture = Fixture::input("ok\n");
    fixture.run(&[], 2);
    fixture.run(&["--line-length", "0", "."], 2);
    fixture.run(&["--output-format", "unknown", "input"], 2);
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
