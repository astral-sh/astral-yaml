use std::fs;
use std::path::Path;

use astral_yaml_dev::{events, fixtures, validate_spans};
use test_case::test_case;

// The upstream corpus supplies the expected events and rejections.
// https://github.com/yaml/yaml-test-suite/tree/6ad3d2c62885d82fc349026c136ef560838fdf3d
// https://yaml.org/spec/1.2.2/#rule-l-yaml-stream
// https://yaml.org/spec/1.2.2/#54-line-break-characters
#[test_case(None, false; "original")]
#[test_case(Some("\r"), false; "carriage returns")]
#[test_case(Some("\r\n"), true; "byte order mark and CRLF")]
fn official_yaml_test_suite(line_break: Option<&str>, bom: bool) {
    let mut valid = 0;
    let mut invalid = 0;
    let mut duplicate_keys = Vec::new();

    for path in fixtures::yaml_test_suite() {
        let directory = path.parent().unwrap();
        let mut source = fs::read_to_string(&path).unwrap();
        if let Some(line_break) = line_break {
            source = fixtures::with_line_breaks(&source, line_break);
        }
        if bom && !source.starts_with('\u{feff}') {
            source.insert(0, '\u{feff}');
        }

        if directory.join("error").exists() {
            let error = astral_yaml::parse(&source)
                .expect_err(&format!("{} must be rejected", path.display()));
            assert!(
                error.location.span.slice(&source).is_some(),
                "{}",
                path.display()
            );
            invalid += 1;
            continue;
        }

        let stream = match astral_yaml::parse(&source) {
            Ok(stream) => stream,
            // The suite records syntax events even when keys compare equal.
            // https://yaml.org/spec/1.2.2/#3213-node-comparison
            Err(error) if error.message == "duplicate mapping key" => {
                let case = directory.file_name().unwrap().to_str().unwrap();
                duplicate_keys.push(case.to_owned());
                continue;
            }
            Err(error) => panic!("{}: {error}", path.display()),
        };
        validate_spans(&stream).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let expected = fs::read_to_string(directory.join("test.event")).unwrap();
        assert_eq!(events(&stream), expected, "{}", path.display());
        valid += 1;
    }

    assert_eq!((valid, invalid), (306, 94));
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
    for path in fixtures::yaml_test_suite() {
        let source = fs::read_to_string(&path).unwrap();

        for end in source
            .char_indices()
            .map(|(index, _)| index)
            .chain([source.len()])
        {
            let prefix = &source[..end];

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
