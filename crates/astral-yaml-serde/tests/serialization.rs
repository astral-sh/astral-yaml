use test_case::test_case;

use std::collections::BTreeMap;
use std::fmt::Debug;

use astral_yaml_serde::{Tagged, from_str, to_string};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

fn roundtrip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let yaml = to_string(value).unwrap();
    assert_eq!(&from_str::<T>(&yaml).unwrap(), value, "{yaml:?}");
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
struct Text(String);

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test_case(""; "empty")]
#[test_case("null"; "lowercase")]
#[test_case("Null"; "title case")]
#[test_case("NULL"; "uppercase")]
#[test_case('~'; "tilde")]
#[test_case((); "unit")]
#[test_case(None::<u8>; "nested option")]
#[test_case(Text("null".into()); "newtype")]
fn application_tag_rejects_some_that_would_read_as_none<T: Serialize>(payload: T) {
    let value = Tagged {
        tag: "!Maybe".into(),
        value: Some(payload),
    };
    assert_eq!(
        to_string(&value).unwrap_err().message,
        "Some payload would resolve to null under its YAML tag"
    );
}

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test_case("!", None; "non-specific tag requires a string")]
#[test_case("tag:yaml.org,2002:str", None; "string tag cannot represent None")]
#[test_case("tag:yaml.org,2002:null", Some("null"); "null tag cannot represent Some")]
fn core_tags_must_preserve_the_optional_payload(tag: &str, payload: Option<&str>) {
    let value = Tagged {
        tag: tag.into(),
        value: payload,
    };
    assert!(to_string(&value).is_err());
}

#[test]
fn null_tag_can_represent_none() {
    roundtrip(&Tagged {
        tag: "tag:yaml.org,2002:null".into(),
        value: None::<String>,
    });
}

#[test_case("!", Some("null".to_owned()); "non-specific tag")]
#[test_case("tag:yaml.org,2002:str", Some("null".to_owned()); "string tag")]
#[test_case("!Text", Text("null".into()); "newtype without option")]
#[test_case("!Maybe", None::<String>; "absent")]
#[test_case("!Maybe", Some("NuLl".to_owned()); "present")]
#[test_case("!Maybe", Some(vec![Some("null".to_owned())]); "untagged child")]
fn tagged_options_roundtrip<T: Serialize + DeserializeOwned + PartialEq + Debug>(
    tag: &str,
    value: T,
) {
    roundtrip(&Some(Tagged {
        tag: tag.to_owned(),
        value,
    }));
}

