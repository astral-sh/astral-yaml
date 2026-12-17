use test_case::test_case;

use astral_yaml::ParseOptions;
use astral_yaml_dev::{edit_diff, indoc, span_snapshot};
use astral_yaml_serde::{Commented, Editable, Error, ErrorKind, Spanned, Tagged};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct Config {
    timeout: Spanned<u8>,
}

// https://yaml.org/spec/1.2.2/#51-character-set
#[test]
fn typed_spans_follow_escapes_inserted_when_loading() {
    let document = Editable::<Config>::parse("label: 'a\u{80}b'\ntimeout: 30\n").unwrap();
    let timeout = &document.value().timeout;
    assert_eq!(timeout.span.slice(document.source()), Some("30"));
}

#[test]
fn a_transaction_that_leaves_the_syntax_unchanged_keeps_the_loaded_value() {
    #[derive(Deserialize)]
    struct Settings {
        port: u16,
        #[serde(skip)]
        loaded: std::rc::Rc<()>,
    }

    let mut settings = Editable::<Settings>::parse("port: 80\n").unwrap();
    let loaded = settings.value().loaded.clone();
    let port = settings.value().port;
    settings
        .edit_at(["port"], |mut field| {
            field.set(443)?;
            field.set(port)
        })
        .unwrap();
    assert!(std::rc::Rc::ptr_eq(&loaded, &settings.value().loaded));
}

