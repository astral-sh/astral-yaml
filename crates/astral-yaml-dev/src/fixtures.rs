//! YAML corpora shared by parser, construction, and editing tests.

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Fixture {
    pub file: String,
    pub valid_yaml_1_2: Option<bool>,
    pub serde_error: Option<String>,
}

impl Fixture {
    /// Reads the fixture's unmodified UTF-8 input.
    ///
    /// # Panics
    /// Panics if the fixture cannot be read as UTF-8.
    #[must_use]
    pub fn source(&self) -> String {
        fs::read_to_string(root().join(&self.file)).unwrap()
    }

    #[must_use]
    pub fn valid_syntax(&self) -> bool {
        self.valid_yaml_1_2.unwrap_or(true)
    }
}

#[must_use]
pub fn root() -> PathBuf {
    directory("real-world")
}

fn directory(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

/// Find YAML files in a fixture directory. Pass "." to include every corpus.
///
/// # Panics
/// Panics if a directory cannot be read.
#[must_use]
pub fn yaml_files(corpus: &str) -> Vec<PathBuf> {
    let mut directories = vec![directory(corpus)];
    let mut files = Vec::new();
    while let Some(dir) = directories.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml")
            {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}

/// Inputs from the pinned YAML test suite.
///
/// # Panics
/// Panics if the checkout is incomplete.
#[must_use]
pub fn suite_inputs() -> Vec<PathBuf> {
    let mut files = yaml_files("yaml-test-suite");
    files.retain(|path| path.file_name().is_some_and(|name| name == "in.yaml"));
    assert_eq!(files.len(), 402);
    files
}

/// Loads the checked-in corpus manifest.
///
/// # Panics
/// Panics if the manifest does not match [`Fixture`].
#[must_use]
pub fn manifest() -> Vec<Fixture> {
    serde_json::from_str(include_str!("../../../fixtures/real-world/manifest.json")).unwrap()
}

/// Normalize YAML line breaks before exercising an alternate encoding.
#[must_use]
pub fn with_line_breaks(source: &str, line_break: &str) -> String {
    astral_yaml::normalize_line_endings(source)
        .text
        .replace('\n', line_break)
}
