use astral_yaml::schema::{self, CoreType, ScalarType};
use astral_yaml::{NodeKind, ScalarStyle, parse};
use test_case::test_case;

const ABOVE_U128: &str = "340282366920938463463374607431768211456";
const BELOW_I128: &str = "-170141183460469231731687303715884105729";

// https://yaml.org/spec/1.2.2/#1032-tag-resolution
#[test_case("---", ScalarType::Null)]
#[test_case("true", ScalarType::Bool)]
#[test_case("0o12", ScalarType::Int)]
#[test_case("1e3", ScalarType::Float)]
#[test_case("on", ScalarType::String)]
#[test_case("'1e9999'", ScalarType::String)]
#[test_case("|-\n  42", ScalarType::String)]
#[test_case("! 1e9999", ScalarType::String)]
#[test_case(&format!("!!str {ABOVE_U128}"), ScalarType::String; "explicit string")]
#[test_case("!!str", ScalarType::String)]
#[test_case("&n !!float\n  1", ScalarType::Float)]
#[test_case("!!null ''", ScalarType::Null)]
#[test_case(r#"!!bool "Tr\x75e""#, ScalarType::Bool)]
#[test_case("!!int >-\n  42", ScalarType::Int)]
#[test_case(&format!("!!float '{ABOVE_U128}'"), ScalarType::Float; "integer spelling as a float")]
#[test_case("!Port 1e9999", ScalarType::String)]
#[test_case(
    "%TAG !! tag:example.com,2000:app/\n--- !!int false",
    ScalarType::String
)]
fn resolved_scalar_type(source: &str, expected: ScalarType) {
    let stream = parse(source).unwrap();
    let node = stream.node(stream.documents()[0].root).unwrap();
    let NodeKind::Scalar(scalar) = &node.kind else {
        panic!("expected a scalar");
    };
    assert_eq!(scalar.resolved_type, expected);
}

// https://yaml.org/spec/1.2.2/#691-node-tags
#[test_case("!", true)]
#[test_case("tag:yaml.org,2002:map", true)]
#[test_case("tag:yaml.org,2002:timestamp", false)]
#[test_case("!Port", false)]
fn recognizes_expanded_core_tags(tag: &str, expected: bool) {
    assert_eq!(schema::is_core_tag(tag), expected);
}

// https://yaml.org/spec/1.2.2/#333-recognized-and-valid-tags
#[test_case("tag:yaml.org,2002:map", "tag does not match node kind")]
#[test_case("tag:yaml.org,2002:int", "scalar does not match its tag")]
fn rejects_invalid_tags_on_decoded_scalar_text(tag: &str, message: &str) {
    assert_eq!(
        schema::resolve_scalar("true", ScalarStyle::Plain, Some(tag)),
        Err(message)
    );
}

#[test_case("!!int", "")]
#[test_case("!!bool yes", "yes")]
#[test_case("!!null 'false'", "'false'")]
#[test_case("!!float 0xff", "0xff")]
#[test_case("!!int '1.5': value", "'1.5'")]
#[test_case("outer: [0, &a !!int false]", "false")]
#[test_case("%TAG !c! tag:yaml.org,2002:\n--- !c!int bad", "bad")]
fn invalid_scalar_tag_points_to_the_scalar(source: &str, text: &str) {
    let error = parse(source).unwrap_err();
    assert_eq!(error.message, "scalar does not match its tag");
    assert_eq!(error.location.span.slice(source), Some(text));
}

#[test_case("!!seq text")]
#[test_case("&a !!map 'text'")]
#[test_case("!!map [1, 2]")]
#[test_case("!!seq {x: y}")]
#[test_case("!!str\n- a")]
#[test_case("!!bool\nkey: value")]
fn wrong_node_kind_points_to_the_whole_node(source: &str) {
    let error = parse(source).unwrap_err();
    assert_eq!(error.message, "tag does not match node kind");
    assert_eq!(error.location.span.slice(source), Some(source));
}

