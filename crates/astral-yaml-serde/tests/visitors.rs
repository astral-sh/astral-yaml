use test_case::test_case;

mod support;

use astral_yaml_dev::diagnostic_snapshot;
use astral_yaml_serde::{Error, ErrorKind, Tagged, Value, from_str, to_string};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::{self, SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU8;
use support::YamlTag;

// A YAML integer can exceed the range of the requested native type.
// https://yaml.org/spec/1.2.2/#10213-integer
#[test]
fn every_integer_width_checks_its_boundaries() {
    macro_rules! check {
        ($($ty:ty),*) => {
            $(
                for value in [<$ty>::MIN, 0, <$ty>::MAX] {
                    let yaml = to_string(&value).unwrap();
                    assert_eq!(from_str::<$ty>(&yaml).unwrap(), value);
                    let tree = from_str::<Value>(&yaml).unwrap();
                    assert_eq!(<$ty>::deserialize(&tree).unwrap(), value);
                }

                assert!(from_str::<$ty>(&format!("{}0", <$ty>::MAX)).is_err());
                assert!(from_str::<$ty>("true").is_err());
            )*
        };
    }

    check!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);
}

#[test]
fn numeric_and_type_errors_are_located() {
    from_str::<()>("!!null null").unwrap();

    // The core schema recognizes hexadecimal integers and decimal floats.
    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    let errors = ["text", "[]", "!!float 0xff", "!!float '1e999'"].map(|source| {
        let error = from_str::<f64>(source).unwrap_err();
        diagnostic_snapshot(source, error)
    });
    insta::assert_snapshot!(errors.join("\n\n"), @"
      |
    1 | text
      | ^^^^ $: invalid type: string, expected f64

      |
    1 | []
      | ^^ $: invalid type: sequence, expected f64

      |
    1 | !!float 0xff
      |         ^^^^ scalar does not match its tag

      |
    1 | !!float '1e999'
      |         ^^^^^^^ float out of range
    ");
}

#[test_case(0.0)]
#[test_case(-0.0)]
#[test_case(42.0)]
#[test_case(f32::INFINITY)]
#[test_case(f32::NEG_INFINITY)]
fn float32_round_trip(value: f32) {
    let source = to_string(&value).unwrap();
    assert_eq!(from_str::<f32>(&source).unwrap().to_bits(), value.to_bits());
}

#[test]
fn float32_nan_round_trip() {
    assert!(
        from_str::<f32>(&to_string(&f32::NAN).unwrap())
            .unwrap()
            .is_nan()
    );
}

#[derive(Debug, PartialEq)]
struct Bytes(Vec<u8>);

impl Serialize for Bytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

struct BytesVisitor;

impl<'de> Visitor<'de> for BytesVisitor {
    type Value = Bytes;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bytes or a sequence of bytes")
    }

    fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Bytes, E> {
        Ok(Bytes(bytes.to_vec()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Bytes, A::Error> {
        let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));

        while let Some(byte) = seq.next_element()? {
            bytes.push(byte);
        }

        Ok(Bytes(bytes))
    }
}

impl<'de> Deserialize<'de> for Bytes {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_byte_buf(BytesVisitor)
    }
}

fn from_str_in_visits<'de, T: Deserialize<'de>>(source: &'de str, visits: usize) -> T {
    let budget = astral_yaml::Budget::new(visits);
    let stream = astral_yaml::parse(source).unwrap();
    let value = astral_yaml_serde::from_stream_with_work_budget(&stream, &budget).unwrap();
    assert_eq!(budget.remaining(), 0);
    value
}

#[test_case("abc", 1; "plain")]
#[test_case("'abc'", 1; "quoted")]
#[test_case("\"a\\u0062c\"", 1; "escaped")]
#[test_case("[97, 98, 99]", 4; "sequence")]
#[test_case("!!str abc", 1; "explicit string")]
#[test_case("!!seq [97, 98, 99]", 4; "explicit sequence")]
#[test_case("! abc", 1; "non-specific tag")]
fn byte_representations_visit_each_node_once(source: &str, visits: usize) {
    let bytes = from_str_in_visits::<Bytes>(source, visits);
    assert_eq!(bytes, Bytes(b"abc".to_vec()));
    let tree = from_str::<Value>(source).unwrap();
    assert_eq!(Bytes::deserialize(&tree).unwrap(), bytes);
}

