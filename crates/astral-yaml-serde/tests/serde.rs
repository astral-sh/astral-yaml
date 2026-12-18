use astral_yaml::{Budget, Encoding, ParseOptions};
use astral_yaml_dev::diagnostic_snapshot;
use test_case::test_case;

mod support;

use astral_yaml_serde::{
    Commented, ErrorKind, Value, documents, documents_with_options, from_document_with_work_budget,
    from_str, from_str_with_options, from_stream, from_stream_with_work_budget, to_string,
};
use serde::de;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write;
use support::from_tag;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Configuration<'a> {
    name: &'a str,
    enabled: bool,
    count: u64,
    rate: f64,
    args: Vec<String>,
    optional: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
enum Kind {
    Unit,
    Newtype(String),
    Tuple(u8, bool),
    Struct { value: i32 },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Wrapper(u32);

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Pair(i16, String);

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Unit;

fn roundtrip<T>(value: &T) -> String
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq + fmt::Debug,
{
    let yaml = to_string(value).unwrap();
    assert_eq!(&from_str::<T>(&yaml).unwrap(), value, "{yaml:?}");
    yaml
}

// The explicit cases use tag shorthands, a verbatim tag and the non-specific `!`.
// https://yaml.org/spec/1.2.2/#691-node-tags
#[test_case("42", "42")]
#[test_case("true", "true")]
#[test_case("1.5", "1.5")]
#[test_case("null", "null")]
#[test_case("!!str '42'", "42")]
#[test_case("!!str false", "false")]
#[test_case("! null", "null")]
#[test_case("!<tag:yaml.org,2002:str> 42", "42")]
#[test_case("%TAG !c! tag:yaml.org,2002:\n--- !c!str 42", "42")]
fn untagged_scalars_deserialize_as_text(source: &str, expected: &str) {
    assert_eq!(from_str::<String>(source).unwrap(), expected);
    assert_eq!(from_str::<&str>(source).unwrap(), expected);
}

#[test_case("[]")]
#[test_case("{}")]
#[test_case("!!int '42'")]
#[test_case("!Local x")]
fn non_string_tags_reject_text_destinations(source: &str) {
    assert!(from_str::<String>(source).is_err(), "{source}");
    assert!(from_str::<&str>(source).is_err(), "{source}");
}

#[test]
fn derived_types() {
    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    let source = "name: astral\nenabled: TRUE\ncount: 0xff\nrate: 1.5\nargs: [one, 'two', \"three\\nfour\"]\noptional: null\n";
    let config: Configuration<'_> = from_str(source).unwrap();
    assert_eq!(
        config,
        Configuration {
            name: "astral",
            enabled: true,
            count: 255,
            rate: 1.5,
            args: vec!["one".into(), "two".into(), "three\nfour".into()],
            optional: None
        }
    );
    assert!(std::ptr::eq(config.name.as_ptr(), source[6..].as_ptr()));

    let yaml = to_string(&config).unwrap();
    assert_eq!(from_str::<Configuration<'_>>(&yaml).unwrap(), config);
    let value = from_str::<Value>(source).unwrap();
    assert_eq!(Configuration::deserialize(&value).unwrap(), config);

    for value in [
        Kind::Unit,
        Kind::Newtype("data".into()),
        Kind::Tuple(7, false),
        Kind::Struct { value: -2 },
    ] {
        let yaml = roundtrip(&value);
        let tree = from_str::<Value>(&yaml).unwrap();
        assert_eq!(Kind::deserialize(&tree).unwrap(), value, "{yaml:?}");
    }

    roundtrip(&Wrapper(42));
    let pair = Some(Pair(-1, "x".into()));
    let yaml = roundtrip(&pair);
    let parsed = astral_yaml::parse(&yaml).unwrap();
    assert_eq!(from_stream::<Option<Pair>>(&parsed).unwrap(), pair);
    roundtrip(&Unit);
    roundtrip(&(1, "x".to_owned()));
    roundtrip(&Some("null".to_owned()));
    roundtrip(&None::<String>);
    assert_eq!(
        from_tag::<Kind>("!Newtype abc").unwrap(),
        Kind::Newtype("abc".into())
    );
    assert_eq!(
        from_tag::<Kind>("!Tuple [7, false]").unwrap(),
        Kind::Tuple(7, false)
    );
    assert_eq!(
        from_tag::<Kind>("!Struct {value: -2}").unwrap(),
        Kind::Struct { value: -2 }
    );
    assert_eq!(from_tag::<Kind>("!Unit").unwrap(), Kind::Unit);
    assert_eq!(from_str::<Kind>("! Unit").unwrap(), Kind::Unit);
}

#[test]
fn struct_values_require_mappings() {
    let value = from_str::<Value>("[astral, true, 1, 1.5, [], null]").unwrap();
    insta::assert_snapshot!(Configuration::deserialize(&value).unwrap_err(), @"expected a mapping");
}

#[test]
fn struct_variant_values_require_mappings() {
    let value = from_str::<Value>("{Struct: [42]}").unwrap();
    insta::assert_snapshot!(Kind::deserialize(&value).unwrap_err(), @"expected a mapping");
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn enum_name_can_be_an_alias() {
    let value = from_str::<(&str, Result<u8, String>)>("[&name Ok, {*name : 7}]").unwrap();
    assert_eq!(value, ("Ok", Ok(7)));
}

#[test_case("[]"; "sequence")]
#[test_case("{}"; "empty mapping")]
#[test_case("{Other: [2]}"; "unknown variant")]
#[test_case("{Other: [2], Ok: 7}"; "extra entry after an unknown variant")]
fn streaming_preserves_enum_errors(source: &str) {
    let stream = astral_yaml::parse(source).unwrap();
    let expected = from_stream::<Result<u8, String>>(&stream).unwrap_err();
    assert_eq!(
        from_str::<Result<u8, String>>(source).unwrap_err(),
        expected
    );
}

#[test_case("[]"; "sequence")]
#[test_case("{Unit: null, Other: null}"; "multiple variants")]
#[test_case("{true: null}"; "non-string enum name")]
#[test_case("!Unit"; "application tag")]
fn enum_values_require_a_name_or_single_entry(source: &str) {
    let value = from_str::<Value>(source).unwrap();
    assert_eq!(
        Kind::deserialize(&value).unwrap_err().message,
        "expected an enum name or a single-entry mapping"
    );
}

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn core_resolution_and_numeric_limits() {
    for source in [
        "yes",
        "on",
        "no",
        "off",
        "NO",
        "Off",
        "0b11",
        "+0xB",
        "0XB",
        "1_000",
        "2001-12-15",
        "1:20",
    ] {
        assert_eq!(from_str::<String>(source).unwrap(), source);
        assert_eq!(from_str::<serde_json::Value>(source).unwrap(), source);
        assert!(from_str::<bool>(source).is_err());
    }

    for source in ["true", "True", "TRUE"] {
        assert!(from_str::<bool>(source).unwrap());
    }

    for source in ["false", "False", "FALSE"] {
        assert!(!from_str::<bool>(source).unwrap());
    }

    assert_eq!(from_str::<i16>("012").unwrap(), 12);
    assert_eq!(from_str::<u16>("0o77").unwrap(), 63);
    assert_eq!(
        from_str::<f64>("-.INF").unwrap().to_bits(),
        f64::NEG_INFINITY.to_bits()
    );
    assert!(from_str::<f64>(".NaN").unwrap().is_nan());

    assert!(from_str::<u8>("256").is_err());
    assert!(from_str::<u8>("-1").is_err());
    assert!(from_str::<i8>("128").is_err());
    assert!(from_str::<i32>("'42'").is_err());

    assert_eq!(from_str::<i32>("!!int '42'").unwrap(), 42);
    assert_eq!(from_str::<String>("!!str 42").unwrap(), "42");
    assert!(from_str::<bool>("!!bool yes").is_err());
    assert!(from_str::<String>("!unknown value").is_err());

    roundtrip(&i128::MIN);
    roundtrip(&i128::MAX);
    roundtrip(&u128::MAX);
    roundtrip(&(u128::from(u64::MAX) + 1));
    roundtrip(&f32::MIN_POSITIVE);
    roundtrip(&f64::MAX);
    roundtrip(&f64::INFINITY);
    roundtrip(&f64::NEG_INFINITY);
    assert!(
        from_str::<f64>(&to_string(&f64::NAN).unwrap())
            .unwrap()
            .is_nan()
    );
    assert_eq!(
        from_str::<f64>(&to_string(&-0.0).unwrap())
            .unwrap()
            .to_bits(),
        (-0.0f64).to_bits()
    );

    for value in [f64::MIN, f64::MIN_POSITIVE, f64::from_bits(1)] {
        let yaml = to_string(&value).unwrap();
        assert_eq!(from_str::<f64>(&yaml).unwrap().to_bits(), value.to_bits());
    }

    // The core schema resolves the plain key `<<` as a string.
    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    let source = "defaults: &defaults {answer: 42}\ncopy: {<<: *defaults}\n";
    let value = from_str::<serde_json::Value>(source).unwrap();
    assert_eq!(value["copy"], serde_json::json!({"<<": {"answer": 42}}));
}

// The core schema accepts a sign and leading zeroes on decimal integers.
// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn unsigned_integers_accept_negative_zero() {
    macro_rules! check {
        ($($ty:ty),* $(,)?) => {
            $(
                for source in ["-0", "-00", "!!int '-0'"] {
                    assert_eq!(from_str::<$ty>(source).unwrap(), 0, "{source}");
                }

                assert!(from_str::<$ty>("-1").is_err());
            )*
        };
    }

    check!(u8, u16, u32, u64, u128);
}

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test_case("!!int '-000'", -0.0)]
#[test_case("-123", -123.0)]
#[test_case("0xff", 255.0)]
#[test_case(&format!("0o{:o}", 1_u128 << 127), 2_f32.powi(127); "wide octal")]
fn integers_convert_to_floats(source: &str, expected: f32) {
    assert_eq!(
        from_str::<f32>(source).unwrap().to_bits(),
        expected.to_bits()
    );
    assert_eq!(
        from_str::<f64>(source).unwrap().to_bits(),
        f64::from(expected).to_bits()
    );
}

// https://yaml.org/spec/1.2.2/#10214-floating-point
#[test_case("-3.5e38", -3.5e38; "negative float")]
#[test_case("0xffffffffffffffffffffffffffffffff", 2_f64.powi(128); "rounded integer maximum")]
fn finite_f64_can_overflow_f32(source: &str, expected: f64) {
    assert_eq!(
        from_str::<f64>(source).unwrap().to_bits(),
        expected.to_bits()
    );
    let error = from_str::<f32>(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Serde);
    assert_eq!(error.message, "float out of range");
}

// Converting through f64 would round the two midpoint cases down.
#[test_case("3.4028235e38", f32::MAX; "largest finite float")]
#[test_case("1.0000000596046448", 1_f32.next_up(); "decimal just above a midpoint")]
#[test_case("1e-999", 0.0; "underflow")]
#[test_case(
    &format!("0x{:x}", (1_u128 << 64) + (1_u128 << 40) + 1),
    2_f32.powi(64).next_up();
    "integer just above a midpoint"
)]
fn float32_rounds_once(source: &str, expected: f32) {
    assert_eq!(
        from_str::<f32>(source).unwrap().to_bits(),
        expected.to_bits()
    );
}

