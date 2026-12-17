use test_case::test_case;

use astral_yaml_dev::{diagnostic_snapshot, span_snapshot};
use astral_yaml_serde::{Commented, Spanned, Tagged, Value, from_str, to_string};
use serde::de::DeserializeOwned;
use serde::ser::SerializeTupleStruct;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Debug;

fn roundtrip<T>(value: &Tagged<T>)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let yaml = to_string(value).unwrap();
    assert_eq!(&from_str::<Tagged<T>>(&yaml).unwrap(), value, "{yaml}");
}

#[derive(Debug, PartialEq, Deserialize)]
struct Port(u16);

// https://yaml.org/spec/1.2.2/#73-flow-scalar-styles
#[test_case("!T 080", 80_u16; "plain integer")]
#[test_case("!T '080'", Some(Port(80)); "quoted integer in wrappers")]
#[test_case("!T '080'", "080".to_owned(); "original spelling")]
#[test_case("!T 080", Value::String("080".into()); "dynamic payload")]
#[test_case("!T \"0x10\"", 16.0_f32; "hexadecimal to float")]
#[test_case("!T |-\n  1.25", 1.25_f64; "literal float")]
#[test_case("!T >-\n  TRUE", true; "folded boolean")]
#[test_case("!T null", None::<String>; "plain null")]
#[test_case("!T 'null'", None::<String>; "quoted null")]
#[test_case("!T 'null'", "null".to_owned(); "null as text")]
#[test_case("!T '~'", (); "quoted unit")]
#[test_case("!T \"\\u004eull\"", None::<String>; "escaped null")]
#[test_case("!T ''", None::<String>; "empty string")]
#[test_case("!T ['null', null]", vec![Some("null".to_owned()), None]; "untagged children")]
fn typed_application_payloads_agree_across_readers<T: DeserializeOwned + PartialEq + Debug>(
    source: &str,
    expected: T,
) {
    let direct = from_str::<Tagged<T>>(source).unwrap();
    assert_eq!(
        direct,
        Tagged {
            tag: "!T".to_owned(),
            value: expected
        }
    );

    let value = from_str::<Value>(source).unwrap();
    assert_eq!(Tagged::<T>::deserialize(&value).unwrap(), direct);
    assert_eq!(
        from_str::<Tagged<T>>(&to_string(&value).unwrap()).unwrap(),
        direct
    );
}

#[test]
fn owned_and_borrowed_payloads() {
    let mut value = from_str::<Tagged<String>>("!Text hello").unwrap();
    assert_eq!(value.tag, "!Text");
    assert_eq!(*value, "hello");
    value.push_str(" world");
    roundtrip(&value);
    assert_eq!(value.into_inner(), "hello world");

    let source = "!Text hello";
    let value = from_str::<Tagged<&str>>(source).unwrap();
    assert!(std::ptr::eq(value.value.as_ptr(), source[6..].as_ptr()));
    assert_eq!(value.tag, "!Text");

    for source in ["hello", "[hello]", "{Text: hello}", "null"] {
        assert_eq!(
            from_str::<Tagged<serde::de::IgnoredAny>>(source)
                .unwrap_err()
                .message,
            "expected an explicit YAML tag"
        );
    }

    assert!(from_str::<Tagged<u8>>("!Number 256").is_err());
    assert!(from_str::<Tagged<Tagged<String>>>("!Text hello").is_err());
    assert!(from_str::<Tagged<Tagged<String>>>("!!str hello").is_err());

    let error = serde_json::from_str::<Tagged<String>>(r#"["!Text", "hello"]"#).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("an explicitly tagged YAML value")
    );
}