#[test]
fn bytes_borrow_or_decode_as_needed() {
    assert_eq!(
        from_str_in_visits::<Tagged<Bytes>>("!Bytes 7", 2).value,
        Bytes(b"7".to_vec())
    );

    let source = "'abc'";
    let borrowed: &[u8] = from_str(source).unwrap();
    assert_eq!(borrowed, b"abc");
    assert!(std::ptr::eq(borrowed.as_ptr(), source[1..].as_ptr()));
    assert!(from_str::<&[u8]>("\"a\\nb\"").is_err());

    let value: Value = from_str(source).unwrap();
    assert_eq!(<&[u8]>::deserialize(&value).unwrap(), b"abc");

    for bytes in [vec![], vec![0, 1, 128, 255]] {
        let value = Bytes(bytes);
        assert_eq!(
            from_str::<Bytes>(&to_string(&value).unwrap()).unwrap(),
            value
        );
    }

    for source in ["[256]", "{}", "!!int 7"] {
        assert!(from_str::<Bytes>(source).is_err());
    }
}

#[derive(Debug, Deserialize, PartialEq)]
struct Known {
    known: u8,
}

#[test_case("0x100000000000000000000000000000000"; "plain integer value")]
#[test_case("{[1e309]: a}"; "float in a mapping key")]
fn ignored_fields_reject_numbers_outside_parser_limits(extra: &str) {
    let source = format!("known: 1\nextra: {extra}\n");
    let error = from_str::<Known>(&source).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Syntax);
    assert_eq!(error.path, None);

    #[cfg(feature = "editable")]
    {
        let editable_error = astral_yaml_serde::EditableYaml::parse(&source).unwrap_err();
        assert_eq!(editable_error.kind, error.kind);
        assert_eq!(editable_error.location, error.location);
    }
}

#[test]
fn ignored_fields_still_validate_their_values() {
    let value = from_str::<Known>("known: 1\nextra: [null, {a: true}]").unwrap();
    assert_eq!(value, Known { known: 1 });
    let tree = from_str::<Value>("known: 1\nextra: !Note text").unwrap();
    assert_eq!(Known::deserialize(&tree).unwrap(), value);

    // Mapping keys must be unique and explicit core tags must match their content.
    // The cyclic sequence exercises the Serde traversal limit.
    // https://yaml.org/spec/1.2.2/#3213-node-comparison
    // https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
    for source in [
        "known: 1\nextra: {a: 1, a: 2}",
        "known: 1\nextra: !!int invalid",
        "known: 1\nextra: !!float 0xff",
        "known: 1\nextra: !!str []",
        "known: 1\nextra: &a [*a]",
    ] {
        assert!(from_str::<Known>(source).is_err(), "{source}");
    }
}

#[derive(Debug, Deserialize, PartialEq)]
enum Variant {
    Unit,
    Tuple(u8, u8),
    Struct { field: u8 },
}

#[test]
fn enum_payloads_and_aliases() {
    assert_eq!(
        support::from_tag::<Variant>("{Unit: null}").unwrap(),
        Variant::Unit
    );
    assert_eq!(from_str_in_visits::<Variant>("Unit", 1), Variant::Unit);
    assert_eq!(
        from_str_in_visits::<Variant>("{Tuple: [1, 2]}", 5),
        Variant::Tuple(1, 2)
    );
    // https://yaml.org/spec/1.2.2/#71-alias-nodes
    assert_eq!(
        from_str::<Vec<YamlTag<Variant>>>("[&a !Unit, *a]").unwrap(),
        [YamlTag(Variant::Unit), YamlTag(Variant::Unit)]
    );

    for source in [
        "{Unit: 1}",
        "!Unit []",
        "{[a]: b}",
        "!!bool Unit",
        "!!str {Unit: null}",
    ] {
        assert!(from_str::<Variant>(source).is_err(), "{source}");
    }
}

