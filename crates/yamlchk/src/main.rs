mod diagnostic;
mod rules;
mod write;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use astral_yaml::{ParseOptions, Source};
use clap::Parser;
use diagnostic::{OutputFormat, report};
use ignore::WalkBuilder;

/// Check YAML 1.2 files.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Apply verified formatting edits in place.
    #[arg(long)]
    fix: bool,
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
    // A trailing slash or "/." would make the OS follow a directory symlink.
    let metadata = path.components().as_path().symlink_metadata()?;
    if metadata.is_file() {
        files.insert(path.to_owned());
    } else if metadata.is_dir() {
        // WalkBuilder treats a bare "-" as stdin.
        let root = if path == Path::new("-") {
            Path::new("./-")
        } else {
            path
        };
        let walk = WalkBuilder::new(root)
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

// The extra byte lets the caller distinguish an exact fit from oversized input.
fn read_limited(reader: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn check(path: &Path, args: &Args) -> io::Result<bool> {
    let options = ParseOptions {
        allow_under_indented_flow_nodes: true,
        ..ParseOptions::default()
    };
    let bytes = read_limited(fs::File::open(path)?, options.max_input_bytes)?;
    let source = match Source::from_bytes(&bytes) {
        Ok(source) => source,
        Err(error) => {
            args.output_format.decoding_error(path, error)?;
            return Ok(true);
        }
    };
    let limit = args.line_length.get();
    let normalized = astral_yaml::normalize_line_endings(source.text());
    let stream = match astral_yaml::parse_with_options(&normalized.text, options) {
        Ok(parsed) => parsed,
        Err(error) => {
            args.output_format
                .syntax_error(path, &normalized.text, error)?;
            return Ok(true);
        }
    };
    let diagnose = |input: &astral_yaml::Stream<'_>, first_cr, first_edit| {
        let findings = rules::lint(input, limit, first_cr, first_edit);
        report(path, input.source(), args.output_format, findings)
    };

    let layout = match astral_yaml_serde::edit::format_stream(&stream, limit) {
        Ok(layout) => layout,
        Err(error) => {
            diagnose(&stream, normalized.first_cr, None)?;
            return Err(io::Error::other(error));
        }
    };
    let changed = layout.text != stream.source();
    if args.fix && (changed || normalized.first_cr.is_some()) {
        // A line-ending fix alone leaves all normalized offsets intact.
        let fixed = if changed {
            astral_yaml::parse(&layout.text).map_err(io::Error::other)?
        } else {
            stream
        };
        write::replace(path, &source, fixed.source())?;
        return diagnose(&fixed, None, None);
    }
    let failed = diagnose(&stream, normalized.first_cr, layout.first_layout_edit)?;
    if changed {
        let name = path.to_string_lossy();
        let diff = similar::TextDiff::from_lines(normalized.text.as_ref(), layout.text.as_ref());
        write!(io::stdout(), "{}", diff.unified_diff().header(&name, &name))?;
    }
    Ok(failed)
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
        let mut stderr = io::stderr().lock();
        for error in errors {
            if writeln!(stderr, "{error}").is_err() {
                break;
            }
        }
        return ExitCode::from(2);
    }
    ExitCode::from(u8::from(failed))
}

#[test]
fn oversized_input_stops_after_the_first_excess_byte() {
    assert_eq!(read_limited(&b"abcdef"[..], 3).unwrap(), b"abcd");
}
