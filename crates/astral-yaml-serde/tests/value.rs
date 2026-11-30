use astral_yaml::Budget;
use astral_yaml_serde::{
    DeserializationPolicy, Mapping, Spanned, Tagged, Value, from_str, from_str_with_policy,
    to_string,
};
use serde::Deserialize;
use test_case::test_case;

fn roundtrip(source: &str) -> String {
    let value = from_str::<Value>(source).unwrap();
    let serialized = to_string(&value).unwrap();
    assert_eq!(from_str::<Value>(&serialized).unwrap(), value);
    assert_eq!(Value::deserialize(&value).unwrap(), value);
    serialized
}

fn tagged(tag: &str, value: Value) -> Value {
    Value::Tagged(Box::new(Tagged {
        tag: tag.to_owned(),
        value,
    }))
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case("{{a: 1, b: 2}: .nan}", "{{b: 2, a: 1}: .nan}", true; "mapping order in keys")]
#[test_case("{a: 1}", "{a: 2}", false; "different value")]
#[test_case("{a: 1}", "{}", false; "different length")]
#[test_case("[1, 2]", "[2, 1]", false; "sequence order")]
#[test_case("1", "1.0", false; "different numeric type")]
#[test_case("-0", "0", true; "signed and unsigned zero")]
#[test_case("-1", "1", false; "signed and unsigned magnitude")]
#[test_case("-0.0", "0.0", true; "float zeros")]
#[test_case(".inf", ".nan", false; "infinity and NaN")]
#[test_case("!Left true", "!Right true", false; "different application tags")]
fn equality(left: &str, right: &str, expected: bool) {
    let left = from_str::<Value>(left).unwrap();
    let right = from_str::<Value>(right).unwrap();
    assert_eq!((left == right, right == left), (expected, expected));
}

// https://yaml.org/spec/1.2.2/#3213-node-comparison
#[test_case(Value::Integer(42), Value::Unsigned(42); "integer signedness")]
#[test_case(Value::Float(-0.0), Value::Float(0.0); "signed zero")]
#[test_case(Value::Float(-f64::NAN), Value::Float(f64::NAN); "nan payloads")]
#[test_case(from_str("{a: 1, b: 2}").unwrap(), from_str("{b: 2, a: 1}").unwrap(); "mapping order")]
fn equal_keys_replace_the_previous_value(first: Value, second: Value) {
    let mut mapping: Mapping = from_str("{}").unwrap();
    assert!(mapping.is_empty());
    mapping.insert(first, Value::Bool(true));
    assert_eq!(mapping.insert(second, Value::Null), Some(Value::Bool(true)));
}