#[test_case("null", from_str::<bool> => "invalid type: null, expected a boolean"; "boolean")]
#[test_case("true", from_str::<()> => "invalid type: boolean, expected unit"; "unit")]
#[test_case("'1.0'", from_str::<f32> => "invalid type: string, expected f32"; "quoted float")]
#[test_case(
    "''", from_str::<char> => "invalid value: empty string, expected a character";
    "empty string"
)]
#[test_case(
    "ab", from_str::<char> => "invalid value: string with multiple characters, expected a character";
    "multiple characters"
)]
#[test_case("false", from_str::<Vec<u8>> => "invalid type: boolean, expected a sequence"; "sequence")]
#[test_case("1", from_str::<BTreeMap<String, u8>> => "invalid type: integer, expected a map"; "map")]
#[test_case(
    "{}", from_str::<Variant>
    => "invalid length 0, expected enum Variant (a variant name or a single-entry mapping)";
    "empty enum mapping"
)]
#[test_case(
    "[bad, 2, 3]", from_str::<(u8, u8)> => "invalid type: string, expected u8";
    "invalid item before extra item"
)]
#[test_case(
    "{}", from_str::<Bytes> => "invalid type: mapping, expected bytes or a sequence of bytes";
    "custom visitor"
)]
#[test_case(
    "Ok", from_str::<Result<u16, String>> => "invalid type: unit variant, expected newtype variant";
    "missing newtype payload"
)]
#[test_case(
    "Tuple", from_str::<Variant> => "invalid type: unit variant, expected tuple variant";
    "missing tuple payload"
)]
#[test_case(
    "Struct", from_str::<Variant> => "invalid type: unit variant, expected struct variant";
    "missing struct payload"
)]
fn type_errors_describe_the_destination<'de, T: fmt::Debug>(
    source: &'de str,
    parse: fn(&'de str) -> Result<T, Error>,
) -> String {
    parse(source).unwrap_err().message
}

type Servers = BTreeMap<String, Vec<BTreeMap<String, u16>>>;

#[test_case("servers:\n  - port: http", from_str::<Servers> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | servers:
2 |   - port: http
  |           ^^^^ $["servers"][0]["port"]: invalid type: string, expected u16
"#); "nested port")]
// An alias denotes the anchored scalar.
// https://yaml.org/spec/1.2.2/#71-alias-nodes
#[test_case("[&port http, *port]", from_str::<(String, u16)> => with |diagnostic| insta::assert_snapshot!(diagnostic, @"
  |
1 | [&port http, *port]
  |        ^^^^ $[1]: invalid type: string, expected u16
"); "alias target")]
#[test_case("{Tuple: [1, 2, 3]}", from_str::<Variant> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | {Tuple: [1, 2, 3]}
  |         ^^^^^^^^^ $["Tuple"]: invalid length 3, expected a tuple of size 2
"#); "extra tuple variant item")]
#[test_case("[1, 0, 3]", from_str::<Vec<NonZeroU8>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @"
  |
1 | [1, 0, 3]
  |     ^ $[1]: invalid value: integer `0`, expected a nonzero u8
"); "sequence item")]
#[test_case("{1: a, 0: b}", from_str::<BTreeMap<NonZeroU8, String>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @"
  |
1 | {1: a, 0: b}
  |        ^ $.key_at(1): invalid value: integer `0`, expected a nonzero u8
"); "mapping key")]
#[test_case("{limit: [1, 0]}", from_str::<BTreeMap<String, Vec<NonZeroU8>>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | {limit: [1, 0]}
  |             ^ $["limit"][1]: invalid value: integer `0`, expected a nonzero u8
