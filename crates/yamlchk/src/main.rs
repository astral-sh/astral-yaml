mod diagnostic;
mod rules;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use astral_yaml::Source;
use clap::Parser;
use diagnostic::{OutputFormat, report};
use ignore::WalkBuilder;
use rules::{FlowIndentation, LineEndings, Rule};

/// Check YAML 1.2 files.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Maximum number of Unicode characters per line.
    #[arg(long, default_value = "88")]
    line_length: NonZeroUsize,
    /// How to display diagnostics.
    #[arg(long, value_enum, default_value = "terse")]
    output_format: OutputFormat,
    /// Files or directories to check.
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,
}

fn discover(
    path: &Path,
    files: &mut BTreeSet<PathBuf>,
    errors: &mut Vec<String>,
) -> io::Result<()> {
    let metadata = path.symlink_metadata()?;
    if metadata.is_file() {
        files.insert(path.to_owned());
    } else if metadata.is_dir() {
        let walk = WalkBuilder::new(path)
            .hidden(false)
            .ignore(false)
            .filter_entry(|entry| entry.file_name() != ".git")
            .build();
        for entry in walk {
            match entry {
                Err(error) => errors.push(error.to_string()),
                Ok(entry) => {
                    if let Some(error) = entry.error() {
                        errors.push(error.to_string());
                    }
                    if entry.file_type().is_some_and(|kind| kind.is_file())
                        && entry
                            .path()
                            .extension()
                            .is_some_and(|ext| ext == "yaml" || ext == "yml")
                    {
                        files.insert(entry.into_path());
                    }
                }
            }
        }
    } else {
        return Err(io::Error::other("expected a regular file or directory"));
    }
    Ok(())
}

fn check(path: &Path, args: &Args) -> io::Result<bool> {
    let bytes = fs::read(path)?;
    let source = match Source::from_bytes(&bytes) {
        Ok(source) => source,
        Err(error) => {
            args.output_format.decoding_error(path, error);
            return Ok(true);
        }
    };
    let limit = args.line_length.get();
    let mut findings = Vec::new();
    let text = LineEndings.check(source.text(), &mut findings);
    let (stream, indentation) = match rules::parse(&text) {
        Ok(parsed) => parsed,
        Err(error) => {
            args.output_format.syntax_error(path, &text, error);
            return Ok(true);
        }
    };
    if let Some(span) = indentation {
        FlowIndentation.check(span, &mut findings);
    }
    rules::lint(&stream, limit, &mut findings);
    Ok(report(path, &text, args.output_format, findings))
}

fn main() -> ExitCode {
    let args = Args::parse();
    let mut files = BTreeSet::new();
    let mut errors = Vec::new();
    for path in &args.paths {
        if let Err(error) = discover(path, &mut files, &mut errors) {
            errors.push(format!("{}: {error}", path.display()));
        }
    }

    let mut seen = HashSet::new();
    let mut failed = false;
    for path in files {
        let result = path.canonicalize().and_then(|absolute| {
            if seen.insert(absolute) {
                check(&path, &args)
            } else {
                Ok(false)
            }
        });
        match result {
            Ok(findings) => failed |= findings,
            Err(error) => errors.push(format!("{}: {error}", path.display())),
        }
    }
    if !errors.is_empty() {
        errors.sort();
        for error in errors {
            eprintln!("{error}");
        }
        return ExitCode::from(2);
    }
    ExitCode::from(u8::from(failed))
}
