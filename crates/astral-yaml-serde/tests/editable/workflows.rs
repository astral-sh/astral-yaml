use std::collections::BTreeMap;

use astral_yaml_dev::{diagnostic_snapshot, edit_diff, span_snapshot};
use astral_yaml_serde::{Editable, EditableYaml, ErrorKind};
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Permission {
    Read,
    Write,
}

#[derive(Deserialize)]
struct Workflow {
    permissions: BTreeMap<String, Permission>,
}

#[test]
fn repeated_permission_updates_preserve_the_workflow() {
    let source = include_str!("../../../../fixtures/real-world/compose-ci.yaml");
    let mut document = Editable::<Workflow>::parse(source).unwrap();
    let path = ["permissions", "contents"];
    for (text, expected) in [
        ("write", Permission::Write),
        ("read", Permission::Read),
        ("write", Permission::Write),
    ] {
        for repeat in [false, true] {
            let before = document.source().to_owned();
            document.set_at(path.as_slice(), text).unwrap();
            assert_eq!(document.value().permissions["contents"], expected);
            if repeat {
                assert_eq!(
                    document.source(),
                    before,
                    "repeating a setter retains source"
                );
            }
        }
        let before = document.source().to_owned();
        assert!(document.set_at(path, "admin").is_err());
        assert_eq!(document.source(), before);
        assert_eq!(document.value().permissions["contents"], expected);
    }
    insta::assert_snapshot!(edit_diff(source, document.source()), @"
    @@ -1,7 +1,7 @@
     name: ci
     ⏎
     permissions:
    -  contents: read # to fetch code (actions/checkout)
    +  contents: write # to fetch code (actions/checkout)
     ⏎
     concurrency:
       group: ${{ github.workflow }}-${{ github.ref }}
    ");
}

#[derive(Deserialize)]
struct Compose {
    services: BTreeMap<String, Service>,
}

#[derive(Deserialize)]
struct Service {
    healthcheck: Option<Healthcheck>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Healthcheck {
    interval: String,
    retries: u32,
    timeout: Option<String>,
}

#[test]
fn repeated_healthcheck_updates_preserve_unmodeled_service_fields() {
    let source = include_str!(
        "../../../../fixtures/real-world/docker-awesome-compose-nginx-flask-mysql-compose-457480dd.yaml"
    );
    let mut document = Editable::<Compose>::parse(source).unwrap();
    for retries in [3, 7, 5] {
        document
            .edit_at(["services", "db", "healthcheck"], |health| {
                let mut health = health.into_mapping()?;
                health.field("retries")?.set("temporary")?;
                health.field("retries")?.set(retries)?;
                health.field("interval")?.set("5s")?;
                health.set("timeout", "5s")?;
                Ok(())
            })
            .unwrap();
        let expected = Healthcheck {
            interval: "5s".to_owned(),
            retries,
            timeout: Some("5s".to_owned()),
        };
        assert_eq!(
            document.value().services["db"].healthcheck.as_ref(),
            Some(&expected)
        );
        let before = document.source().to_owned();
        assert!(
            document
                .set_at(["services", "db", "healthcheck", "retries"], -1)
                .is_err()
        );
        assert_eq!(document.source(), before);
        assert_eq!(
            document.value().services["db"].healthcheck.as_ref(),
            Some(&expected)
        );
    }
    insta::assert_snapshot!(edit_diff(source, document.source()), @r#"
    @@ -8,9 +8,10 @@
         restart: always
         healthcheck:
           test: ['CMD-SHELL', 'mysqladmin ping -h 127.0.0.1 --password="$$(cat /run/secrets/db-password)" --silent']
    -      interval: 3s
    +      interval: 5s
           retries: 5
           start_period: 30s
    +      timeout: "5s"
         secrets:
           - db-password
         volumes:
    "#);
}

#[test]
fn a_commit_error_identifies_the_alias_use_instead_of_the_edit_path() {
    #[derive(Deserialize)]
    struct Config {
        default: String,
        ports: Vec<u16>,
    }

    let source = "default: &port 80\nports: [*port]\n";
    let mut config = Editable::<Config>::parse(source).unwrap();
    let error = config.set_at(["default"], "http").unwrap_err();

    let mut candidate = EditableYaml::parse(source).unwrap();
    candidate.set_at(["default"], "http").unwrap();
    insta::assert_snapshot!(diagnostic_snapshot(candidate.source(), error), @r#"
      |
    1 | default: &port http
      |                ^^^^ $["ports"][0]: invalid type: string, expected u16
    "#);
    assert_eq!(config.source(), source);
    assert_eq!(config.value().default, "80");
    assert_eq!(config.value().ports, [80]);
}

#[test]
fn a_rejected_insert_can_be_highlighted_in_the_candidate() {
    let original = "retries: 3\n";
    let mut document = Editable::<BTreeMap<String, u8>>::parse(original).unwrap();
    let error = document
        .edit(|root| {
            root.into_mapping()?.set("timeout", "slow")?;
            Ok(())
        })
        .unwrap_err();

    assert_eq!(error.kind, ErrorKind::Serde);
    let range = error.source_range().expect("retained candidate");
    let (start, end) = range.positions();
    let path = error.path.as_deref().unwrap();
    let label = format!(
        "{path}: {} ({}:{}..{}:{})",
        error.message, start.line, start.column, end.line, end.column
    );
    insta::assert_snapshot!(span_snapshot(range.source(), [(label, range.span())]), @r#"
      |
    1 | retries: 3
    2 | timeout: "slow"
      |          ^^^^^^ $["timeout"]: invalid type: string, expected u8 (2:10..2:16)
    "#);
    assert!(!format!("{error:?}").contains(original.trim_end()));
    assert!(range.original_span().is_none());
    assert_eq!(document.source(), original);
    assert_eq!(
        document.value(),
        &BTreeMap::from([("retries".to_owned(), 3)])
    );
}