// https://yaml.org/spec/1.2.2/#691-node-tags
// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn expanded_tags_and_core_types() {
    for (source, tag, text) in [
        ("!Text hello", "!Text", "hello"),
        ("!<!Text> hello", "!Text", "hello"),
        (
            "!<tag:example.com,2026:text> hello",
            "tag:example.com,2026:text",
            "hello",
        ),
        (
            "%TAG !e! tag:example.com,2026:\n--- !e!text hello",
            "tag:example.com,2026:text",
            "hello",
        ),
        (
            "!<tag:example.com,2026:a%20b> hello",
            "tag:example.com,2026:a%20b",
            "hello",
        ),
        ("!!str null", "tag:yaml.org,2002:str", "null"),
        ("! null", "!", "null"),
    ] {
        let value = from_str::<Tagged<String>>(source).unwrap();
        assert_eq!(value.tag, tag);
        assert_eq!(value.value, text);
        roundtrip(&value);
    }

    let value = from_str::<Tagged<u32>>("!!int '42'").unwrap();
    assert_eq!(value.value, 42);
    roundtrip(&value);
    roundtrip(&from_str::<Tagged<bool>>("!!bool 'true'").unwrap());
    roundtrip(&from_str::<Tagged<f64>>("!!float '1.5'").unwrap());
    roundtrip(&from_str::<Tagged<()>>("!!null null").unwrap());
    roundtrip(&from_str::<Tagged<()>>("!Empty").unwrap());
    roundtrip(&from_str::<Tagged<Option<String>>>("!Maybe null").unwrap());
    roundtrip(&from_str::<Tagged<Vec<u32>>>("!!seq [1, 2]").unwrap());
    roundtrip(&from_str::<Tagged<BTreeMap<String, u32>>>("!!map {a: 1}").unwrap());
}

#[test]
fn collections_enums_and_nested_tags() {
    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Config {
        text: Tagged<String>,
        items: Vec<Tagged<u32>>,
    }

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    enum Mode {
        Ready,
        Text(String),
    }

    let source = "!Config {text: !Text hello, items: [!Count 1, !Count 2]}";
    let value = from_str::<Tagged<Config>>(source).unwrap();
    assert_eq!(value.tag, "!Config");
    assert_eq!(value.text.value, "hello");
    assert_eq!(value.items[1].value, 2);
    roundtrip(&value);

    roundtrip(&from_str::<Tagged<Mode>>("!Envelope Ready").unwrap());
    roundtrip(&from_str::<Tagged<Mode>>("!Envelope {Text: hello}").unwrap());
    roundtrip(&from_str::<Tagged<Vec<Mode>>>("!Modes [Ready, {Text: hello}]").unwrap());
    roundtrip(&from_str::<Tagged<(u8, bool)>>("!Pair [1, true]").unwrap());
    roundtrip(&from_str::<Tagged<Vec<Tagged<String>>>>("!Texts [!Text hello]").unwrap());
    assert_eq!(
        from_str::<Option<Tagged<()>>>("!Empty")
            .unwrap()
            .unwrap()
            .tag,
        "!Empty"
    );
}

#[test]
fn json_values_and_buffered_enums_reject_local_tags() {
    #[derive(Debug, Deserialize, PartialEq)]
    enum Mixed {
        Text(String),

        #[serde(untagged)]
        Number(u32),
    }

    for source in [
        "!Text hello",
        "!Count 1",
        "!Empty",
        "!Items [!Text hello, !Number 42]",
        "!Config {key: !Text hello}",
        "[&x !Text hello, *x]",
    ] {
        assert!(from_str::<serde_json::Value>(source).is_err());
    }

    let source = "[!Text hello, 42]";
    let error = from_str::<Vec<Mixed>>(source).unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @"
      |
    1 | [!Text hello, 42]
      |  ^^^^^^^^^^^ $[0]: non-core YAML tags require Tagged<T> or with::yaml_tag
    ");
    assert_eq!(
        from_str::<Vec<Mixed>>("[{Text: hello}, 42]").unwrap(),
        [Mixed::Text("hello".into()), Mixed::Number(42)]
    );
}