"#); "nested value")]
#[test_case("{limit: 0}", from_str::<BTreeMap<String, NonZeroU8>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | {limit: 0}
  |         ^ $["limit"]: invalid value: integer `0`, expected a nonzero u8
"#); "mapping value")]
#[test_case("{Ok: 0}", from_str::<Result<NonZeroU8, String>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | {Ok: 0}
  |      ^ $["Ok"]: invalid value: integer `0`, expected a nonzero u8
"#); "variant payload")]
#[test_case("{Other: 1}", from_str::<Result<NonZeroU8, String>> => with |diagnostic| insta::assert_snapshot!(diagnostic, @r#"
  |
1 | {Other: 1}
  |  ^^^^^ $["Other"]: unknown variant `Other`, expected `Ok` or `Err`
"#); "unknown variant")]
#[test_case("[&n 0, *n]", from_str::<(u8, NonZeroU8)> => with |diagnostic| insta::assert_snapshot!(diagnostic, @"
  |
1 | [&n 0, *n]
  |        ^^ $[1]: invalid value: integer `0`, expected a nonzero u8
"); "alias use")]
fn visitor_errors_point_to_the_rejected_value<'de, T: fmt::Debug>(
    source: &'de str,
    parse: fn(&'de str) -> Result<T, Error>,
) -> String {
    diagnostic_snapshot(source, parse(source).unwrap_err())
}

// Custom visitors exercise consumption and access-order contracts.
#[derive(Debug)]
struct ProtocolMap;

impl<'de> Deserialize<'de> for ProtocolMap {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MapVisitor;

        impl<'de> Visitor<'de> for MapVisitor {
            type Value = ProtocolMap;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a mapping")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                if map.size_hint() == Some(0) {
                    map.next_value::<u8>()?;
                }

                while let Some(key) = map.next_key::<String>()? {
                    if key == "partial" {
                        return Ok(ProtocolMap);
                    }

                    if key == "key" {
                        map.next_key::<String>()?;
                    }

                    map.next_value::<u8>()?;
                }

                Ok(ProtocolMap)
            }
        }

        deserializer.deserialize_map(MapVisitor)
    }
}

#[test_case("{normal: 1}" => Ok(()); "consumed")]
#[test_case(
    "{}"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | {}
      | ^^ $: mapping value requested before key
    ");
    "value before key"
)]
#[test_case(
    "{key: 1}"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | {key: 1}
      | ^^^^^^^^ $: mapping value was not consumed
    ");
    "unconsumed value"
)]
#[test_case(
    "{partial: 1}"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | {partial: 1}
      | ^^^^^^^^^^^^ $: mapping was not fully consumed
    ");
    "unconsumed mapping"
)]
#[test_case(
    "[]"
    => with |result| insta::assert_snapshot!(Result::unwrap_err(result), @"
      |
    1 | []
      | ^^ $: invalid type: sequence, expected a mapping
    ");
    "wrong type"
)]
fn map_visitors_must_follow_the_protocol(source: &str) -> Result<(), String> {
    let direct = from_str::<ProtocolMap>(source);
    let value = from_str::<Value>(source).unwrap();
    let stored = ProtocolMap::deserialize(&value);
    assert_eq!(
        stored.as_ref().err().map(|error| &error.message),
        direct.as_ref().err().map(|error| &error.message),
    );
    direct
        .map(|_| ())
        .map_err(|error| diagnostic_snapshot(source, error))
}

#[derive(Debug)]
struct ProtocolSeq;

impl<'de> Deserialize<'de> for ProtocolSeq {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SeqVisitor;

        impl<'de> Visitor<'de> for SeqVisitor {
            type Value = ProtocolSeq;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a sequence")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while let Some(byte) = seq.next_element::<u8>()? {
                    if byte == 255 {
                        break;
                    }
                }

                Ok(ProtocolSeq)
            }
        }

        deserializer.deserialize_seq(SeqVisitor)
    }
}