#[test]
fn optional_tagged_enums() {
    for (source, expected) in [
        ("!Unit", Kind::Unit),
        ("!Newtype text", Kind::Newtype("text".to_owned())),
        ("!Tuple [1, true]", Kind::Tuple(1, true)),
        ("!Struct {value: 2}", Kind::Struct { value: 2 }),
        ("&mode !Unit", Kind::Unit),
    ] {
        assert_eq!(from_tag::<Option<Kind>>(source).unwrap(), Some(expected));
    }

    assert_eq!(from_str::<Option<Kind>>("null").unwrap(), None);
    assert!(from_str::<Option<String>>("!unknown value").is_err());
    assert!(from_str::<Option<u32>>("!!int null").is_err());
    assert!(from_str::<Option<Kind>>("!Unit value").is_err());
}

// https://yaml.org/spec/1.2.2/#912-document-markers
#[test]
fn mixed_mapping_keys_keep_document_markers_as_strings() {
    let value = Value::Mapping(vec![
        (Value::String("---".to_owned()), Value::Null),
        (Value::String("...".to_owned()), Value::Null),
        (Value::String("-".to_owned()), Value::Null),
        (Value::Null, Value::Null),
    ]);
    roundtrip(&value);
}

// https://yaml.org/spec/1.2.2/#57-escaped-characters
// https://yaml.org/spec/1.2.2/#3211-nodes
#[test]
fn all_string_characters_and_complex_keys() {
    let mut text: String = (0..=255).filter_map(char::from_u32).collect();
    text.push_str("\u{2028}\u{2029}\u{feff}\u{fffe}\u{ffff}🌍");
    roundtrip(&text);
    roundtrip(&'🌍');
    assert!(from_str::<char>("ab").is_err());

    let keyed = BTreeMap::from([
        (vec![1, 2], "first".to_owned()),
        (vec![], "second".to_owned()),
    ]);
    let yaml = roundtrip(&keyed);
    let tree = from_str::<Value>(&yaml).unwrap();
    assert_eq!(
        BTreeMap::<Vec<i32>, String>::deserialize(&tree).unwrap(),
        keyed
    );

    // https://yaml.org/spec/1.2.2/#71-alias-nodes
    let map: BTreeMap<String, Vec<String>> = from_str("a: &a [one, two]\nb: *a\n").unwrap();
    assert_eq!(map["a"], map["b"]);
}

// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test]
fn serialization_preserves_text_and_escape_spelling() {
    let mut output = String::new();

    for (name, value) in [
        ("empty", ""),
        ("ASCII", "plain ASCII"),
        ("Unicode", "é — 中 🌍\u{a0}"),
        ("escapes", "é \"quoted\" 🌍\\\n"),
        ("controls", "\u{7f}\u{85}\u{2028}\0"),
    ] {
        write!(output, "{name}: {}", to_string(value).unwrap()).unwrap();
    }

    write!(output, "floats: {}", to_string(&[1.0, -0.0, 1.25]).unwrap()).unwrap();
    insta::assert_snapshot!(output, @r#"
    empty: ""
    ASCII: plain ASCII
    Unicode: ﻿é — 中 🌍 
    escapes: "é \"quoted\" 🌍\\\n"
    controls: "\u007F\u0085\u2028\u0000"
    floats: - 1.0
    - -0.0
    - 1.25
    "#);
}

#[test]
fn generated_nested_values_roundtrip() {
    let strings = [
        "",
        "null",
        "~",
        "true",
        "on",
        "42",
        "0x10",
        "1e3",
        "- item",
        "# comment",
        "a: b",
        " leading",
        "trailing ",
        "a\nb\n",
        "\n",
        "\n\n",
        "\r\n",
        "quotes: \"'\\",
        "\0\u{85}\u{2028}\u{fffe}\u{ffff}",
        "é🌍中",
    ];

    for number in 0_u16..1024 {
        let index = usize::from(number);
        let text = strings[index % strings.len()];
        let value = serde_json::json!({
            "name": text,
            "nested": [null, number % 2 == 0, number, -i64::from(number), f64::from(number) / 8.0],
            "mapping": {text: [text, {"inner": strings[(index / strings.len()) % strings.len()]}]},
        });

        roundtrip(&value);
    }
}

// https://yaml.org/spec/1.2.2/#731-double-quoted-style
#[test]
fn punctuation_heavy_strings_roundtrip_as_keys_and_values() {
    let fragments = [
        "", "-", "?", ":", ",", "[", "]", "{", "}", "#", "&", "*", "!", "|", ">", "'", "\"", "%",
        "@", "`", "\\", "---", "...", "null", "true", "0x1f", "0o17", "1e3", ".nan", "é", "🌍",
        "\0", "\t", "\n",
    ];

    for fragment in fragments {
        for adjacent in ["", "a", " ", ":", "#", "\n", "1"] {
            for text in [
                format!("{fragment}{adjacent}"),
                format!("{adjacent}{fragment}"),
            ] {
                let text = Value::String(text);
                let value = Value::Sequence(vec![
                    text.clone(),
                    Value::Mapping(vec![(text.clone(), text)]),
                ]);

                roundtrip(&value);
            }
        }
    }
}

// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test_case(0)]
#[test_case(1)]
#[test_case(2)]
#[test_case(3)]
#[test_case(4)]
#[test_case(5)]
#[test_case(6)]
#[test_case(7)]
#[test_case(8)]
#[test_case(9)]
#[test_case(15)]
#[test_case(16)]
#[test_case(31)]
#[test_case(32)]
#[test_case(63)]
#[test_case(64)]
fn serialization_escapes_at_different_offsets(padding: usize) {
    let characters = (0..=255).filter_map(char::from_u32).chain([
        '\u{2028}', '\u{2029}', '\u{feff}', '\u{fffe}', '\u{ffff}', '中', '🌍',
    ]);
    for character in characters {
        let text = format!("{}{character}tail", "a".repeat(padding));
        roundtrip(&text);
    }
}

#[test]
fn error_display_includes_the_path_position_and_utf8_byte_offsets() {
    let error = from_str::<BTreeMap<&str, u8>>("# menu\r\ncafé: nope").unwrap_err();
    insta::assert_snapshot!(error, @r#"$["café"]: expected an integer at bytes 15..19 (line 2, column 7)"#);
    assert!(error.source_range().is_none());
}

// A YAML stream can contain zero documents.
// https://yaml.org/spec/1.2.2/#92-streams
#[test_case(""; "empty")]
#[test_case(" \t\r\n"; "whitespace")]
#[test_case("# comment\n\n# another comment"; "comments")]
fn zero_document_stream_deserializes_as_null(source: &str) {
    assert_eq!(from_str::<Option<String>>(source).unwrap(), None);
    assert!(documents::<Value>(source).next().is_none());

    let stream = astral_yaml::parse(source).unwrap();
    assert_eq!(from_stream::<Value>(&stream).unwrap(), Value::Null);
    let error = astral_yaml_serde::from_document::<Value>(&stream, 0).unwrap_err();
    assert_eq!(error.message, "document index out of bounds");
}

#[test]
fn zero_document_streams_share_the_work_budget() {
    let budget = Budget::new(1);
    let stream = astral_yaml::parse("").unwrap();
    assert_eq!(
        from_stream_with_work_budget::<Value>(&stream, &budget).unwrap(),
        Value::Null
    );

    let stream = astral_yaml::parse("# comment").unwrap();
    let error = from_stream_with_work_budget::<Value>(&stream, &budget).unwrap_err();
    insta::assert_snapshot!(error, @"deserialization resource limit exceeded at bytes 0..9 (line 1, column 1)");
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn string_deserialization_can_opt_in_to_under_indented_flow_nodes() {
    let source = "messages: [\n'first\nsecond'\n]\n";
    let error = from_str::<BTreeMap<String, Vec<String>>>(source).unwrap_err();
    assert_eq!(error.message, "flow continuation must be indented");

    let options = ParseOptions {
        allow_under_indented_flow_nodes: true,
        ..ParseOptions::default()
    };
    let fields: BTreeMap<String, Vec<String>> = from_str_with_options(source, options).unwrap();
    assert_eq!(fields["messages"], ["first second"]);
}

#[test]
fn zero_document_stream_requires_a_null_compatible_type() {
    let source = "# comment";
    let error = from_str::<BTreeMap<String, String>>(source).unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @r"
      |
    1 | # comment
      | ^^^^^^^^^ expected a mapping
    ");
}

// An explicit start marker creates a document even without any content.
// https://yaml.org/spec/1.2.2/#914-explicit-documents
#[test]
fn explicit_empty_document_can_be_deserialized_by_index() {
    let source = "---\n# comment";
    assert_eq!(documents::<Value>(source).next(), Some(Ok(Value::Null)));
    let stream = astral_yaml::parse(source).unwrap();
    assert_eq!(
        astral_yaml_serde::from_document::<Value>(&stream, 0).unwrap(),
        Value::Null
    );
}

#[test]
fn documents_stop_after_a_type_error() {
    let mut docs = documents::<u8>("--- 1\n--- bad\n--- 3");
    assert_eq!(docs.next(), Some(Ok(1)));
    assert_eq!(docs.next().unwrap().unwrap_err().kind, ErrorKind::Serde);
    assert!(docs.next().is_none());
}

#[test]
fn invalid_options_are_reported_even_without_documents() {
    let options = ParseOptions {
        max_depth: 0,
        ..ParseOptions::default()
    };
    let mut docs = documents_with_options::<Value>("", options);
    let error = from_str_with_options::<Value>("", options).unwrap_err();
    assert_eq!(docs.next(), Some(Err(error)));
    assert!(docs.next().is_none());
}

fn node_limit(max_nodes: usize) -> ParseOptions {
    ParseOptions {
        max_nodes,
        ..ParseOptions::default()
    }
}

// The parser charges three nodes per document. Serde needs four visits to
// expand each alias and starts each document with a fresh allowance.
#[test]
fn documents_share_parser_limits_and_reset_visits() {
    let source = "--- [&n 1, *n]\n--- [&n 2, *n]\n--- [3]";
    let options = node_limit(6);
    let mut docs = documents_with_options::<Vec<u8>>(source, options);
    assert_eq!(docs.next(), Some(Ok(vec![1, 1])));
    assert_eq!(docs.next(), Some(Ok(vec![2, 2])));
    let error = astral_yaml::parse_with_options(source, options).unwrap_err();
    assert_eq!(docs.next(), Some(Err(error.into())));
    assert!(docs.next().is_none());
}

// https://yaml.org/spec/1.2.2/#92-streams
#[test_case("--- [&n 1, *n]\n...\n... invalid"; "invalid suffix after an alias")]
#[test_case("--- [1, 1]\n...\n... # bad \x1c"; "invalid character in a trailing comment")]
fn document_errors_include_the_gap_before_the_next_document(source: &str) {
    let expected = astral_yaml::parse(source).unwrap_err();
    let mut plain = documents::<Vec<u8>>(source);
    let mut commented = documents::<Commented<'_, Vec<u8>>>(source);
    assert_eq!(plain.next().unwrap().unwrap_err(), expected.into());
    assert_eq!(commented.next().unwrap().unwrap_err(), expected.into());
}

// A recursive key can require more comparisons than there are nodes.
// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn key_comparison_work_is_bounded_across_documents() {
    let document = "--- [&a [*a, *a], &b [*a, *a], &c [*b, *b], &d [*c, *c], {*d : x, other: y}]\n";
    let source = document.repeat(2);
    let error = from_str_with_options::<Value>(&source, node_limit(36)).unwrap_err();
    assert_eq!(error.message, "mapping key work limit exceeded");
    assert!(error.location.unwrap().span.start() >= document.len());
}

#[test_case("[bad, {1: x, 01: y}]"; "duplicate after type error")]
#[test_case("[bad, {key: [1, 2}]"; "malformed nested value")]
#[test_case("[[x]\n: 1]"; "implicit key spanning two lines")]
#[test_case("[:\n:\n"; "second colon after a compact pair")]
#[test_case("|\n  \x17\n."; "invalid character before a missing marker")]
#[test_case("[bad]\n--- [unfinished"; "invalid second document")]
#[test_case("[bad]\n--- [2]"; "multiple documents")]
fn whole_stream_errors_take_precedence_over_type_errors(source: &str) {
    let expected = astral_yaml::parse(source)
        .map_err(astral_yaml_serde::Error::from)
        .and_then(|stream| from_stream::<Vec<u8>>(&stream));
    assert_eq!(from_str::<Vec<u8>>(source), expected);
}

#[test]
fn invalid_suffix_takes_precedence_over_a_comment_index_limit() {
    let source = "x # note\n--- [";
    let options = node_limit(3);
    let error = astral_yaml::parse_with_options(source, options).unwrap_err();
    let result = from_str_with_options::<Commented<'_, String>>(source, options);
    assert_eq!(result, Err(error.into()));
}

#[test]
fn located_failures_and_document_count() {
    let errors = ["---\n---\n", "[", "!!int &count 256"]
        .map(|source| from_str::<u8>(source).unwrap_err().to_string());
    insta::assert_snapshot!(errors.join("\n"), @"
    expected at most one document at bytes 0..8 (line 1, column 1)
    unterminated flow sequence at bytes 1..1 (line 1, column 2)
    $: integer out of range at bytes 13..16 (line 1, column 14)
    ");

    for source in ["[]", "[1]", "[1,2,3]"] {
        assert!(from_str::<(u8, u8)>(source).is_err());
    }

    assert!(from_str::<Unit>("x").is_err());
    assert!(from_str::<Unit>("[]").is_err());
    assert!(from_str::<Kind>("[1]").is_err());
    assert!(from_str::<Kind>("Newtype").is_err());
    assert!(from_str::<Kind>("!Unit value").is_err());

    let stream = astral_yaml::parse("42").unwrap();
    assert_eq!(from_stream::<u64>(&stream).unwrap(), 42);
    let error = astral_yaml_serde::from_document::<Value>(&stream, 1).unwrap_err();
    assert_eq!(error.message, "document index out of bounds");
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test_case("{a: 1, b: 2}", 5; "scalar keys")]
#[test_case("{[a, b]: 1}", 5; "sequence key")]
#[test_case("[&key a, {*key : 1}]", 6; "alias and target")]
fn parsed_mapping_keys_charge_only_the_visits_needed_to_deserialize(source: &str, visits: usize) {
    let stream = astral_yaml::parse(source).unwrap();
    let budget = Budget::new(visits);
    from_document_with_work_budget::<de::IgnoredAny>(&stream, 0, &budget).unwrap();
    assert_eq!(budget.remaining(), 0);
}

#[test]
fn serde_work_budget_shares_alias_costs_across_documents() {
    let stream = astral_yaml::parse("--- [&item value, *item]\n--- [other]\n").unwrap();
    let budget = Budget::new(5);
    let values: Vec<&str> = from_document_with_work_budget(&stream, 0, &budget).unwrap();
    assert_eq!(values, ["value", "value"]);
    assert_eq!(budget.remaining(), 1);

    let error = from_document_with_work_budget::<Vec<&str>>(&stream, 1, &budget).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
    assert_eq!(budget.remaining(), 0);
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn max_nodes_sets_a_separate_visit_limit_for_string_deserialization() {
    let source = "[&item 1, *item]";
    let options = node_limit(3);
    let stream = astral_yaml::parse_with_options(source, options).unwrap();
    from_stream::<Vec<u8>>(&stream).unwrap();
    astral_yaml_serde::from_document::<Vec<u8>>(&stream, 0).unwrap();

    let error = from_str_with_options::<Vec<u8>>(source, options).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");

    let values: Vec<u8> = from_str_with_options(source, node_limit(4)).unwrap();
    assert_eq!(values, [1, 1]);
}

#[test]
fn serde_work_budget_can_exceed_the_default_limit() {
    let items = "x,".repeat(999);
    let aliases = ",*items".repeat(1_000);
    let source = format!("[&items [{items}x]{aliases}]");
    let error = from_str::<de::IgnoredAny>(&source).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");

    let budget = Budget::new(1_010_000);
    let stream = astral_yaml::parse(&source).unwrap();
    from_stream_with_work_budget::<de::IgnoredAny>(&stream, &budget).unwrap();
}

#[test]
fn serde_work_budget_also_covers_comment_processing() {
    let stream = astral_yaml::parse("42 # note\n").unwrap();
    let budget = Budget::new(2);
    let error = from_stream_with_work_budget::<Commented<'_, u8>>(&stream, &budget).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
    assert_eq!(budget.remaining(), 0);
}

// https://yaml.org/spec/1.2.2/#81-block-scalar-styles
// https://yaml.org/spec/1.2.2/#912-document-markers
#[test]
fn block_scalars_and_nulls_across_documents() {
    for style in ["|", ">"] {
        for (chomp, expected) in [("-", "text"), ("", "text\n"), ("+", "text\n\n")] {
            for boundary in ["--- kept\n", "...\n--- kept\n", "---\tkept\n"] {
                let source = format!("--- {style}{chomp}\ntext\n\n{boundary}");
                let stream = astral_yaml::parse(&source).unwrap();
                let documents: Vec<String> = (0..stream.documents().len())
                    .map(|index| astral_yaml_serde::from_document(&stream, index).unwrap())
                    .collect();
                assert_eq!(documents, [expected, "kept"], "{source}");
                assert!(from_str::<String>(&source).is_err());
            }
        }
    }

    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    let stream = astral_yaml::parse("--- null\n--- ''\n--- ~\n--- kept\n").unwrap();
    let documents: Vec<serde_json::Value> = (0..stream.documents().len())
        .map(|index| astral_yaml_serde::from_document(&stream, index).unwrap())
        .collect();
    assert_eq!(
        serde_json::Value::Array(documents),
        serde_json::json!([null, "", null, "kept"])
    );
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_case(Encoding::Utf8)]
#[test_case(Encoding::Utf16Be)]
#[test_case(Encoding::Utf16Le)]
#[test_case(Encoding::Utf32Be)]
#[test_case(Encoding::Utf32Le)]
fn deserialize_encoded_streams(encoding: Encoding) {
    use astral_yaml::Source;

    for bom in [false, true] {
        let text = format!("{}message: 'é 🌍'\n", if bom { "\u{feff}" } else { "" });
        let bytes: Vec<u8> = match encoding {
            Encoding::Utf8 => text.as_bytes().to_vec(),
            Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf32Be => text
                .chars()
                .flat_map(|c| u32::from(c).to_be_bytes())
                .collect(),
            Encoding::Utf32Le => text
                .chars()
                .flat_map(|c| u32::from(c).to_le_bytes())
                .collect(),
        };
        let source = Source::from_bytes(&bytes).unwrap();
        let stream = source.parse().unwrap();
        let value = from_stream::<serde_json::Value>(&stream).unwrap();
        assert_eq!(value, serde_json::json!({"message": "é 🌍"}));
    }
}

#[test_case("340282366920938463463374607431768211456", "integer out of range"; "integer")]
#[test_case("1e999", "float out of range"; "float")]
fn numeric_overflow_precedes_destination_conversion(source: &str, message: &str) {
    let error = from_str::<Value>(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(error.message, message);
    assert_eq!(from_str::<f64>(source).unwrap_err(), error);
    assert_eq!(from_str::<String>(source).unwrap_err(), error);
}

#[test]
fn arbitrary_values_and_alias_limits() {
    let value = from_str::<Value>("[null, true, -2, 3, 4.5, text, {a: b}, -170141183460469231731687303715884105728, 340282366920938463463374607431768211455]").unwrap();
    assert_eq!(Value::deserialize(&value).unwrap(), value);
    assert!(from_str::<Value>("!Config {key: 1, key: 2}").is_err());
    assert!(from_str::<Value>("&a !Values [*a]").is_err());

    // A sequence or mapping may contain itself. This Serde reader bounds traversal.
    // https://yaml.org/spec/1.2.2/#3211-nodes
    for source in ["&self [*self]", "&self {next: *self}"] {
        assert!(astral_yaml::parse(source).is_ok());
        assert!(from_str::<de::IgnoredAny>(source).is_err());
    }

    let mut bomb = "a: &a [0,0]\n".to_owned();

    for i in b'b'..=b'z' {
        let name = char::from(i);
        let previous = char::from(i - 1);
        writeln!(bomb, "{name}: &{name} [*{previous}, *{previous}]").unwrap();
    }

    assert!(from_str::<Value>(&bomb).is_err());
}

#[test]
fn serialization_recursion_limit() {
    struct Recursive;

    impl Serialize for Recursive {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_some(self)
        }
    }

    assert!(
        to_string(&Recursive)
            .unwrap_err()
            .message
            .contains("nesting")
    );

    let mut nested = Value::Null;
    for _ in 0..63 {
        nested = Value::Sequence(vec![nested]);
    }

    to_string(&nested).unwrap();
    nested = Value::Sequence(vec![nested]);
    let error = to_string(&nested).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Serde);
    assert_eq!(error.message, "serialization nesting limit exceeded");
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case("''", "''", true)]
#[test_case("ab", "ab", true)]
#[test_case("abc", "abc", true)]
#[test_case("abcd", "abcd", true)]
#[test_case("abcde0", "abcde1", false)]
#[test_case("text", "text", true)]
#[test_case("42", "0x2a", true)]
#[test_case("-0.0", "0.0", true)]
#[test_case(".NaN", ".nan", true)]
#[test_case("!!float '1'", "1.0000000000000001", true)]
#[test_case("!!seq [1, true]", "[1, true]", true)]
#[test_case("{a: 1, b: 2}", "{b: 2, a: 1}", true)]
#[test_case("{a: 1, b: 2}", "{b: 1, a: 2}", false)]
#[test_case("!Config {a: 1, b: 2}", "!Config {b: 2, a: 01}", true)]
#[test_case("!Port 080", "!Port '080'", true)]
#[test_case("!Port 080", "!Port 80", false)]
#[test_case("!Left [1]", "!Right [1]", false)]
#[test_case("1", "1.0", false)]
#[test_case("'null'", "null", false)]
fn mapping_key_comparison(left: &str, right: &str, duplicate: bool) {
    let key = |source| from_str::<Value>(source).unwrap();
    let source = format!("{{{left}: 1, {right}: 2}}");
    let parsed = from_str::<Value>(&source).map_err(|error| {
        assert_eq!(error.kind, ErrorKind::Syntax);
        error.message
    });

    #[cfg(feature = "editable")]
    {
        // Read through an alias after replacing its target, before commit reparses the source.
        let source = format!("[&key pending, {{{left}: 1, *key : 2}}]");
        let mut document = astral_yaml_serde::Editable::<Value>::parse(&source).unwrap();
        document
            .edit(|mut root| {
                root.reborrow().item(0)?.set(key(right))?;
                let pending = root.reborrow().item(1)?.read::<Value>();
                assert_eq!(pending.map_err(|error| error.message), parsed);
                root.item(0)?.set("pending")
            })
            .unwrap();
    }

    if duplicate {
        assert_eq!(parsed.unwrap_err(), "duplicate mapping key");
    } else {
        parsed.unwrap();
    }

    for preceding in [0, 30, 31] {
        let mut entries: Vec<_> = (0..preceding)
            .map(|index| (Value::String(format!("prefix-{index}")), Value::Null))
            .collect();
        entries.extend([
            (key(left), Value::Integer(1)),
            (key(right), Value::Integer(2)),
        ]);
        let value = Value::Mapping(entries);
        let result = to_string(&value);
        if duplicate {
            assert_eq!(
                result.unwrap_err().message,
                "duplicate mapping key",
                "{left}: {right}"
            );
        } else {
            let source = result.unwrap();
            assert_eq!(from_str::<Value>(&source).unwrap(), value);
        }
    }
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case(1)]
#[test_case(31)]
#[test_case(32)]
fn serialized_mapping_keys_are_scoped_to_each_mapping(width: usize) {
    // Equal-length keys sharing a prefix must still compare their full text.
    let mut entries: Vec<_> = (0..width)
        .map(|index| (Value::String(format!("shared-{index:03}")), Value::Null))
        .collect();
    entries.push((Value::Unsigned(1), Value::Null));
    let child = Value::Mapping(entries.clone());
    entries.push((
        Value::String("children".into()),
        Value::Sequence(vec![child.clone(), child]),
    ));
    let parent = Value::Mapping(entries);

    // Reuse key storage after both nested and sibling mappings close.
    roundtrip(&Value::Sequence(vec![parent.clone(), parent]));
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case("{name: foo, name: bar}"; "string")]
#[test_case("{1: a, 01: b}"; "integer")]
#[test_case("{1.0: a, 1.0000000000000001: b}"; "rounded float")]
#[test_case("{!tag [1.0]: a, !tag [1.0000000000000001]: b}"; "tagged collection")]
#[test_case("[&key 1.0, {*key : a, 1.0000000000000001: b}]"; "alias")]
#[test_case("{nested: {[a]: 1, [a]: 2}}"; "nested sequence keys")]
fn duplicate_yaml_keys_are_syntax_errors(source: &str) {
    let error = from_str::<Value>(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(error.message, "duplicate mapping key");
    assert_eq!(error.path, None);
    assert_eq!(from_str::<de::IgnoredAny>(source).unwrap_err(), error);
    assert_eq!(documents::<Value>(source).next(), Some(Err(error)));
}

#[test]
fn distinct_yaml_keys_deserialize_as_the_requested_type() {
    from_str::<Value>("{1: a, '1': b, true: c, 'true': d}").unwrap();

    let source = "{9007199254740992: first, 9007199254740993: second}";
    assert_eq!(
        from_str::<BTreeMap<u64, String>>(source).unwrap(),
        BTreeMap::from([
            (9_007_199_254_740_992, "first".into()),
            (9_007_199_254_740_993, "second".into()),
        ])
    );

    assert_eq!(
        from_str::<BTreeMap<BTreeMap<String, i32>, i32>>("{{'null': 1}: 2}").unwrap(),
        BTreeMap::from([(BTreeMap::from([("null".into(), 1)]), 2)])
    );
    assert_eq!(
        from_str::<BTreeMap<Option<String>, String>>(": value\n").unwrap(),
        BTreeMap::from([(None, "value".into())])
    );
}

#[test]
fn a_rounded_key_collision_identifies_the_second_key() {
    let source = "{1.0: a, 1.0000000000000001: b}";
    let error = from_str::<de::IgnoredAny>(source).unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @"
      |
    1 | {1.0: a, 1.0000000000000001: b}
      |          ^^^^^^^^^^^^^^^^^^ duplicate mapping key
    ");
}
