//! [YAML 1.2.2 §3.2.1.3, Node Comparison](https://yaml.org/spec/1.2.2/#3213-node-comparison).

use std::fmt::Write;

use astral_yaml::{ParseOptions, Source, parse, parse_with_options};
use astral_yaml_dev::diagnostic_snapshot;
use test_case::test_case;

#[test_case("{name: foo, name: bar}", "name")]
#[test_case("name: foo\n'name': bar", "'name'")]
#[test_case(r#"{name: foo, "na\x6de": bar}"#, r#""na\x6de""#)]
#[test_case("'café': foo\ncafé \t: bar", "café")]
#[test_case("outer: {1: a, 01: b}", "01")]
#[test_case("{0xB: a, 11: b}", "11")]
#[test_case("{0o13: a, +11: b}", "+11")]
#[test_case("{0: a, -0: b}", "-0")]
#[test_case("{true: a, TRUE: b}", "TRUE")]
#[test_case("{null: a, ~: b}", "~")]
#[test_case(": a\n: b", "")]
#[test_case("{1.0: a, 1e0: b}", "1e0")]
#[test_case("{1.0: a, 1.0000000000000001: b}", "1.0000000000000001")]
#[test_case("{1e-99999: a, 0.0: b}", "0.0")]
#[test_case("{.nan: a, .NaN: b}", ".NaN")]
#[test_case("{.Inf: a, +.INF: b}", "+.INF")]
#[test_case("{0.0: a, -0.0: b}", "-0.0")]
#[test_case("{1.0: a, !!float '1': b}", "!!float '1'")]
#[test_case("{1: a, !!int '01': b}", "!!int '01'")]
#[test_case("{!!str true: a, 'true': b}", "'true'")]
#[test_case("{! true: a, 'true': b}", "'true'")]
#[test_case("{!Port 080: one, !Port '080': two}", "!Port '080'")]
#[test_case("{[0xB, -0]: a, [11, +0]: b}", "[11, +0]")]
#[test_case("{[1.0]: a, [1.0000000000000001]: b}", "[1.0000000000000001]")]
#[test_case("{{0xB: 0o13}: a, {11: 11}: b}", "{11: 11}")]
#[test_case("{{a: 1, b: 2}: x, {b: 2, a: 1}: y}", "{b: 2, a: 1}")]
#[test_case("{[a]: 1, !!seq [a]: 2}", "!!seq [a]")]
#[test_case("{{a: b}: 1, !!map {a: b}: 2}", "!!map {a: b}")]
#[test_case("{!Items [1]: a, !Items [01]: b}", "!Items [01]")]
#[test_case(
    "{!Config {a: 1, b: 2}: x, !Config {b: 2, a: 1}: y}",
    "!Config {b: 2, a: 1}"
)]
#[test_case("{&key 0xB: a, *key : b}", "*key")]
#[test_case("{&key !Text one: 1, *key : 2}", "*key")]
#[test_case("{&key [a, b]: 1, *key : 2}", "*key")]
#[test_case("{? &a [*a] : 0, ? *a : 1}", "*a")]
#[test_case("[&a [*a], { *a : 0, *a : 1 }]", "*a")]
#[test_case("&a {[*a]: x, [*a]: y}", "[*a]")]
#[test_case("&a {&b [*a]: 1, [*a]: 2, ref: *b}", "[*a]")]
#[test_case("&a [&b [*a], &c [*a], {*b : 1, *c : 2}]", "*c")]
#[test_case("[&a [&b [*a], &c [*a], *b, *c], {*b : 1, *c : 2}]", "*c")]
#[test_case("&a {{x: *a}: x, {x: *a}: y}", "{x: *a}")]
#[test_case("&a [{[*a]: x, [*a]: y}]", "[*a]")]
#[test_case("[&a [&b [*a], &c [*a]], {*b : x, *c : y}]", "*c")]
#[test_case("[&a [&b [*a]], {*b : x, [*a]: y}]", "[*a]")]
#[test_case("{{a: 1, a: 2}: x}", "a")]
#[test_case("{? {ok: {x: 0, x: 1}}: a, other: b}", "x")]
#[test_case("{first: 0, 1: a, 01: b}", "01")]
#[test_case("{first: 0, [a]: 1, [a]: 2}", "[a]")]
#[test_case("--- {a: 0}\n--- {b: 1, b: 2}", "b")]
#[test_case(
    "{0xffffffffffffffffffffffffffffffff: a, +340282366920938463463374607431768211455: b}",
    "+340282366920938463463374607431768211455"
)]
fn rejects_repeated_key(source: &str, repeated: &str) {
    let error = parse(source).unwrap_err();
    assert_eq!(error.message, "duplicate mapping key");
    assert_eq!(error.location.span.slice(source), Some(repeated));
}