#[test]
fn sequence_visitors_must_consume_all_elements() {
    from_str::<ProtocolSeq>("[1, 2, 3]").unwrap();
    assert_eq!(
        from_str::<ProtocolSeq>("[255, 0]").unwrap_err().message,
        "sequence was not fully consumed"
    );
    assert_eq!(
        from_str::<ProtocolSeq>("{}").unwrap_err().message,
        "invalid type: mapping, expected a sequence"
    );
}

struct BadSerializer(u8);

impl Serialize for BadSerializer {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0 == 3 {
            return Err(ser::Error::custom("custom failure"));
        }

        let mut map = serializer.serialize_map(Some(1))?;
        if self.0 == 4 {
            map.serialize_entry("a", &1)?;
        } else if self.0 == 0 {
            map.serialize_value(&1)?;
        } else {
            map.serialize_key("a")?;
            if self.0 == 1 {
                map.serialize_key("b")?;
            }
        }

        map.end()
    }
}

#[test]
fn large_map_hints_do_not_overflow_before_the_first_value() {
    struct LargeMap<T>(T);

    impl<T: Serialize> Serialize for LargeMap<T> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.collect_map((0..usize::MAX).map(|key| (key, &self.0)))
        }
    }

    // The first value fails after both mappings have supplied their size hints.
    let error = to_string(&LargeMap(LargeMap(BadSerializer(3)))).unwrap_err();
    assert_eq!(error.message, "custom failure");
}

#[test]
fn map_serializers_must_follow_the_protocol() {
    assert_eq!(to_string(&BadSerializer(4)).unwrap(), "a: 1\n");

    for (mode, expected) in [
        (0, "mapping value has no key"),
        (1, "mapping key has no value"),
        (2, "mapping key has no value"),
        (3, "custom failure"),
    ] {
        let error = to_string(&BadSerializer(mode)).unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert!(error.location.is_none());
        let _: &dyn std::error::Error = &error;
    }

    let error: Error = de::Error::custom("custom deserialization failure");
    assert_eq!(error.message, "custom deserialization failure");
}

#[derive(Debug)]
struct Recursive;

impl<'de> Deserialize<'de> for Recursive {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NewtypeVisitor;

        impl<'de> Visitor<'de> for NewtypeVisitor {
            type Value = Recursive;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a recursive newtype")
            }

            fn visit_newtype_struct<D: de::Deserializer<'de>>(
                self,
                de: D,
            ) -> Result<Self::Value, D::Error> {
                Recursive::deserialize(de)
            }
        }

        deserializer.deserialize_newtype_struct("Recursive", NewtypeVisitor)
    }
}

#[test]
fn recursive_newtype_visitors_are_bounded() {
    assert_eq!(
        from_str::<Recursive>("null").unwrap_err().message,
        "deserialization resource limit exceeded"
    );
}

enum FailedField {
    Element,
    Key,
    Value,
}

impl Serialize for FailedField {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let invalid = [Tagged {
            tag: "tag:yaml.org,2002:bool".into(),
            value: 3,
        }];
        match self {
            Self::Element => {
                let mut seq = serializer.serialize_seq(None)?;
                if seq.serialize_element(&invalid).is_err() {
                    let _ = seq.serialize_element(&0);
                }
                seq.end()
            }
            Self::Key => {
                let mut map = serializer.serialize_map(None)?;
                if map.serialize_key(&invalid).is_err() {
                    let _ = map.serialize_entry("fallback", &0);
                }
                map.end()
            }
            Self::Value => {
                let mut map = serializer.serialize_map(None)?;
                map.serialize_key("key")?;
                if map.serialize_value(&invalid).is_err() {
                    let _ = map.serialize_value(&0);
                }
                map.end()
            }
        }
    }
}

#[test_case(&FailedField::Element; "sequence element")]
#[test_case(&FailedField::Key; "mapping key")]
#[test_case(&FailedField::Value; "mapping value")]
fn handled_field_errors_cannot_publish_partial_yaml(field: &FailedField) {
    assert_eq!(
        to_string(field).unwrap_err().message,
        "collection serialization already failed"
    );
}