#[test]
fn mapping_edits_roundtrip() {
    let mut mapping: Mapping = from_str("{z: 1, remove: null, a: 2, b: 3}").unwrap();
    mapping.insert(Value::String("z".into()), Value::Unsigned(4));
    assert_eq!(mapping.remove("remove"), Some(Value::Null));
    for (_, value) in &mut mapping {
        *value = Value::Unsigned(value.as_u128().unwrap() + 1);
    }

    let yaml = to_string(&mapping).unwrap();
    #[cfg(feature = "preserve_order")]
    insta::assert_snapshot!(yaml, @r#"{? "z": 5, ? "a": 3, ? "b": 4}"#);
    let value: Value = from_str(&yaml).unwrap();
    let decoded = Mapping::deserialize(&value).unwrap();
    assert_eq!(decoded, mapping);
    assert_eq!(decoded.get("z"), Some(&Value::Unsigned(5)));
}

#[test]
fn collecting_repeated_keys_keeps_the_last_value() {
    let last = (Value::Integer(-1), Value::Bool(true));
    let mapping = Mapping::from(vec![(Value::Integer(-1), Value::Null), last.clone()]);
    assert!(mapping.into_iter().eq([last]));
}

#[test]
fn mapping_rejects_duplicate_keys_from_other_deserializers() {
    let error = serde_json::from_str::<Mapping>(r#"{"x": 1, "x": 2}"#).unwrap_err();
    insta::assert_snapshot!(error, @"duplicate mapping key at line 1 column 16");
}

#[test_case("text")]
#[test_case("null")]
#[test_case("[[key, value]]")]
fn mapping_requires_a_map(source: &str) {
    assert!(from_str::<Mapping>(source).is_err());
    let value: Value = from_str(source).unwrap();
    assert!(Mapping::deserialize(&value).is_err());
}

// https://yaml.org/spec/1.2.2/#691-node-tags
#[test]
fn tagged_values_keep_the_expanded_name_and_scalar_text() {
    let source = "%TAG !app! tag:example.org,2026:\n--- !app!config [&ports !Ports [&port !Port 080, *port], *ports]";
    insta::assert_snapshot!(roundtrip(source), @r#"!<tag:example.org,2026:config> [!Ports [!Port "080", !Port "080"], !Ports [!Port "080", !Port "080"]]"#);
}

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test]
fn core_values_roundtrip_in_mapping_keys_and_values() {
    let source = "{!Port 080: one, !Port 80: two, [0, ! 4]: !!int '0x2a', {right: 2, left: 1}: [-.inf, .inf, .nan]}";
    let yaml = roundtrip(source);
    if cfg!(feature = "preserve_order") {
        insta::assert_snapshot!(yaml, @r#"{? !Port "080": "one", ? !Port "80": "two", ? [0, "4"]: 42, ? {? "right": 2, ? "left": 1}: [-.inf, .inf, .nan]}"#);
    }
}

#[test_case(&tagged("tag:yaml.org,2002:str", Value::String("text".into())), "expected an application YAML tag"; "explicit core tag")]
#[test_case(&tagged("!", Value::String("text".into())), "expected an application YAML tag"; "non specific tag")]
#[test_case(&tagged("!Port", Value::Unsigned(80)), "a tagged YAML value requires a string, sequence, or mapping payload"; "integer payload")]
#[test_case(&tagged("!Outer", tagged("!Inner", Value::Sequence(vec![]))), "a tagged YAML value requires a string, sequence, or mapping payload"; "multiple tags on the same node")]
fn serializing_invalid_tags(value: &Value, message: &str) {
    assert_eq!(to_string(value).unwrap_err().message, message);
}

#[test]
fn tagged_value_in_a_serde_option() {
    let value = from_str::<Option<Value>>("!Port 080").unwrap();
    assert_eq!(value, Some(tagged("!Port", Value::String("080".into()))));
    let value = value.unwrap();
    let payload = Option::<Tagged<&str>>::deserialize(&value)
        .unwrap()
        .unwrap();
    insta::assert_snapshot!(format!("{} {:?}", payload.tag, payload.value), @r#"!Port "080""#);
    assert_eq!(Tagged::<u8>::deserialize(&value).unwrap().value, 80);
    insta::assert_snapshot!(Tagged::<&str>::deserialize(&Value::Null).unwrap_err(), @"expected an explicit YAML tag");
    insta::assert_snapshot!(Spanned::<Value>::deserialize(&value).unwrap_err(), @"a YAML value has no source metadata");
}

#[test]
fn untagged_strings_do_not_coerce_to_integers() {
    let value = from_str::<Value>("'080'").unwrap();
    insta::assert_snapshot!(u8::deserialize(&value).unwrap_err(), @"expected an integer");
}

#[test]
fn ordinary_values_work_with_other_self_describing_deserializers() {
    let json = serde_json::json!({ "extras": ["text", null, true, -42, 80, 1.5] });
    let value = serde_json::from_value::<Value>(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(value).unwrap(), json);
}

#[test]
fn unsupported_serde_types_report_the_expected_type() {
    let bytes = serde::de::value::BytesDeserializer::<astral_yaml_serde::Error>::new(b"bytes");
    insta::assert_snapshot!(Value::deserialize(bytes).unwrap_err(), @"invalid type: byte array, expected a YAML value");
    insta::assert_snapshot!(Mapping::deserialize(bytes).unwrap_err(), @"invalid type: byte array, expected a YAML mapping");
}

#[test]
fn alias_expansion_obeys_the_work_budget() {
    let budget = Budget::new(2);
    let policy = DeserializationPolicy {
        work_budget: Some(&budget),
    };
    let error = from_str_with_policy::<Value>("[&port !Port 080, *port]", policy).unwrap_err();
    insta::assert_snapshot!(error, @"$[1]: deserialization resource limit exceeded at bytes 18..23");
}

#[test]
fn reading_a_value_does_not_impose_a_work_budget() {
    // The sequence and two visits per item exceed the default document budget.
    let value = Value::Sequence(vec![Value::Unsigned(1); 500_000]);
    let items = Vec::<Option<u8>>::deserialize(&value).unwrap();
    assert_eq!(items.len(), 500_000);
}

#[test]
fn newtypes_share_the_value_depth_limit() {
    use serde::Deserializer;
    use serde::de::{IntoDeserializer, Visitor};
    use std::fmt;

    // Stop at a unit value even if the deserializer fails to limit recursion.
    struct Layers(usize);

    impl<'de> Visitor<'de> for Layers {
        type Value = ();

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a newtype")
        }

        fn visit_newtype_struct<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
            if self.0 == 1 {
                <()>::deserialize(de)
            } else {
                de.deserialize_newtype_struct("Layer", Layers(self.0 - 1))
            }
        }
    }

    let de = (&Value::Null).into_deserializer();
    de.deserialize_newtype_struct("Layer", Layers(63)).unwrap();
    let error = de
        .deserialize_newtype_struct("Layer", Layers(64))
        .unwrap_err();
    insta::assert_snapshot!(error, @"deserialization resource limit exceeded");
}

#[test]
fn non_null_options_and_sequence_items_share_the_depth_limit() {
    let mut value = Value::Null;
    for _ in 0..63 {
        value = Value::Sequence(vec![value]);
    }

    assert_eq!(Value::deserialize(&value).unwrap(), value);
    let error = Option::<Value>::deserialize(&value).unwrap_err();
    insta::assert_snapshot!(error, @"deserialization resource limit exceeded");
}

// A tag is a property of the node.
// https://yaml.org/spec/1.2.2/#691-node-tags
#[test]
fn tagged_nodes_keep_their_depth_when_read_from_a_value() {
    let source = format!("{}!Leaf x{}", "!Seq [".repeat(63), "]".repeat(63));
    let value = from_str::<Value>(&source).unwrap();
    assert_eq!(Value::deserialize(&value).unwrap(), value);
}

#[test]
fn manually_nested_tags_obey_the_depth_limit() {
    let mut value = Value::String("x".into());
    for _ in 0..65 {
        value = tagged("!Tag", value);
    }

    let error = Value::deserialize(&value).unwrap_err();
    insta::assert_snapshot!(error, @"deserialization resource limit exceeded");
}

#[test]
fn accessors_check_the_value_type_and_integer_range() {
    let mut null = Value::default();
    assert_eq!(null, Value::Null);
    assert_eq!(null.as_bool(), None);
    assert_eq!(null.as_str(), None);
    assert_eq!(null.as_i128(), None);
    assert_eq!(null.as_u128(), None);
    assert_eq!(null.as_f64(), None);
    assert_eq!(null.as_sequence(), None);
    assert_eq!(null.as_sequence_mut(), None);
    assert_eq!(null.as_mapping(), None);
    assert_eq!(null.as_mapping_mut(), None);

    assert_eq!(Value::Bool(true).as_bool(), Some(true));
    assert_eq!(Value::String("value".into()).as_str(), Some("value"));
    assert_eq!(Value::Integer(-42).as_i128(), Some(-42));
    assert_eq!(Value::Integer(-42).as_u128(), None);
    assert_eq!(Value::Integer(42).as_u128(), Some(42));
    assert_eq!(Value::Unsigned(42).as_i128(), Some(42));
    assert_eq!(Value::Unsigned(u128::MAX).as_i128(), None);
    assert_eq!(Value::Unsigned(u128::MAX).as_u128(), Some(u128::MAX));
    assert_eq!(Value::Unsigned(42).as_f64(), None);
    assert_eq!(Value::Float(1.25).as_f64(), Some(1.25));

    let mut value = Value::Mapping(vec![(Value::Null, Value::Sequence(vec![]))].into());
    let list = value
        .as_mapping_mut()
        .unwrap()
        .get_mut(&Value::Null)
        .unwrap();
    list.as_sequence_mut().unwrap().push(Value::Integer(42));
    let list = value.as_mapping().unwrap().get(&Value::Null).unwrap();
    assert_eq!(list.as_sequence(), Some([Value::Unsigned(42)].as_slice()));
}

#[test_case("256"; "unsigned overflow")]
#[test_case("-1"; "negative integer")]
fn value_integer_conversions_check_range(source: &str) {
    let tree = from_str::<Value>(source).unwrap();
    let result = u8::deserialize(&tree);
    assert_eq!(result.unwrap_err().message, "integer out of range");
}

#[test_case("-2", -2.0; "signed integer")]
#[test_case("2", 2.0; "unsigned integer")]
#[test_case("1.25", 1.25; "finite float")]
#[test_case(".inf", f32::INFINITY; "infinity")]
fn floats_decode_from_stored_numbers(source: &str, expected: f32) {
    let value = from_str::<Value>(source).unwrap();
    let narrow = f32::deserialize(&value).unwrap();
    let wide = f64::deserialize(&value).unwrap();
    assert_eq!(narrow.to_bits(), expected.to_bits());
    assert_eq!(wide.to_bits(), f64::from(expected).to_bits());
}

#[test]
fn value_float_conversion_rejects_overflow() {
    let tree = from_str::<Value>("1e100").unwrap();
    insta::assert_snapshot!(f32::deserialize(&tree).unwrap_err(), @"float out of range");
}

#[test]
fn value_conversion_uses_the_stored_type() {
    let integer = from_str::<Value>("0x2a").unwrap();
    insta::assert_snapshot!(String::deserialize(&integer).unwrap_err(), @"invalid type: integer `42`, expected a string");

    let string = Value::String("42".into());
    insta::assert_snapshot!(f32::deserialize(&string).unwrap_err(), @"expected a number");
    insta::assert_snapshot!(f64::deserialize(&string).unwrap_err(), @"expected a number");
}
