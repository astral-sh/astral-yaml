use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use astral_yaml_dev::{events, fixtures, validate_spans};

static SUITE: LazyLock<Vec<(PathBuf, String)>> = LazyLock::new(|| {
    fixtures::yaml_test_suite()
        .into_iter()
        .map(|path| {
            let source = fs::read_to_string(&path).unwrap();
            (path, source)
        })
        .collect()
});

// The upstream corpus supplies the expected events and rejections.
// https://github.com/yaml/yaml-test-suite/tree/6ad3d2c62885d82fc349026c136ef560838fdf3d
// https://yaml.org/spec/1.2.2/#rule-l-yaml-stream
#[test]
fn official_yaml_test_suite() {
    let mut invalid = 0;
    let mut duplicate_keys = Vec::new();

    for (path, source) in SUITE.iter() {
        let directory = path.parent().unwrap();
        let case = directory.file_name().unwrap().to_str().unwrap();
        let duplicate = fixtures::DUPLICATE_KEYS.contains(&case);
        let expected = if directory.join("error").exists() {
            invalid += 1;
            None
        } else if duplicate {
            // The suite records syntax events even when keys compare equal.
            // https://yaml.org/spec/1.2.2/#3213-node-comparison
            duplicate_keys.push(case);
            None
        } else {
            Some(fs::read_to_string(directory.join("test.event")).unwrap())
        };

        // https://yaml.org/spec/1.2.2/#54-line-break-characters
        let cr = fixtures::with_line_breaks(source, "\r");
        let mut crlf = fixtures::with_line_breaks(source, "\r\n");
        if !crlf.starts_with('\u{feff}') {
            crlf.insert(0, '\u{feff}');
        }

        for (name, input) in [("original", source), ("CR", &cr), ("BOM and CRLF", &crlf)] {
            if name != "original" && input == source {
                continue;
            }
            let label = format!("{} ({name})", path.display());
            let parsed = astral_yaml::parse(input);
            if let Some(expected) = &expected {
                let stream = parsed.unwrap_or_else(|error| panic!("{label}: {error}"));
                validate_spans(&stream).unwrap_or_else(|error| panic!("{label}: {error}"));
                assert_eq!(&events(&stream), expected, "{label}");
            } else {
                let error = parsed.expect_err(&label);
                assert!(error.location.span.slice(input).is_some(), "{label}");
                if duplicate {
                    assert_eq!(error.message, "duplicate mapping key", "{label}");
                }
            }
        }
    }

    assert_eq!(invalid, 94);
    assert_eq!(duplicate_keys, fixtures::DUPLICATE_KEYS);
}

// The plain-scalar regressions exercise colons and flow collection indicators.
// https://yaml.org/spec/1.2.2/#733-plain-style
#[test]
fn fuzz_regressions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/regressions");

    for entry in fs::read_dir(root).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "yaml") {
            let source = fs::read_to_string(&path).unwrap();
            let error =
                astral_yaml::parse(&source).expect_err("malformed regression must be rejected");
            assert!(
                error.location.span.slice(&source).is_some(),
                "{}",
                path.display()
            );
        }
    }
}

#[test]
fn every_corpus_prefix_has_valid_spans() {
    // Full inputs already have their spans checked against the official suite.
    let mut seen: HashSet<_> = SUITE.iter().map(|(_, source)| source.as_str()).collect();
    for (path, source) in SUITE.iter() {
        for (end, _) in source.char_indices() {
            let prefix = &source[..end];
            if !seen.insert(prefix) {
                continue;
            }

            match astral_yaml::parse(prefix) {
                Ok(stream) => {
                    validate_spans(&stream).unwrap_or_else(|error| {
                        panic!("{} truncated at {end}: {error}", path.display())
                    });
                }
                Err(error) => assert!(
                    error.location.span.slice(prefix).is_some(),
                    "{} truncated at {end}: {error}",
                    path.display()
                ),
            }
        }
    }
}

// https://yaml.org/spec/1.2.2/#56-miscellaneous-characters
// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test]
fn events_preserve_escaped_controls_and_opaque_tag_bytes() {
    let stream = astral_yaml::parse("!<tag:example,%FF> \"\\0\\b\\t\\r\\n\\\\\"").unwrap();
    assert!(events(&stream).contains("=VAL <tag:example,%FF> \"\\0\\b\\t\\r\\n\\\\\n"));
}
