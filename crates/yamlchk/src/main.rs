use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use astral_yaml::{NodeKind, Source, Stream};
use clap::Parser;
use ignore::WalkBuilder;

/// Check YAML 1.2 files.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Maximum number of Unicode characters per line.
    #[arg(long, default_value = "88")]
    line_length: NonZeroUsize,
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

fn lint(stream: &Stream<'_>, findings: &mut Vec<(usize, String)>) {
    for warning in stream.warnings() {
        findings.push((warning.span.start(), warning.kind.to_string()));
    }

    let mut used = vec![false; stream.nodes().len()];
    for node in stream.nodes() {
        if let NodeKind::Alias { target, .. } = node.kind {
            used[target.index()] = true;
        }
    }
    for (node, used) in stream.nodes().iter().zip(used) {
        if let Some(anchor) = &node.anchor
            && !used
        {
            findings.push((
                anchor.span.start(),
                format!("unused anchor &{}", anchor.value),
            ));
        }
    }
}

fn report(path: &Path, text: &str, limit: usize, mut findings: Vec<(usize, String)>) -> bool {
    let mut offset = 0;
    for line in text.split(['\r', '\n']) {
        if let Some((column, _)) = line.char_indices().nth(limit) {
            findings.push((offset + column, format!("line exceeds {limit} columns")));
        }
        offset += line.len() + 1;
    }
    findings.sort();
    let map = astral_yaml::SourceMap::new(text);
    for (offset, message) in &findings {
        let pos = map.position(*offset).unwrap();
        println!("{}:{}:{}: {message}", path.display(), pos.line, pos.column);
    }
    !findings.is_empty()
}

fn check(path: &Path, args: &Args) -> io::Result<bool> {
    let bytes = fs::read(path)?;
    let source = match Source::from_bytes(&bytes) {
        Ok(source) => source,
        Err(error) => {
            println!("{}: {error}", path.display());
            return Ok(true);
        }
    };
    let mut findings = Vec::new();
    match source.parse() {
        Ok(stream) => lint(&stream, &mut findings),
        Err(error) => findings.push((error.location.span.start(), error.message.to_owned())),
    }
    Ok(report(
        path,
        source.text(),
        args.line_length.get(),
        findings,
    ))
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
