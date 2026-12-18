use std::fs;
use std::path::Path;

use astral_yaml_dev::fixtures;
use serde_json::Value;

// JSON cannot represent YAML's non-core tags. The deserializer rejects them.
const CASES_WITH_NON_CORE_TAGS: &[&str] = &[
    "2XXW", "565N", "5TYM", "6CK3", "6WLZ", "7FWL", "9WXW", "C4HZ", "CC74", "CUP7", "J7PZ", "M5C3",
    "P76L", "UGM3", "Z67P", "Z9M4",
];

#[test]
fn yaml_test_suite_values() {
    let mut json_count = 0;
    let mut rejected = Vec::new();

    for path in fixtures::yaml_test_suite() {
        let directory = path.parent().unwrap();
        let case = directory.file_name().unwrap().to_str().unwrap();
        let source = fs::read_to_string(&path).unwrap();
        if directory.join("error").exists() || fixtures::DUPLICATE_KEYS.contains(&case) {
            let error = astral_yaml::parse(&source).unwrap_err();
            assert_eq!(
                astral_yaml_serde::from_str::<Value>(&source).unwrap_err(),
                astral_yaml_serde::Error::from(error),
                "{}",
                path.display()
            );
            continue;
        }

        let stream = astral_yaml::parse(&source)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        check_yaml_round_trip(&path, &stream);

        let json_path = directory.join("in.json");
        if !json_path.exists() {
            continue;
        }
        json_count += 1;
        let actual: Result<Vec<Value>, _> = astral_yaml_serde::documents(&source).collect();

        if CASES_WITH_NON_CORE_TAGS.contains(&case) {
            let error = actual.expect_err(&format!("{} must reject its tag", path.display()));
            assert_eq!(
                error.message,
                "non-core YAML tags require Tagged<T> or with::yaml_tag",
                "{}",
                path.display()
            );
            rejected.push(case.to_owned());
        } else {
            let json = fs::read_to_string(json_path).unwrap();
            let expected = serde_json::Deserializer::from_str(&json)
                .into_iter::<Value>()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            assert_eq!(
                actual.unwrap_or_else(|error| panic!("{}: {error}", path.display())),
                expected,
                "{}",
                path.display()
            );
        }
    }

    assert_eq!(json_count, 279);
    assert_eq!(rejected, CASES_WITH_NON_CORE_TAGS);
}

fn check_yaml_round_trip(path: &Path, stream: &astral_yaml::Stream<'_>) {
    use astral_yaml_serde::Value;

    for index in 0..stream.documents().len() {
        let value: Value = astral_yaml_serde::from_document(stream, index)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let yaml = astral_yaml_serde::to_string(&value)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let actual: Value = astral_yaml_serde::from_str(&yaml)
            .unwrap_or_else(|error| panic!("{}: {error}\n{yaml}", path.display()));
        assert_eq!(actual, value, "{}\n{yaml}", path.display());
    }
}