#[test]
fn tagged_enum_newtypes_distinguish_strings_from_options() {
    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    enum Message {
        Text(String),
        Maybe(Option<String>),
    }

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Envelope(#[serde(with = "astral_yaml_serde::with::yaml_tag")] Message);

    roundtrip(&Envelope(Message::Text("null".into())));
    roundtrip(&Envelope(Message::Maybe(None)));
    let value = Envelope(Message::Maybe(Some("null".into())));
    assert!(to_string(&value).is_err());
}

// https://yaml.org/spec/1.2.2/#51-character-set
// https://yaml.org/spec/1.2.2/#57-escaped-characters
#[test]
fn every_unicode_scalar_survives_serialization() {
    let mut chunk = String::new();

    for codepoint in 0..=0x0010_ffff {
        if let Some(character) = char::from_u32(codepoint) {
            chunk.push(character);
        }

        if codepoint % 1024 == 1023 {
            roundtrip(&chunk);
            chunk.clear();
        }
    }

    assert_eq!(chunk, "");
}

// YAML leaves precision to the implementation. Both native widths preserve the
// bits of non-NaN values, including the sign of zero.
// https://yaml.org/spec/1.2.2/#10214-floating-point
#[test_case(0; "positive")]
#[test_case(1 << 63; "negative")]
fn f64_exponents_and_mantissas_roundtrip(sign: u64) {
    for exponent in 0..=0x7ff {
        for mantissa in [0, 1, (1 << 51) - 1, 1 << 51, (1 << 52) - 1] {
            let value = f64::from_bits(sign | (exponent << 52) | mantissa);
            let yaml = to_string(&value).unwrap();
            let decoded = from_str::<f64>(&yaml).unwrap();

            if value.is_nan() {
                assert!(decoded.is_nan());
            } else {
                assert_eq!(decoded.to_bits(), value.to_bits(), "{yaml:?}");
            }
        }
    }
}

#[test_case(0; "positive")]
#[test_case(1 << 31; "negative")]
fn f32_exponents_and_mantissas_roundtrip(sign: u32) {
    for exponent in 0..=0xff {
        for mantissa in [0, 1, (1 << 22) - 1, 1 << 22, (1 << 23) - 1] {
            let value = f32::from_bits(sign | (exponent << 23) | mantissa);
            let yaml = to_string(&value).unwrap();
            let decoded = from_str::<f32>(&yaml).unwrap();

            if value.is_nan() {
                assert!(decoded.is_nan());
            } else {
                assert_eq!(decoded.to_bits(), value.to_bits(), "{yaml:?}");
            }
        }
    }
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
#[test]
fn complex_and_long_keys_roundtrip() {
    roundtrip(&BTreeMap::from([
        (
            vec!["one".to_owned(), "two".to_owned()],
            vec![Some(1), None],
        ),
        (vec![], vec![]),
    ]));
    roundtrip(&BTreeMap::from([
        (BTreeMap::from([("nested".to_owned(), 1)]), true),
        (BTreeMap::new(), false),
    ]));
    roundtrip(&BTreeMap::from([
        ("é".repeat(1025), "multibyte".to_owned()),
        ("a".repeat(4096), "long".to_owned()),
    ]));
    roundtrip(&[i128::MIN, i128::MAX, 0]);
    roundtrip(&[u128::MIN, u128::MAX]);
}

// https://yaml.org/spec/1.2.2/#flow-mapping-implicit-keys
#[test]
fn long_tuple_variant_names_use_explicit_keys() {
    use serde::ser::SerializeTupleVariant;

    fn variant_name() -> &'static str {
        str::from_utf8(&[b'x'; 1025]).unwrap()
    }

    struct Pair(u8, u8);

    impl Serialize for Pair {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            let mut tuple = serializer.serialize_tuple_variant("Value", 0, variant_name(), 2)?;
            tuple.serialize_field(&self.0)?;
            tuple.serialize_field(&self.1)?;
            tuple.end()
        }
    }

    let yaml = to_string(&Pair(1, 2)).unwrap();
    assert!(yaml.starts_with("? "));
    let decoded: BTreeMap<&str, (u8, u8)> = from_str(&yaml).unwrap();
    assert_eq!(decoded, BTreeMap::from([(variant_name(), (1, 2))]));
}

#[test]
fn shared_policy_fixtures() {
    use astral_yaml_serde::{
        CollectionStyle, ListIndentation, QuotingStyle, SerializationPolicy, Value,
        to_string_with_policy,
    };

    type Cases = BTreeMap<String, BTreeMap<String, String>>;
    #[derive(Deserialize)]
    struct Fixture {
        input: Value,
        block: Cases,
        flow: Cases,
    }
    let fixture: Fixture = from_str(include_str!("support/policy.yaml")).unwrap();
    for (collection_style, cases) in [
        (CollectionStyle::Block, fixture.block),
        (CollectionStyle::Flow, fixture.flow),
    ] {
        for (quoting_style, quoting) in [
            (QuotingStyle::Default, "default"),
            (QuotingStyle::Always, "always"),
        ] {
            for (list_indentation, indent) in [
                (ListIndentation::Default, "default"),
                (ListIndentation::MatchParent, "match_parent"),
            ] {
                let policy = SerializationPolicy {
                    collection_style,
                    quoting_style,
                    list_indentation,
                };
                let yaml = to_string_with_policy(&fixture.input, policy).unwrap();
                assert_eq!(yaml, cases[quoting][indent]);
                assert_eq!(from_str::<Value>(&yaml).unwrap(), fixture.input);
            }
        }
    }
}