#[test_case("0xff", "invalid float")]
#[test_case("1e9999", "float out of range")]
fn float_conversion_rejects_invalid_or_overflowing_numbers(text: &str, message: &str) {
    assert_eq!(schema::float64(text), Err(message));
}

// https://yaml.org/spec/1.2.2/#10213-integer
#[test_case(&"9".repeat(33); "first decimal width beyond the short path")]
#[test_case(&format!("-{}", "9".repeat(38)); "largest 38-digit magnitude")]
#[test_case(&format!("+000{}", u128::MAX); "padded maximum")]
#[test_case(&format!("-000{}", i128::MIN.unsigned_abs()); "padded minimum")]
#[test_case(&format!("000{ABOVE_U128}"); "above maximum")]
#[test_case(&format!("-00{}", i128::MIN.unsigned_abs() + 1); "below minimum")]
#[test_case(&format!("1{}", "0".repeat(39)); "extra decimal digit")]
#[test_case(&format!("0x000{:X}", u128::MAX); "padded hex")]
#[test_case(&format!("0o000{:o}", u128::MAX); "padded octal")]
#[test_case(&format!("0x1{}", "0".repeat(32)); "hexadecimal overflow")]
#[test_case(&format!("0o4{}", "0".repeat(42)); "octal overflow")]
#[test_case(&format!("0o1{}", "0".repeat(43)); "extra octal digit")]
fn integer_resolution_agrees_with_conversion(text: &str) {
    assert_eq!(
        schema::resolve_scalar(text, ScalarStyle::Plain, None),
        schema::integer(text).map(|_| ScalarType::Int)
    );
}

// A number outside the supported range still needs quoting when emitted as a string.
#[test_case(ABOVE_U128, ScalarType::Int, false; "integer overflow")]
#[test_case("1.7976931348623158e308", ScalarType::Float, true; "rounds to the largest finite float")]
#[test_case("1.7976931348623159e308", ScalarType::Float, false; "rounds to infinity")]
fn classification_is_independent_of_numeric_limits(text: &str, kind: ScalarType, fits: bool) {
    assert_eq!(schema::classify(text), kind);
    assert_eq!(CoreType::Scalar(kind).matches_scalar(text), fits);
}

// https://yaml.org/spec/1.2.2/#10214-floating-point
#[test_case("1e+999999999999999999999999"; "large positive exponent")]
#[test_case("0e+999999999999999999999999"; "zero with a large positive exponent")]
#[test_case("1E-999999999999999999999999"; "large negative exponent")]
// This is exactly 1.0, but Rust can truncate the exponent and return infinity.
// Use `schema::float64` as the reference so the test also passes with the fix.
// https://github.com/rust-lang/rust/issues/163674
#[test_case(&format!("1{}e-1000000", "0".repeat(1_000_000)); "long mantissa with a compensating exponent")]
fn float_resolution_agrees_with_conversion(text: &str) {
    assert_eq!(
        schema::resolve_scalar(text, ScalarStyle::Plain, None),
        schema::float64(text).map(|_| ScalarType::Float)
    );
}

#[test_case("", ABOVE_U128, ": value", "integer out of range"; "block key")]
#[test_case("n: ", BELOW_I128, "", "integer out of range"; "block value")]
#[test_case("n: !!int ", &format!("'{ABOVE_U128}'"), "", "integer out of range"; "tagged integer")]
#[test_case("[", "1e9999", ": value]", "float out of range"; "compact flow pair")]
#[test_case("{{x: ", "1e9999", "}: value}", "float out of range"; "mapping value in a key")]
#[test_case("!!float ", &"9".repeat(309), "", "float out of range"; "integer spelling as a float")]
#[test_case("{!!float ", "'1e9999'", ": value}", "float out of range"; "tagged float")]
fn numeric_limits_point_to_the_scalar(prefix: &str, scalar: &str, suffix: &str, message: &str) {
    let source = format!("{prefix}{scalar}{suffix}");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.location.span.slice(&source), Some(scalar));
}