// https://yaml.org/spec/1.2.2/#56-miscellaneous-characters
#[test_case("!%12")]
#[test_case("!#")]
fn tag_uri_characters_retain_their_spelling(source: &str) {
    let tagged = from_str::<Tagged<()>>(source).unwrap();
    assert_eq!(tagged.tag, source);

    let encoded = to_string(&tagged).unwrap();
    assert_eq!(from_str::<Tagged<()>>(&encoded).unwrap(), tagged);
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn tags_in_mapping_keys() {
    let source = "{!Text one: 1, !Other one: 2}";
    let value = from_str::<BTreeMap<Tagged<String>, u8>>(source).unwrap();
    assert_eq!(value.len(), 2);
    assert_eq!(
        from_str::<BTreeMap<Tagged<String>, u8>>(&to_string(&value).unwrap()).unwrap(),
        value
    );

    let text_keys =
        from_str::<BTreeMap<Tagged<String>, String>>("{!Count 1: a, !Count 01: b}").unwrap();
    assert_eq!(text_keys.len(), 2);
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case("{!Text one: 1, !Text one: 2}"; "scalars")]
#[test_case("{!Port 080: one, !Port '080': two}"; "same scalar in different styles")]
#[test_case("{&key !Text one: 1, *key : 2}"; "alias")]
#[test_case("{!Items [1]: a, !Items [1]: b}"; "sequences")]
#[test_case("{!Config {a: 1, b: 2}: a, !Config {b: 2, a: 1}: b}"; "reordered mappings")]
fn duplicate_tagged_mapping_keys(source: &str) {
    assert_eq!(
        from_str::<Value>(source).unwrap_err().message,
        "duplicate mapping key"
    );
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn tagged_aliases_compare_expanded_tags_across_nodes() {
    let source = "%TAG !app! tag:example.org,2026:\n\
        --- [&a !app!key x, &b !<tag:example.org,2026:key> x, {? [*a, 1]: a, ? [*b, 1]: b}]";
    let error =
        from_str::<(Tagged<String>, Tagged<String>, BTreeMap<String, String>)>(source).unwrap_err();
    assert_eq!(error.message, "duplicate mapping key");
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case("int", 42)]
#[test_case("bool", true)]
#[test_case("null", ())]
fn serialization_matches_implicit_and_explicit_core_keys<T: Copy + Ord + Serialize>(
    tag: &str,
    value: T,
) {
    #[derive(Eq, Ord, PartialEq, PartialOrd, Serialize)]
    #[serde(untagged)]
    enum Key<T> {
        Plain(T),
        Explicit(Tagged<T>),
    }

    let tagged = Tagged {
        tag: format!("tag:yaml.org,2002:{tag}"),
        value,
    };
    let map = BTreeMap::from([(Key::Plain(value), 1), (Key::Explicit(tagged), 2)]);
    assert_eq!(
        to_string(&map).unwrap_err().message,
        "duplicate mapping key"
    );
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test]
fn serialization_compares_tagged_mapping_keys_by_yaml_identity() {
    use astral_yaml_serde::{CollectionStyle, EmitOptions, to_string_with_options};

    #[derive(Eq, Ord, PartialEq, PartialOrd, Serialize)]
    #[serde(untagged)]
    enum Key<'a> {
        Plain(&'a str),
        Tagged(Tagged<&'a str>),
    }

    for (tag, left, right, duplicate) in [
        ("tag:yaml.org,2002:int", "01", "1", true),
        ("tag:yaml.org,2002:float", "1", "1.0", true),
        ("tag:yaml.org,2002:bool", "true", "TRUE", true),
        ("tag:yaml.org,2002:null", "null", "~", true),
        ("tag:yaml.org,2002:str", "01", "1", false),
        ("!Application", "01", "1", false),
    ] {
        let key = |value| Tagged {
            tag: tag.into(),
            value,
        };
        let mapping = BTreeMap::from([(key(left), 1), (key(right), 2)]);
        let result = to_string(&mapping);
        assert_eq!(result.is_err(), duplicate, "{tag}: {left}, {right}");
        if let Err(error) = result {
            assert_eq!(error.message, "duplicate mapping key");
        }
    }

    for text in ["", "a", "ab", "abc", "abcd", "ab\"cd", "λ😃", "a,b"] {
        let mapping = BTreeMap::from([
            (Key::Plain(text), 1),
            (
                Key::Tagged(Tagged {
                    tag: "tag:yaml.org,2002:str".into(),
                    value: text,
                }),
                2,
            ),
        ]);
        for collection_style in [CollectionStyle::Block, CollectionStyle::Flow] {
            let options = EmitOptions {
                collection_style,
                ..Default::default()
            };
            assert_eq!(
                to_string_with_options(&mapping, options)
                    .unwrap_err()
                    .message,
                "duplicate mapping key",
                "{text:?}"
            );
        }
    }

    // https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
    let invalid_key = BTreeMap::from([(
        Tagged {
            tag: "tag:yaml.org,2002:int".into(),
            value: "text",
        },
        1,
    )]);
    assert_eq!(
        to_string(&invalid_key).unwrap_err().message,
        "serialized value does not match its YAML tag"
    );
}

#[test]
fn serialized_complex_keys_obey_the_parser_byte_budget() {
    let limit = astral_yaml::ParseOptions::default().max_input_bytes;
    let key = Tagged {
        tag: "!Large".into(),
        value: "x".repeat(limit),
    };
    let mapping = BTreeMap::from([(key, 0)]);
    let error = to_string(&mapping).unwrap_err();
    assert_eq!(error.message, "input byte limit exceeded");
    assert!(error.location.is_none());
}

#[test]
fn spans_comments_and_aliases() {
    let source = "# note\n!Text hello # note\n";
    let value = from_str::<Commented<'_, Spanned<Tagged<String>>>>(source).unwrap();
    let tagged = &value.value.value;
    let mut spans = vec![(format!("{} {:?}", tagged.tag, tagged.value), value.span)];
    for (index, attached) in value.comments.iter().enumerate() {
        spans.push((
            format!("comment[{index}] {:?}", attached.placement),
            attached.comment.span,
        ));
    }
    insta::assert_snapshot!(span_snapshot(source, spans), @r#"
      |
    1 | # note
      | ^^^^^^ comment[0] Leading
    2 | !Text hello # note
      | ^^^^^^^^^^^ ^^^^^^ comment[1] Inline
      | |
      | !Text "hello"
    "#);
    assert_eq!(
        from_str::<Tagged<String>>(&to_string(&value).unwrap()).unwrap(),
        *tagged
    );

    let inner = from_str::<Tagged<Spanned<Commented<'_, String>>>>(source).unwrap();
    assert_eq!(inner.value.span, value.span);
    assert_eq!(inner.value.comments, value.comments);

    // https://yaml.org/spec/1.2.2/#71-alias-nodes
    let source = "[&text !Text hello, *text]";
    let values = from_str::<Vec<Spanned<Tagged<&str>>>>(source).unwrap();
    assert_eq!(values[0].value, values[1].value);
    assert_eq!(values[1].span.slice(source), Some("*text"));
}

// https://yaml.org/spec/1.2.2/#69-node-properties
#[test]
fn tag_serialization_rejects_invalid_tags_and_stacked_tags() {
    // https://yaml.org/spec/1.2.2/#691-node-tags
    for tag in [
        "",
        "Text",
        "!bad%",
        "!bad%GG",
        "!bad tag",
        "!bad\n---\n",
        "!x> null #",
        "!x> first\n---\n!<!y",
    ] {
        let value = Tagged {
            tag: tag.to_owned(),
            value: "hello",
        };
        assert_eq!(
            to_string(&value).unwrap_err().message,
            "invalid YAML tag",
            "{tag}"
        );
    }

    let value = Tagged {
        tag: "!Outer".into(),
        value: Some(Tagged {
            tag: "!Inner".into(),
            value: 42,
        }),
    };
    assert_eq!(
        to_string(&value).unwrap_err().message,
        "a YAML node cannot have multiple tags"
    );
}

// The node kind and content must satisfy the explicitly supplied tag.
// https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
#[test_case("null", &["str", "null"][..])]
#[test_case("true", &["str", "bool"])]
#[test_case("42", &["str", "int", "float"])]
#[test_case("1.5", &["str", "float"])]
#[test_case(".inf", &["str", "float"])]
#[test_case(".nan", &["str", "float"])]
#[test_case("'42'", &["str", "int", "float"])]
#[test_case("'0x10'", &["str", "int"])]
#[test_case("'0o10'", &["str", "int"])]
#[test_case("'340282366920938463463374607431768211456'", &["str", "float"])]
#[test_case("'1e10000'", &["str"])]
#[test_case("'true'", &["str", "bool"])]
#[test_case("''", &["str", "null"])]
#[test_case("text", &["str"])]
#[test_case("[]", &["seq"])]
#[test_case("[1, true]", &["seq"])]
#[test_case("{}", &["map"])]
#[test_case("{answer: 42}", &["map"])]
fn serialization_checks_core_tag_content(source: &str, compatible: &[&str]) {
    let value = from_str::<Value>(source).unwrap();
    for tag in ["str", "null", "bool", "int", "float", "seq", "map"] {
        let tagged = Tagged {
            tag: format!("tag:yaml.org,2002:{tag}"),
            value: &value,
        };
        let result = to_string(&tagged);
        assert_eq!(result.is_ok(), compatible.contains(&tag), "{tag}: {source}");

        if let Ok(yaml) = result {
            let expected = from_str::<Value>(&format!("!!{tag} {source}")).unwrap();
            assert_eq!(from_str::<Value>(&yaml).unwrap(), expected, "{yaml}");
        }
    }
}

// A tag is a property of the node on which it appears.
// https://yaml.org/spec/1.2.2/#69-node-properties
#[test]
fn core_tags_do_not_affect_following_values() {
    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Fields {
        number: Tagged<i64>,
        flag: bool,
        text: Tagged<String>,
        items: Vec<i64>,
        sequence: Tagged<Vec<String>>,
        after_sequence: String,
        mapping: Tagged<BTreeMap<String, bool>>,
        after_mapping: u8,
    }

    let source = r"{
        number: !!int 42,
        flag: true,
        text: !!str hello,
        items: [1],
        sequence: !!seq [a],
        after_sequence: after,
        mapping: !!map {a: true},
        after_mapping: 7,
    }";
    let value = from_str::<Fields>(source).unwrap();
    let yaml = to_string(&value).unwrap();
    assert_eq!(from_str::<Fields>(&yaml).unwrap(), value);
}

#[test]
fn core_tag_checks_follow_enum_shapes_and_transparent_wrappers() {
    #[derive(Serialize)]
    enum Mode {
        Ready,
        Text(String),
        Pair(u8, bool),
        Config { enabled: bool },
    }

    for (value, tag) in [
        (Mode::Ready, "str"),
        (Mode::Text("text".into()), "map"),
        (Mode::Pair(1, true), "map"),
        (Mode::Config { enabled: true }, "map"),
    ] {
        for declared in ["str", "seq", "map"] {
            let tagged = Tagged {
                tag: format!("tag:yaml.org,2002:{declared}"),
                value: Some(&value),
            };
            let yaml = to_string(&tagged);
            assert_eq!(yaml.is_ok(), tag == declared);
            if let Ok(yaml) = yaml {
                assert!(from_str::<Value>(&yaml).is_ok(), "{yaml}");
            }
        }
    }

    for value in [1.0_f32, f32::INFINITY, f32::NAN] {
        assert!(
            to_string(&Tagged {
                tag: "tag:yaml.org,2002:int".into(),
                value
            })
            .is_err()
        );
        assert!(
            to_string(&Tagged {
                tag: "tag:yaml.org,2002:float".into(),
                value
            })
            .is_ok()
        );
    }

    assert!(
        to_string(&Tagged {
            tag: "tag:yaml.org,2002:map".into(),
            value: 'x'
        })
        .is_err()
    );
    assert!(
        to_string(&Tagged {
            tag: "tag:yaml.org,2002:seq".into(),
            value: None::<u8>
        })
        .is_err()
    );
}

#[test_case("&self !Sequence [*self]")]
#[test_case("&self !Mapping {next: *self}")]
fn recursive_tagged_values_require_opt_in_at_every_node(source: &str) {
    assert!(from_str::<Value>(source).is_err());
    assert!(from_str::<serde::de::IgnoredAny>(source).is_err());
    assert!(from_str::<Tagged<serde::de::IgnoredAny>>(source).is_err());
}

struct TagProtocol<'a, T> {
    name: &'static str,
    tag: &'a T,
    declared: usize,
    fields: usize,
}

impl<T: Serialize> Serialize for TagProtocol<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_tuple_struct(self.name, self.declared)?;
        if self.fields > 0 {
            record.serialize_field(self.tag)?;
        }

        for _ in 1..self.fields {
            record.serialize_field(self.tag)?;
        }

        record.end()
    }
}

