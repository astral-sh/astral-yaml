use astral_yaml_dev::fixtures::manifest;
use astral_yaml_serde::Value;

#[test]
fn real_world_values_comments_and_serialization() {
    for fixture in manifest() {
        let name = &fixture.file;
        let source = fixture.source();

        if !fixture.valid_syntax() {
            assert!(astral_yaml_serde::from_str::<Value>(&source).is_err());
            continue;
        }

        let stream = astral_yaml::parse(&source).unwrap();
        let values = astral_yaml_serde::from_documents::<Value>(&source)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(values.len(), stream.documents().len(), "{name}");

        if stream.documents().len() == 1 {
            let wrapped: astral_yaml_serde::Commented<'_, Value> =
                astral_yaml_serde::from_document(&stream, 0).unwrap();
            let comments: Vec<_> = wrapped
                .comments
                .iter()
                .map(|attached| attached.comment)
                .collect();
            assert_eq!(comments, stream.comments(), "root comments: {name}");
        }

        for (index, value) in values.into_iter().enumerate() {
            let parsed = astral_yaml_serde::from_document::<Value>(&stream, index)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(value, parsed, "{name}, document {index}");
            let yaml = astral_yaml_serde::to_string(&value).unwrap();
            assert_eq!(
                astral_yaml_serde::from_str::<Value>(&yaml).unwrap(),
                value,
                "{name}"
            );
        }
    }
}