#[test_case("{1: a, '1': b, 1.0: c, true: d, 'true': e}")]
#[test_case("{'null': a, null: b, '': c}")]
#[test_case("{!Port 80: first, !Port 080: second, !Other 80: third}")]
#[test_case("{!Items [a]: 1, [a]: 2, [b, a]: 3, [a, b]: 4}")]
#[test_case("{{a: 1}: x, {a: 2}: y, !Config {a: 1}: z}")]
#[test_case("{? &a [*a] : 0, ? &b [*b] : 1}")]
#[test_case("[&a [&b [*a, 1], &c [*a, 2], *b, *c], {*b : x, *c : y}]")]
#[test_case("[{a: 1, b: 2}, {a: 1, b: 2}]\n--- {a: 1, b: 2}")]
#[test_case(
    "{340282366920938463463374607431768211455: a, -340282366920938463463374607431768211455: b}"
)]
#[test_case("{9007199254740992: a, 9007199254740993: b}")]
#[test_case("{-.inf: a, .inf: b, 1.0: c, 1.0000000000000002: d}")]
fn accepts_distinct_keys(source: &str) {
    parse(source).unwrap();
}

const ABOVE_U128: &str = "340282366920938463463374607431768211456";

#[test_case("", ABOVE_U128, ": value", "integer key out of range"; "block key")]
#[test_case(
    "{", "-340282366920938463463374607431768211456", ": value}",
    "integer key out of range"; "negative magnitude"
)]
#[test_case(
    "{", "0x100000000000000000000000000000000", ": value}",
    "integer key out of range"; "hexadecimal magnitude"
)]
#[test_case("[", "1e9999", ": value]", "float out of range"; "compact flow pair")]
#[test_case("{[", ABOVE_U128, "]: value}", "integer key out of range"; "sequence item")]
#[test_case("{{x: ", "1e9999", "}: value}", "float out of range"; "mapping value in a key")]
#[test_case("[&n ", ABOVE_U128, ", {*n : value}]", "integer key out of range"; "alias target")]
#[test_case("&a {&b [*a]: ", "1e9999", ", ref: *b}", "float out of range"; "recursive key")]
#[test_case("{!!float ", "'1e9999'", ": value}", "float out of range"; "tagged scalar")]
fn numeric_key_limits_point_to_the_scalar(prefix: &str, scalar: &str, suffix: &str, message: &str) {
    let source = format!("{prefix}{scalar}{suffix}");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.location.span.slice(&source), Some(scalar));
}

#[test]
fn numeric_limits_apply_only_to_numbers_in_keys() {
    let source =
        format!("integer: {ABOVE_U128}\nfloat: 1e9999\n!!str {ABOVE_U128}: x\n!Port 1e9999: y");
    parse(&source).unwrap();
}

#[test]
fn expanded_tags_in_aliased_keys() {
    let source = "%TAG !app! tag:example.org,2026:\n\
        --- [&a !app!key x, &b !<tag:example.org,2026:key> x, {? [*a, 1]: a, ? [*b, 1]: b}]";
    let error = Source::from_bytes(source.as_bytes())
        .unwrap()
        .parse()
        .unwrap_err();
    insta::assert_snapshot!(diagnostic_snapshot(source, error), @"
      |
    1 | %TAG !app! tag:example.org,2026:
    2 | --- [&a !app!key x, &b !<tag:example.org,2026:key> x, {? [*a, 1]: a, ? [*b, 1]: b}]
      |                                                                        ^^^^^^^ duplicate mapping key
    ");
}

#[test_case(15)]
#[test_case(16)]
#[test_case(64)]
fn mapping_size_does_not_change_key_comparison(count: usize) {
    let mut source = String::new();
    for n in 0..count {
        writeln!(source, "key{n}: value").unwrap();
    }
    let offset = source.len();
    source.push_str("key0: repeated\n");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.location.span.start(), offset);
}

#[test]
fn deeply_shared_keys_do_not_expand_aliases() {
    // Each level doubles the size of the expanded representation.
    let mut source = String::from("- &a0 [x]\n");
    for n in 0..4096 {
        writeln!(source, "- &a{} [*a{n}, *a{n}]", n + 1).unwrap();
    }
    source.push_str("- {*a4096 : first, [*a4095, *a4095]: second}\n");
    let error = parse(&source).unwrap_err();
    assert_eq!(error.message, "duplicate mapping key");
    assert_eq!(error.location.span.slice(&source), Some("[*a4095, *a4095]"));
}

#[test_case("[&a [*a, *a], &b [*a, *a], &c [*b, *b], &d [*c, *c], {*d : x, other: y}]"; "sequence")]
#[test_case("[&a {x: *a, y: *a}, &b [*a, *a], &c [*b, *b], &d [*c, *c], {*d : x, other: y}]"; "mapping")]
fn recursive_keys_bound_repeated_comparisons(source: &str) {
    let options = ParseOptions {
        max_nodes: 20,
        ..ParseOptions::default()
    };
    let error = parse_with_options(source, options).unwrap_err();
    assert_eq!(error.message, "mapping key work limit exceeded");
}