#[test]
fn tag_serialization_validates_the_private_protocol() {
    let tag = "!Text".to_owned();

    for (declared, fields) in [(0, 0), (3, 2), (2, 0), (2, 1), (2, 3)] {
        assert!(
            to_string(&TagProtocol {
                name: "$astral_yaml::Tagged",
                tag: &tag,
                declared,
                fields
            })
            .is_err()
        );
    }

    let record = TagProtocol {
        name: "$astral_yaml::Tagged",
        tag: &42,
        declared: 2,
        fields: 2,
    };
    assert_eq!(
        to_string(&record).unwrap_err().message,
        "expected a YAML tag string"
    );

    let record = TagProtocol {
        name: "OrdinaryTuple",
        tag: &tag,
        declared: 2,
        fields: 2,
    };
    assert_eq!(to_string(&record).unwrap(), "- \"!Text\"\n- \"!Text\"\n");
}

#[test_case(
    "int",
    "340282366920938463463374607431768211456",
    "integer out of range"
)]
#[test_case("float", "1e10000", "float out of range")]
fn serialization_checks_numeric_limits_on_tagged_keys(tag: &str, value: &str, message: &str) {
    let key = Tagged {
        tag: format!("tag:yaml.org,2002:{tag}"),
        value,
    };
    let error = to_string(&BTreeMap::from([(key, 1)])).unwrap_err();
    assert_eq!(error.kind, astral_yaml_serde::ErrorKind::Serde);
    assert_eq!(error.message, message);
}
