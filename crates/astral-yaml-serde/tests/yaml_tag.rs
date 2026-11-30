use test_case::test_case;

mod support;

use astral_yaml_dev::diagnostic_snapshot;
use astral_yaml_serde::with::yaml_tag;
use astral_yaml_serde::{Commented, Spanned, Tagged, from_str, to_string};
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write;
use support::{YamlTag, from_tag};

#[derive(Debug, PartialEq, Deserialize, Serialize)]
enum Message {
    Ready,
    Text(String),
    Pair(u8, bool),
    Config { enabled: bool },
}

#[test]
fn enums_use_strings_and_maps_by_default() {
    let mut output = String::new();

    for (name, value) in [
        ("unit", Message::Ready),
        ("newtype", Message::Text("hello".into())),
        ("tuple", Message::Pair(1, true)),
        ("struct", Message::Config { enabled: true }),
    ] {
        let yaml = to_string(&value).unwrap();
        assert_eq!(from_str::<Message>(&yaml).unwrap(), value);
        write!(output, "{name}: {yaml}").unwrap();
    }

    insta::assert_snapshot!(output, @r#"
    unit: "Ready"
    newtype: {? "Text": "hello"}
    tuple: {"Pair": [1, true]}
    struct: {"Config": {? "enabled": true}}
    "#);
}

#[test]
fn non_core_tags_require_opt_in_including_ignored_values_and_keys() {
    #[derive(Debug, Deserialize)]
    struct Empty {}

    for source in [
        "!Text hello",
        "!Ready",
        "!Pair [1, true]",
        "!Config {enabled: true}",
        "!str hello",
        "!!binary aGVsbG8=",
        "!!timestamp 2026-09-28",
        "!!set {x: null}",
        "!<tag:example.org,2026:text> hello",
        "%TAG !! tag:example.org,2026:\n--- !!str hello",
        "[!Text hello]",
        "{unknown: !Text hello}",
        "{!Text key: value}",
        "[&x !Text hello, *x]",
    ] {
        let error = from_str::<IgnoredAny>(source).unwrap_err();
        assert_eq!(
            error.message, "non-core YAML tags require Tagged<T> or with::yaml_tag",
            "{source}"
        );
        let value_error = from_str::<serde_json::Value>(source).unwrap_err();
        assert_eq!(
            diagnostic_snapshot(source, error),
            diagnostic_snapshot(source, value_error),
            "{source}"
        );
    }

    assert!(from_str::<Empty>("{ignored: !Count 42}").is_err());
    assert!(from_str::<Option<u32>>("!Count 42").is_err());
    assert!(from_str::<Spanned<String>>("!Text hello").is_err());
    assert!(from_str::<Vec<u8>>("!Items [1]").is_err());
    assert!(from_str::<BTreeMap<String, u8>>("!Config {x: 1}").is_err());
    assert!(from_str::<Message>("!Text hello").is_err());
}

// https://yaml.org/spec/1.2.2/#691-node-tags
// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn core_tags_work_without_opt_in() {
    #[derive(Debug, Deserialize)]
    struct Empty {}

    for (source, expected) in [
        ("!!str null", serde_json::json!("null")),
        ("!!int '42'", serde_json::json!(42)),
        ("!!int -42", serde_json::json!(-42)),
        ("!!int 0x2a", serde_json::json!(42)),
        ("!!int 0o52", serde_json::json!(42)),
        ("!!int |-\n  42", serde_json::json!(42)),
        ("!!float '1.5'", serde_json::json!(1.5)),
        ("!!float >-\n  4.25", serde_json::json!(4.25)),
        ("!!bool 'true'", serde_json::json!(true)),
        ("!!bool |-\n  true", serde_json::json!(true)),
        ("!!null null", serde_json::Value::Null),
        ("!!seq [!!int '1']", serde_json::json!([1])),
        (
            "!!map {!!str key: !!int '1'}",
            serde_json::json!({"key": 1}),
        ),
        ("! null", serde_json::json!("null")),
        ("! [1]", serde_json::json!([1])),
        ("! {key: 1}", serde_json::json!({"key": 1})),
        ("!<tag:yaml.org,2002:str> null", serde_json::json!("null")),
        (
            "%TAG !c! tag:yaml.org,2002:\n--- !c!int '42'",
            serde_json::json!(42),
        ),
        ("[&x !!int '42', *x]", serde_json::json!([42, 42])),
        (
            "{a: &n ! null, b: *n}",
            serde_json::json!({"a": "null", "b": "null"}),
        ),
    ] {
        assert_eq!(from_str::<serde_json::Value>(source).unwrap(), expected);
        from_str::<IgnoredAny>(source).unwrap();
    }

    from_str::<Empty>("{ignored: !!int 42}").unwrap();
    assert_eq!(from_str::<Option<u32>>("!!int '42'").unwrap(), Some(42));
    assert_eq!(from_str::<Vec<u8>>("!!seq [1]").unwrap(), [1]);
    assert_eq!(
        from_str::<BTreeMap<String, u8>>("!!map {x: 1}").unwrap(),
        BTreeMap::from([("x".into(), 1)])
    );

    let source = "!!str hello # greeting";
    let text = from_str::<Spanned<Commented<'_, &str>>>(source).unwrap();
    assert_eq!(text.value.value, "hello");
    assert!(std::ptr::eq(text.value.as_ptr(), source[6..].as_ptr()));
    assert_eq!(text.span.slice(source), Some("!!str hello"));
    assert_eq!(text.comments[0].comment.text, " greeting");

    for source in ["!!null", "!!null null", "!!null '~'"] {
        assert_eq!(from_str::<Option<String>>(source).unwrap(), None);
        assert_eq!(from_tag::<Option<Message>>(source).unwrap(), None);
        assert_eq!(from_str::<Option<Tagged<()>>>(source).unwrap(), None);
        let value = from_str::<Tagged<Option<String>>>(source).unwrap();
        assert_eq!(value.tag, "tag:yaml.org,2002:null");
        assert_eq!(value.value, None);
    }

    for source in ["!!float -0", "!!float '-0'"] {
        assert_eq!(
            from_str::<f64>(source).unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
    }
}

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn null_like_strings_and_nulls_remain_distinct() {
    for (source, expected) in [
        ("!!str null", "null"),
        ("!!str Null", "Null"),
        ("!!str NULL", "NULL"),
        ("!!str ~", "~"),
        ("!!str", ""),
        ("! null", "null"),
        ("! ~", "~"),
        ("!", ""),
        ("'null'", "null"),
        ("\"~\"", "~"),
        ("''", ""),
        ("\"\"", ""),
        ("|\n", ""),
        ("|-\n", ""),
        ("|+\n", ""),
        (">\n", ""),
        (">-\n", ""),
        (">+\n", ""),
        ("|-\n  null\n", "null"),
        (">-\n  null\n", "null"),
    ] {
        assert_eq!(
            from_str::<Option<String>>(source).unwrap(),
            Some(expected.into())
        );
        assert_eq!(from_str::<serde_json::Value>(source).unwrap(), expected);
    }

    for source in ["null", "Null", "NULL", "~", "---\n", "!!null ~"] {
        assert_eq!(from_str::<Option<String>>(source).unwrap(), None);
        assert_eq!(
            from_str::<serde_json::Value>(source).unwrap(),
            serde_json::Value::Null
        );
    }

    assert_eq!(
        from_str::<Vec<Option<String>>>("[&n !!null null, *n]").unwrap(),
        [None, None]
    );
}

// https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
#[test]
fn core_tags_still_validate_their_payloads() {
    for source in [
        "!!bool yes",
        "!!int text",
        "!!float text",
        "!!null text",
        "!!str []",
        "!!seq {}",
        "!!map []",
        "!!seq text",
        "{ignored: !!int text}",
    ] {
        assert!(from_str::<IgnoredAny>(source).is_err(), "{source}");
        assert!(from_str::<serde_json::Value>(source).is_err(), "{source}");
    }

    for tag in ["!!int", "!!float", "!!bool"] {
        for value in ["", "null", "~", "wrong"] {
            let source = format!("{tag} {value}");
            assert!(
                from_str::<Option<serde_json::Value>>(&source).is_err(),
                "{source}"
            );
        }
    }

    assert_eq!(
        from_str::<bool>("!!bool yes").unwrap_err().message,
        "scalar does not match its tag"
    );
    assert!(from_str::<u32>("!!str 42").is_err());
    assert!(from_str::<Option<u32>>("!!int null").is_err());
    assert!(from_str::<Vec<u32>>("!!map [1]").is_err());
}

#[test]
fn adapter_roundtrips_every_variant_shape() {
    for (yaml, expected) in [
        ("!Ready", Message::Ready),
        ("!Text \"hello\"", Message::Text("hello".into())),
        ("!Pair [1, true]", Message::Pair(1, true)),
        (
            "!Config {? \"enabled\": true}",
            Message::Config { enabled: true },
        ),
    ] {
        let value = from_tag::<Message>(yaml).unwrap();
        assert_eq!(value, expected);
        assert_eq!(to_string(&YamlTag(value)).unwrap(), format!("{yaml}\n"));
        assert_eq!(
            from_tag::<Message>(&format!("&a {yaml}")).unwrap(),
            expected
        );
    }

    assert_eq!(from_tag::<Message>("Ready").unwrap(), Message::Ready);
    assert_eq!(from_str::<Message>("!!str Ready").unwrap(), Message::Ready);
    assert_eq!(from_tag::<Message>("!!str Ready").unwrap(), Message::Ready);
    assert_eq!(from_tag::<Message>("! Ready").unwrap(), Message::Ready);
    assert_eq!(
        from_tag::<Message>("!!map {Text: !!str hello}").unwrap(),
        Message::Text("hello".into())
    );
    assert_eq!(from_tag::<Message>("!Ready null").unwrap(), Message::Ready);
    assert_eq!(from_tag::<Message>("!Ready ''").unwrap(), Message::Ready);
    assert_eq!(
        from_tag::<Message>("{Text: hello}").unwrap(),
        Message::Text("hello".into())
    );
    for yaml in [
        "!Ready value",
        "!Ready []",
        "!Unknown x",
        "!<tag:example.org,2026:Ready>",
    ] {
        assert!(from_tag::<Message>(yaml).is_err(), "{yaml}");
    }
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
#[serde(transparent)]
struct TaggedNest(#[serde(with = "yaml_tag")] Nest);

#[derive(Debug, PartialEq, Deserialize, Serialize)]
enum Nest {
    End,
    Tuple(u8, Box<TaggedNest>),
}

#[test_case(21; "reported depth")]
#[test_case(31; "serializer depth limit")]
fn nested_tagged_enums_roundtrip(levels: usize) {
    let mut value = TaggedNest(Nest::End);
    for _ in 0..levels {
        value = TaggedNest(Nest::Tuple(0, Box::new(value)));
    }

    let yaml = to_string(&value).unwrap();
    assert_eq!(from_str::<TaggedNest>(&yaml).unwrap(), value);
}

#[test]
fn recursive_tagged_aliases_are_bounded() {
    let error = from_str::<TaggedNest>("&cycle !Tuple [0, *cycle]").unwrap_err();
    assert_eq!(error.message, "deserialization resource limit exceeded");
}

#[test]
fn mixed_enums_buffer_tags_only_when_opted_in() {
    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    enum Mixed {
        Ready,
        Text(String),
        Pair(u8, bool),
        Config {
            enabled: bool,
        },
        #[serde(untagged)]
        Number(u32),
    }

    for (source, expected) in [
        ("!Ready", Mixed::Ready),
        ("!Ready null", Mixed::Ready),
        ("!Text hello", Mixed::Text("hello".into())),
        ("!Text 'null'", Mixed::Text("null".into())),
        ("!Text '42'", Mixed::Text("42".into())),
        ("!Pair [1, true]", Mixed::Pair(1, true)),
        ("!Config {enabled: true}", Mixed::Config { enabled: true }),
        (
            "!Config {enabled: !!bool true}",
            Mixed::Config { enabled: true },
        ),
        ("42", Mixed::Number(42)),
    ] {
        let value = from_tag::<Mixed>(source).unwrap();
        assert_eq!(value, expected);
        let encoded = to_string(&YamlTag(value)).unwrap();
        assert_eq!(from_tag::<Mixed>(&encoded).unwrap(), expected);
        assert_eq!(from_str::<Mixed>(source).is_err(), source.starts_with('!'));
    }

    let values = from_str::<Vec<YamlTag<Mixed>>>("[&a !Text hello, 42, *a]").unwrap();
    assert_eq!(values[0], values[2]);
    for source in [
        "!Ready value",
        "!Ready ''",
        "!Unknown hello",
        "!Pair [1]",
        "!Text []",
        "!Config {enabled: !Bool true}",
    ] {
        assert!(from_tag::<Mixed>(source).is_err(), "{source}");
    }
}

#[test]
fn mixed_enums_cannot_serialize_some_with_a_null_spelling() {
    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    enum Mixed {
        Maybe(Option<String>),
        #[serde(untagged)]
        Number(u32),
    }

    let value = from_tag::<Mixed>("!Maybe 'null'").unwrap();
    assert_eq!(value, Mixed::Maybe(Some("null".into())));
    let error = to_string(&YamlTag(value)).unwrap_err();
    insta::assert_snapshot!(error, @"Some payload would resolve to null under its YAML tag");
}

#[test]
fn adapter_scope_survives_transparent_wrappers_but_stops_at_children() {
    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    enum Outer {
        Inner(Message),
        Explicit(YamlTag<Message>),
    }

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Newtype(Message);

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Config {
        #[serde(with = "astral_yaml_serde::with::yaml_tag")]
        tagged: Option<Newtype>,
        ordinary: Message,
    }

    let source = "tagged: !Text hello\nordinary: {Text: world}";
    let value = from_str::<Config>(source).unwrap();
    let encoded = to_string(&value).unwrap();
    assert!(encoded.contains("!Text"));
    assert!(encoded.contains("{? \"Text\": \"world\"}"));
    assert_eq!(from_str::<Config>(&encoded).unwrap(), value);
    assert!(from_str::<Config>("tagged: !Ready\nordinary: !Ready").is_err());
    let value = from_str::<Config>("tagged: null\nordinary: Ready").unwrap();
    assert_eq!(
        from_str::<Config>(&to_string(&value).unwrap()).unwrap(),
        value
    );

    for source in ["!Inner {Text: hello}", "!Explicit !Text hello"] {
        // The second spelling puts two tags on the same node, which YAML forbids.
        // https://yaml.org/spec/1.2.2/#69-node-properties
        assert_eq!(
            from_tag::<Outer>(source).is_ok(),
            source.starts_with("!Inner")
        );
    }
    let value = from_tag::<Outer>("!Inner {Text: hello}").unwrap();
    assert_eq!(
        from_tag::<Outer>(&to_string(&YamlTag(value)).unwrap()).unwrap(),
        Outer::Inner(Message::Text("hello".into()))
    );
    assert!(to_string(&YamlTag(Outer::Explicit(YamlTag(Message::Ready)))).is_err());
    assert!(from_tag::<Vec<Message>>("[!Ready]").is_err());
    assert!(from_tag::<Message>("!Config {enabled: !Bool true}").is_err());
    assert_eq!(
        from_tag::<Message>("!Config {enabled: !!bool true}").unwrap(),
        Message::Config { enabled: true }
    );
}

#[test]
fn explicit_wrappers_preserve_tags_and_metadata() {
    #[derive(Debug, Deserialize)]
    enum Borrowed<'a> {
        Text(#[serde(borrow)] &'a str),
    }

    let source = "# greeting\n!Text hello # inline\n";
    let value = from_tag::<Spanned<Commented<'_, Message>>>(source).unwrap();
    assert_eq!(value.value.value, Message::Text("hello".into()));
    assert_eq!(value.span.slice(source), Some("!Text hello"));
    assert_eq!(value.comments.len(), 2);

    let Borrowed::Text(text) = from_tag::<Borrowed<'_>>(source).unwrap();
    assert!(std::ptr::eq(text.as_ptr(), source[17..].as_ptr()));
    assert_eq!(
        from_str::<Tagged<String>>("!Text hello").unwrap().tag,
        "!Text"
    );
    assert_eq!(
        from_str::<Option<Tagged<u32>>>("!!int '42'")
            .unwrap()
            .unwrap()
            .value,
        42
    );
    assert!(
        to_string(&Tagged {
            tag: "!Outer".into(),
            value: YamlTag(Message::Ready)
        })
        .is_err()
    );
}

#[test]
fn renamed_variants_validate_tag_names() {
    #[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
    enum Renamed {
        #[serde(rename = "some-name", alias = "old-name")]
        Name,
        #[serde(rename = "a,b")]
        Punctuation,
        #[serde(rename = "not a URI")]
        Invalid,
        #[serde(rename = "")]
        Empty,
    }

    assert_eq!(from_tag::<Renamed>("!old-name").unwrap(), Renamed::Name);
    assert_eq!(to_string(&YamlTag(Renamed::Name)).unwrap(), "!some-name\n");
    // The verbatim spelling preserves the comma in the tag name. A shorthand suffix excludes commas.
    // https://yaml.org/spec/1.2.2/#691-node-tags
    assert_eq!(
        to_string(&YamlTag(Renamed::Punctuation)).unwrap(),
        "!<!a,b>\n"
    );
    assert_eq!(
        from_tag::<Renamed>("!<!a,b>").unwrap(),
        Renamed::Punctuation
    );
    let keys = BTreeMap::from([
        (YamlTag(Renamed::Name), 1),
        (YamlTag(Renamed::Punctuation), 2),
    ]);
    let yaml = to_string(&keys).unwrap();
    assert_eq!(
        from_str::<BTreeMap<YamlTag<Renamed>, u8>>(&yaml).unwrap(),
        keys
    );

    assert!(to_string(&YamlTag(Renamed::Invalid)).is_err());
    assert!(to_string(&YamlTag(Renamed::Empty)).is_err());

    let error = yaml_tag::deserialize::<Message, _>(serde::de::value::U8Deserializer::<
        serde::de::value::Error,
    >::new(1))
    .unwrap_err();
    assert!(error.to_string().contains("an enum with YAML tags enabled"));
}

#[derive(Debug)]
struct BufferedMap;

impl<'de> Deserialize<'de> for BufferedMap {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor;

        impl<'de> serde::de::Visitor<'de> for MapVisitor {
            type Value = BufferedMap;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a buffered map")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<BufferedMap, A::Error> {
                assert_eq!(map.size_hint(), Some(1));
                let key = map.next_key::<String>()?.unwrap();
                if key == "partial" {
                    return Ok(BufferedMap);
                }

                if key == "key" {
                    map.next_key::<String>()?;
                }

                map.next_value::<u8>()?;
                assert_eq!(map.size_hint(), Some(0));
                if key == "value" {
                    map.next_value::<u8>()?;
                }

                assert!(map.next_key::<String>()?.is_none());
                Ok(BufferedMap)
            }
        }

        deserializer.deserialize_any(MapVisitor)
    }
}

#[test_case("!normal 1" => Ok(()); "consumed")]
#[test_case(
    "!partial 1"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | !partial 1
      | ^^^^^^^^^^ $: tagged mapping was not fully consumed
    ");
    "partial"
)]
#[test_case(
    "!key 1"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | !key 1
      | ^^^^^^ $: mapping key has no value
    ");
    "extra key"
)]
#[test_case(
    "!value 1"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | !value 1
      | ^^^^^^^^ $: mapping value has no key
    ");
    "extra value"
)]
fn tag_buffering_enforces_map_consumption(source: &str) -> Result<(), String> {
    from_tag::<BufferedMap>(source)
        .map(|_| ())
        .map_err(|error| diagnostic_snapshot(source, error))
}

#[test]
fn recursive_opt_in_remains_bounded() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code)]
    enum Recursive {
        Children(Vec<YamlTag<Recursive>>),
    }

    let error = from_tag::<Recursive>("&self !Children [*self]").unwrap_err();
    assert!(error.message.contains("resource limit"));
}