#[test]
fn typed_edits_preserve_unknown_fields_and_refresh_metadata() {
    let source = indoc! {r"
        timeout: 30 # seconds
        unknown : ['keep',  100]
    "};
    let mut config: Editable<Config> = source.parse().unwrap();
    config.set_at(["timeout"], 100).unwrap();
    let yaml = config.to_yaml();
    let timeout = config.into_inner().timeout;
    let field = (format!("timeout = {}", timeout.value), timeout.span);
    insta::assert_snapshot!(span_snapshot(&yaml, [field]), @"
      |
    1 | timeout: 100 # seconds
      |          ^^^ timeout = 100
    2 | unknown : ['keep',  100]
      |
    ");
}

// https://yaml.org/spec/1.2.2/#823-block-nodes
#[test]
fn typed_edits_reuse_the_flow_indentation_option() {
    let source = "timeout: 30\nmetadata: {\nmessage: 'first\nsecond'\n}\n";
    let mut config = Editable::<Config>::parse_with_options(
        source,
        ParseOptions {
            allow_under_indented_flow_nodes: true,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    config.set_at(["timeout"], 100).unwrap();
    insta::assert_snapshot!(config.source(), @"
    timeout: 100
    metadata: {
    message: 'first
    second'
    }
    ");
    assert_eq!(config.value().timeout.value, 100);
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn loading_charges_alias_target_visits() {
    let options = ParseOptions {
        max_nodes: 3,
        ..ParseOptions::default()
    };
    let error = Editable::<Vec<u8>>::parse_with_options("[&n 1, *n]", options).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
}

#[test]
fn cursor_reads_charge_requested_comments() {
    let options = ParseOptions {
        max_nodes: 4,
        ..ParseOptions::default()
    };
    let mut document = Editable::<u8>::parse_with_options("# a\n# b\n42 # c\n", options).unwrap();
    let error = document
        .edit(|root| root.read::<Commented<'_, u8>>().map(|_| ()))
        .unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn growing_an_alias_target_can_exceed_the_deserialization_limit_at_commit() {
    let source = "[&items [], *items, *items, *items, *items]";
    let options = ParseOptions {
        max_nodes: 20,
        ..ParseOptions::default()
    };
    let mut document = Editable::<Vec<Vec<u8>>>::parse_with_options(source, options).unwrap();
    let error = document.set_at([0], [1, 2, 3, 4]).unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
    assert_eq!(document.source(), source);
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn duplicate_keys_abort_edits_even_when_the_field_handles_the_error() {
    use serde::Deserializer;
    use std::collections::BTreeMap;

    #[derive(Deserialize)]
    struct Config {
        options: Options,
    }

    struct Options(Option<BTreeMap<String, u32>>);

    impl<'de> Deserialize<'de> for Options {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            Ok(Self(BTreeMap::deserialize(deserializer).ok()))
        }
    }

    let source = "options: {a: 1, b: 2}\n";
    let mut document = Editable::<Config>::parse(source).unwrap();
    let error = document
        .edit(|root| root.field("options")?.into_mapping()?.key_at(1)?.set("a"))
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(
        error.source_range().unwrap().source(),
        "options: {a: 1, a: 2}\n"
    );
    insta::assert_snapshot!(error, @"duplicate mapping key at bytes 16..17 (line 1, column 17)");
    assert_eq!(document.source(), source);
    assert_eq!(document.value().options.0.as_ref().unwrap()["b"], 2);
}

#[test]
fn duplicate_key_diagnostics_retain_the_normalized_input() {
    let error = Editable::<Unvisited>::parse("key: 1\r\nkey: 2\r\n").unwrap_err();
    let range = error.source_range().unwrap();
    assert_eq!(range.source(), "key: 1\nkey: 2\n");
    assert_eq!(range.text(), "key");
}

// https://yaml.org/spec/1.2.2/#911-document-prefix
#[test]
fn duplicate_key_diagnostics_retain_the_candidate_before_restoring_stream_marks() {
    let source = "{a: 12, b: 34}\n\u{feff}# post\n";
    let mut document = Editable::<Unvisited>::parse(source).unwrap();
    let error = document
        .edit(|mut root| {
            root.set_collection_style(astral_yaml::CollectionStyle::Block)?;
            root.into_mapping()?.key_at(1)?.set("a")
        })
        .unwrap_err();
    let range = error.source_range().unwrap();
    assert_eq!(range.source(), "a: 12\na: 34\n# post\n");
    assert_eq!(range.text(), "a");
    insta::assert_snapshot!(error, @"duplicate mapping key at bytes 6..7 (line 2, column 1)");
    assert_eq!(document.source(), source);
}

// https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
#[test_case("outer: {a: x, !!int bad: y}"; "key")]
#[test_case("outer: {a: !!int bad}"; "value")]
fn invalid_tags_are_rejected_even_in_unvisited_mappings(source: &str) {
    let error = Editable::<Unvisited>::parse(source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(error.source_range().unwrap().text(), "bad");
}

// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test]
fn skipped_mappings_do_not_expand_alias_keys() {
    use std::fmt::Write;

    // Each anchor adds a sequence and an alias to the path through the key.
    // The syntax is shallow, but expanding the key exceeds the Serde depth limit.
    let mut source = String::from("[[&k0 [0]");
    for index in 1..=32 {
        write!(source, ", &k{index} [*k{}]", index - 1).unwrap();
    }
    source.push_str("], {*k32 : 0, other: 1}]");

    let mut document = Editable::<(Unvisited, Unvisited)>::parse(&source).unwrap();
    document
        .edit(|root| root.item(1)?.into_mapping()?.value_at(1)?.set(2))
        .unwrap();

    let error =
        Editable::<(Unvisited, serde::de::IgnoredAny)>::parse(document.source()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Serde);
    assert_eq!(error.message, "deserialization resource limit exceeded");
}

#[test_case(0; "integer overflow")]
#[test_case(1; "duplicate field")]
#[test_case(2; "missing field")]
#[test_case(3; "sequence type mismatch")]
#[test_case(4; "mapping type mismatch")]
fn type_and_duplicate_key_failures_roll_back_both_views(operation: usize) {
    let source = indoc! {r"
        timeout: 30 # seconds
    "};
    let mut config = Editable::<Config>::parse(source).unwrap();
    let result = config.edit(|root| {
        let mut fields = root.into_mapping()?;
        match operation {
            0 => fields.field("timeout")?.set(256),
            1 => {
                fields.set("other", 60)?;
                fields.key_at(1)?.set("timeout")
            }
            2 => fields.remove("timeout").map(|_| ()),
            3 => fields.field("timeout")?.set([60]),
            _ => fields
                .field("timeout")?
                .set(serde_json::json!({"value": 60})),
        }
    });
    assert!(result.is_err());
    assert_eq!(config.value().timeout.value, 30);
    assert_eq!(config.syntax().source(), source);
}

// A flow sequence needs a closing bracket. A two-document stream is valid YAML,
// but Editable accepts a single document.
// https://yaml.org/spec/1.2.2/#rule-c-flow-sequence
// https://yaml.org/spec/1.2.2/#92-streams
#[test_case("["; "invalid syntax")]
#[test_case(
    indoc! {r"
        ---
        1
        ---
        2"};
    "multiple documents"
)]
#[test_case("timeout: bad"; "type mismatch")]
fn typed_parse_rejects_invalid_documents(source: &str) {
    assert!(source.parse::<Editable<Config>>().is_err());
}

#[test]
fn an_out_of_range_tagged_integer_leaves_the_document_unchanged() {
    let source = "a: 1\n";
    let mut document = Editable::<Unvisited>::parse(source).unwrap();
    let replacement = Tagged {
        tag: "tag:yaml.org,2002:int".into(),
        value: "-170141183460469231731687303715884105729",
    };
    let error = document.set_at(["a"], replacement).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Serde);
    assert_eq!(error.message, "integer out of range");
    assert_eq!(document.source(), source);
}

#[test]
fn tags_and_nulls_use_the_existing_deserialization_policy() {
    // The shorthand and verbatim spellings identify explicit node tags.
    // https://yaml.org/spec/1.2.2/#691-node-tags
    let mut value = Editable::<Tagged<Option<u8>>>::parse("!!null null").unwrap();
    assert_eq!(value.value().value, None);
    let before = value.to_yaml();
    value
        .edit(|mut root| {
            root.set(Tagged {
                tag: "tag:yaml.org,2002:int".to_owned(),
                value: 42,
            })
        })
        .unwrap();
    assert_eq!(value.value().value, Some(42));
    assert_eq!(value.value().tag, "tag:yaml.org,2002:int");
    insta::assert_snapshot!(edit_diff(&before, value.syntax().source()), @r"
    @@ -1 +1 @@
    -!!null null
    \ No newline at end of file
    +!<tag:yaml.org,2002:int> 42
    \ No newline at end of file
    ");
    assert!(value.edit(|mut root| root.set(42)).is_err());
    assert_eq!(value.value().value, Some(42));
}

#[test]
fn typed_metadata_and_errors_use_the_lf_source() {
    let source = indoc! {r"
        # café
        timeout: 30 # seconds
    "};
    let mut config = Editable::<Config>::parse(&source.replace('\n', "\r\n")).unwrap();
    let expected: Config = astral_yaml_serde::from_str(source).unwrap();
    assert_eq!(config.value().timeout, expected.timeout);
    let map = config.syntax().source_map();
    assert_eq!(map.range(config.value().timeout.span).unwrap().text(), "30");

    config.edit(|root| root.field("timeout")?.set(100)).unwrap();
    let expected: Config = astral_yaml_serde::from_str(config.source()).unwrap();
    assert_eq!(config.value().timeout, expected.timeout);
    insta::assert_snapshot!(edit_diff(source, config.source()), @"
    @@ -1,2 +1,2 @@
     # café
    -timeout: 30 # seconds
    +timeout: 100 # seconds
    ");

    let before = config.to_yaml();
    assert!(
        config
            .edit(|root| root.field("timeout")?.set("invalid"))
            .is_err()
    );
    assert_eq!(config.source(), before);
    assert_eq!(config.value().timeout, expected.timeout);

    let invalid = source.replace("30", "invalid");
    let error = Editable::<Config>::parse(&invalid.replace('\n', "\r\n")).unwrap_err();
    let expected = astral_yaml_serde::from_str::<Config>(&invalid).unwrap_err();
    assert_eq!(error.to_string(), expected.to_string());
    assert_eq!(error.source_range().unwrap().source(), invalid);
}

#[test]
fn typed_edits_preserve_carriage_returns_in_scalar_values() {
    // Inside double quotes, escaped CR and LF are scalar content.
    // https://yaml.org/spec/1.2.2/#57-escaped-characters
    let source = indoc! {r#"
        "before\r\nafter"
    "#};
    let mut document = Editable::<String>::parse(&source.replace('\n', "\r")).unwrap();
    assert_eq!(document.value(), "before\r\nafter");
    document.edit(|mut root| root.set("new\r\nvalue")).unwrap();
    assert_eq!(document.value(), "new\r\nvalue");
    insta::assert_snapshot!(edit_diff(source, document.source()), @r#"
    @@ -1 +1 @@
    -"before\r\nafter"
    +"new\r\nvalue"
    "#);
}

#[derive(Debug, PartialEq)]
enum ApplicationError {
    Cancelled(String),
    Yaml(Error),
}

impl From<Error> for ApplicationError {
    fn from(error: Error) -> Self {
        Self::Yaml(error)
    }
}

#[test]
fn application_errors_preserve_their_payload_and_roll_back_both_views() {
    let source = "timeout: 30 # seconds\n";
    let mut config = Editable::<Config>::parse(source).unwrap();
    let result: Result<(), ApplicationError> = config.try_edit(|root| {
        root.field("timeout")?.set(60)?;
        Err(ApplicationError::Cancelled(
            "reload was cancelled".to_owned(),
        ))
    });

    assert_eq!(
        result.unwrap_err(),
        ApplicationError::Cancelled("reload was cancelled".to_owned())
    );
    assert_eq!(config.source(), source);
    assert_eq!(config.value().timeout.value, 30);

    let result: Result<_, ApplicationError> = config.try_edit(|root| {
        root.field("timeout")?.set(60)?;
        Ok("reloaded".to_owned())
    });
    assert_eq!(result.unwrap(), "reloaded");
    assert_eq!(config.value().timeout.value, 60);
}

#[test_case(false; "propagated mutation error")]
#[test_case(true; "handled mutation error")]
fn application_errors_wrap_failed_mutations(handled: bool) {
    let mut config = Editable::<Config>::parse("timeout: 30\n").unwrap();
    let result: Result<(), ApplicationError> = config.try_edit(|root| {
        let error = root.field("timeout")?.remove_comment(0);
        if handled {
            assert!(error.is_err());
        } else {
            error?;
        }
        Ok(())
    });

    let ApplicationError::Yaml(error) = result.unwrap_err() else {
        panic!("expected a YAML error");
    };
    assert_eq!(error.message, "comment index out of bounds");
    assert_eq!(config.source(), "timeout: 30\n");
    assert_eq!(config.value().timeout.value, 30);
}

#[test_case(false; "syntax commit failure")]
#[test_case(true; "typed commit failure")]
fn application_errors_wrap_commit_failures(typed: bool) {
    let source = "[&port 80, *port]\n";
    let mut ports = Editable::<Vec<u16>>::parse(source).unwrap();
    let result: Result<(), ApplicationError> = ports.try_edit(|root| {
        if typed {
            root.item(0)?.set("http")?;
        } else {
            root.into_sequence()?.remove(0)?;
        }
        Ok(())
    });

    assert!(matches!(result, Err(ApplicationError::Yaml(_))));
    assert_eq!(ports.source(), source);
    assert_eq!(ports.value(), &[80, 80]);
}

#[test_case(0, 100, 100; "invalid depth")]
#[test_case(64, 1, 100; "node limit")]
#[test_case(64, 100, 1; "input limit")]
fn typed_parse_uses_explicit_limits(max_depth: usize, max_nodes: usize, max_input_bytes: usize) {
    let result = Editable::<Config>::parse_with_options(
        "timeout: 30\n",
        ParseOptions {
            max_depth,
            max_nodes,
            max_input_bytes,
            ..ParseOptions::default()
        },
    );
    assert!(result.is_err());
}

#[test]
fn typed_edit_enforces_stored_limits_and_preserves_both_views() {
    let source = "timeout: 30\n";
    let mut config = Editable::<Config>::parse_with_options(
        source,
        ParseOptions {
            max_input_bytes: source.len(),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let result = config.edit(|root| root.field("timeout")?.set(100));
    assert!(result.is_err());
    assert_eq!(config.source(), source);
    assert_eq!(config.value().timeout.value, 30);
}

#[derive(Debug)]
struct Unvisited;

impl<'de> Deserialize<'de> for Unvisited {
    fn deserialize<D: serde::Deserializer<'de>>(_deserializer: D) -> Result<Self, D::Error> {
        Ok(Self)
    }
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn draft_and_commit_detect_equal_keys_in_a_shared_cycle() {
    let source = "[&a [&b [*a, 1], &c [*a, 2], *b, *c], {*b : x, *c : y}]";
    let mut document = Editable::<Unvisited>::parse(source).unwrap();
    let error = document
        .edit(|mut root| {
            root.reborrow().item(0)?.item(1)?.item(1)?.set(1)?;
            let error = root
                .item(1)?
                .read::<astral_yaml_serde::Value>()
                .unwrap_err();
            assert_eq!(error.message, "duplicate mapping key");
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.message, "duplicate mapping key");
    assert_eq!(error.source_range().unwrap().text(), "*c");
    assert_eq!(document.source(), source);
}

#[test]
fn explicit_limits_apply_to_initial_and_committed_typed_parsing() {
    let depth = ParseOptions::default().max_depth + 1;
    let source = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
    assert!(Editable::<Unvisited>::parse(&source).is_err());

    // This custom deserializer leaves children unvisited, so only the syntax
    // parser traverses the deeply nested sequence.
    let mut document = Editable::<Unvisited>::parse_with_options(
        &source,
        ParseOptions {
            max_depth: 128,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    document
        .edit(|root| root.into_sequence()?.push(1).map(|_| ()))
        .unwrap();
    assert_eq!(document.syntax().options().max_depth, 128);
    assert_eq!(
        document.source(),
        format!("{}, 1]", &source[..source.len() - 1])
    );

    let options = document.syntax().options();
    let error = Editable::<serde::de::IgnoredAny>::parse_with_options(document.source(), options)
        .unwrap_err();
    assert!(error.message.contains("limit"));
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_case("old\n", false; "root scalar")]
#[test_case("old: 1\n", true; "first mapping key")]
fn edits_at_the_stream_start_produce_readable_utf8(source: &str, mapping: bool) {
    let mut document = astral_yaml_serde::EditableYaml::parse(source).unwrap();
    document
        .edit(|mut root| {
            if mapping {
                root.into_mapping()?.key_at(0)?.set("éclair")
            } else {
                root.set("éclair")
            }
        })
        .unwrap();

    for yaml in [
        document.to_yaml(),
        document.syntax().normalized_yaml().unwrap(),
    ] {
        astral_yaml::Source::from_bytes(yaml.as_bytes()).unwrap();
    }
}

#[test_case("é\r\n", "\u{feff}é\n"; "decoded text with CRLF")]
#[test_case("\u{feff}é\n", "\u{feff}é\n"; "existing byte order mark")]
#[test_case("---\né\n", "---\né\n"; "ASCII prefix")]
fn editable_source_has_a_utf8_stream_prefix(source: &str, expected: &str) {
    // The byte order mark identifies UTF-8 when the stream starts with a non-ASCII character.
    // https://yaml.org/spec/1.2.2/#52-character-encodings
    let document = Editable::<String>::parse(source).unwrap();
    assert_eq!(document.into_yaml(), expected);
}

#[test]
fn a_required_utf8_mark_counts_toward_the_edit_budget() {
    let mut document = Editable::<String>::parse_with_options(
        "old\n",
        ParseOptions {
            max_input_bytes: 5,
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let error = document.edit(|mut root| root.set("é")).unwrap_err();
    assert!(error.message.contains("limit"));
    assert_eq!(document.source(), "old\n");
}
