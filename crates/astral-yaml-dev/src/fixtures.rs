//! Pinned YAML Test Suite and real-world inputs shared by the workspace tests.

use std::fs;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct Fixture {
    pub file: String,
    pub valid_yaml_1_2: Option<bool>,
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/real-world")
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
    source
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', line_break)
}

/// The event fixtures that repeat a key under the core schema.
/// 2JQS repeats an empty key and X38W aliases its first sequence key.
pub const DUPLICATE_KEYS: [&str; 2] = ["2JQS", "X38W"];

/// Return the YAML Test Suite inputs in path order.
///
/// # Panics
/// Panics if the checked-in suite is missing or incomplete.
#[must_use]
pub fn yaml_test_suite() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/yaml-test-suite");
    let mut directories = vec![root];
    let mut inputs = Vec::new();

    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();

            if path.is_dir() {
                directories.push(path);
            } else if path.file_name().is_some_and(|name| name == "in.yaml") {
                inputs.push(path);
            }
        }
    }

    inputs.sort();
    assert_eq!(inputs.len(), 402);
    inputs
}
