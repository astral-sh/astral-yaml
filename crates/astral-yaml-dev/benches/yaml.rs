use std::collections::BTreeMap;

use astral_yaml_dev::benchmarks::{FIXTURES, documents};
use astral_yaml_serde::{Spanned, Value, from_stream, to_string};

type Fields = Spanned<BTreeMap<String, Spanned<Value>>>;

// Read the emitted YAML through the syntax tree to check the round trip.
fn parsed_value(source: &str) -> Value {
    let stream = astral_yaml::parse(source).unwrap();
    from_stream(&stream).unwrap()
}

fn main() {
    for &(_, source) in FIXTURES {
        let values = documents::<Value>(source);
        let spanned = documents::<Spanned<Value>>(source);
        let fields = documents::<Fields>(source);
        assert_eq!(spanned.len(), values.len());
        assert_eq!(fields.len(), values.len());

        for ((value, spanned), fields) in values.iter().zip(&spanned).zip(&fields) {
            assert_eq!(value, &spanned.value);
            assert_eq!(spanned.span, fields.span);
            assert_eq!(*value, parsed_value(&to_string(fields).unwrap()));
            assert_eq!(*value, parsed_value(&to_string(value).unwrap()));
        }
    }

    divan::main();
}

mod astral {
    use astral_yaml_dev::benchmarks::{
        FIXTURES, ServiceConfig, documents, fixture, services_fixture,
    };
    use astral_yaml_serde::{Spanned, Value, from_str, to_string};
    use divan::{Bencher, black_box};
    use serde::de::IgnoredAny;

    use super::Fields;

    // Drop outputs inside each measured closure. Divan defers dropping returned values.
    #[divan::bench(args = FIXTURES.iter().map(|&(name, _)| name))]
    fn parse(bencher: Bencher, name: &str) {
        let source = fixture(name);

        bencher.bench_local(|| {
            black_box(astral_yaml::parse(black_box(source)).unwrap());
        });
    }

    #[divan::bench(args = [8, 4096])]
    fn parse_integer_keys(bencher: Bencher, count: usize) {
        let source = to_string(&integer_keys(count)).unwrap();
        bencher.bench_local(|| {
            black_box(astral_yaml::parse(black_box(&source)).unwrap());
        });
    }

    #[divan::bench(args = ["ascii", "bom", "unicode"])]
    fn parse_quoted_sequence(bencher: Bencher, kind: &str) {
        let prefix = if kind == "bom" { "\u{feff}" } else { "" };
        let item = if kind == "unicode" { "café" } else { "cafe" };
        let source = format!("{prefix}[{}]", format!("\"{item}\", ").repeat(4096));
        bencher.bench_local(|| {
            black_box(astral_yaml::parse(black_box(&source)).unwrap());
        });
    }

    #[divan::bench(args = [8, 4096])]
    fn serialize_integer_keys(bencher: Bencher, count: usize) {
        let values = integer_keys(count);
        bencher.bench_local(|| {
            black_box(to_string(black_box(&values)).unwrap());
        });
    }

    fn integer_keys(count: usize) -> std::collections::BTreeMap<usize, &'static str> {
        (0..count).map(|n| (n, "value")).collect()
    }

    #[divan::bench(args = [16_384, 65_536])]
    fn parse_documents_after_many_anchors(bencher: Bencher, count: usize) {
        use std::fmt::Write;

        let mut source = String::new();
        for index in 0..count {
            writeln!(source, "- &a{index} x").unwrap();
        }
        source.push_str(&"--- &x x\n".repeat(count));

        bencher.bench_local(|| {
            black_box(astral_yaml::parse(black_box(&source)).unwrap());
        });
    }

    #[divan::bench(args = FIXTURES.iter().map(|&(name, _)| name))]
    fn deserialize(bencher: Bencher, name: &str) {
        let source = fixture(name);

        bencher.bench_local(|| {
            black_box(documents::<Value>(black_box(source)));
        });
    }

    #[divan::bench]
    fn deserialize_services_128(bencher: Bencher) {
        let source = services_fixture();

        bencher.bench_local(|| {
            black_box(documents::<ServiceConfig>(black_box(&source)));
        });
    }

    #[divan::bench(args = [128, 1024])]
    fn deserialize_ignored_sequence(bencher: Bencher, count: usize) {
        // Keep the result size fixed as the input grows.
        let source = "- name: web\n  ports: [80, 443]\n".repeat(count);

        bencher.bench_local(|| {
            black_box(from_str::<IgnoredAny>(black_box(&source)).unwrap());
        });
    }

    #[divan::bench]
    fn deserialize_parsed_services_128(bencher: Bencher) {
        let source = services_fixture();
        let stream = astral_yaml::parse(&source).unwrap();

        bencher.bench_local(|| {
            black_box(astral_yaml_serde::from_stream::<ServiceConfig>(black_box(&stream)).unwrap());
        });
    }

    #[divan::bench(args = FIXTURES.iter().map(|&(name, _)| name))]
    fn deserialize_spanned(bencher: Bencher, name: &str) {
        let source = fixture(name);

        bencher.bench_local(|| {
            black_box(documents::<Spanned<Value>>(black_box(source)));
        });
    }

    #[divan::bench(args = FIXTURES.iter().map(|&(name, _)| name))]
    fn deserialize_spanned_fields(bencher: Bencher, name: &str) {
        let source = fixture(name);

        bencher.bench_local(|| {
            black_box(documents::<Fields>(black_box(source)));
        });
    }

    #[divan::bench(args = FIXTURES.iter().map(|&(name, _)| name))]
    fn serialize(bencher: Bencher, name: &str) {
        let values = documents::<Value>(fixture(name));

        bencher.bench_local(|| {
            for value in black_box(&values) {
                black_box(to_string(black_box(value)).unwrap());
            }
        });
    }
}

#[cfg(feature = "editable")]
mod editable {
    use astral_yaml_dev::indoc;
    use astral_yaml_serde::{Editable, Value};
    use divan::{Bencher, black_box};

    const SOURCE: &str = indoc! {r"
        timeout: 30 # seconds
        servers: [primary, backup]
        extra: 'retained'
    "};

    #[divan::bench]
    fn parse(bencher: Bencher) {
        bencher.bench_local(|| {
            black_box(Editable::<Value>::parse(black_box(SOURCE)).unwrap());
        });
    }

    #[divan::bench]
    fn unchanged_output(bencher: Bencher) {
        let document = Editable::<Value>::parse(SOURCE).unwrap();
        bencher.bench_local(|| {
            black_box(document.source().to_owned());
        });
    }

    // Include construction: each transaction starts from the same source.
    #[divan::bench]
    fn replace_scalar(bencher: Bencher) {
        bencher.bench_local(|| {
            let mut document = Editable::<Value>::parse(SOURCE).unwrap();
            document
                .edit(|root| root.field("timeout")?.set(60))
                .unwrap();
            black_box(document);
        });
    }

    #[divan::bench]
    fn insert_entry(bencher: Bencher) {
        bencher.bench_local(|| {
            let mut document = Editable::<Value>::parse(SOURCE).unwrap();
            document
                .edit(|root| {
                    root.into_mapping()?.set("enabled", true)?;
                    Ok(())
                })
                .unwrap();
            black_box(document);
        });
    }
}
