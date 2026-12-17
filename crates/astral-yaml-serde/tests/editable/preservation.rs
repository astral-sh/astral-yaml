use test_case::{test_case, test_matrix};

use super::support::edit;
use astral_yaml_dev::{edit_diff, indoc};
use astral_yaml_serde::edit::{CollectionStyle, CommentPlacement, PathSegment, ScalarStyle};
use astral_yaml_serde::{Editable, Tagged, Value};
use serde::Deserialize;

#[test]
fn updating_a_tagged_null_through_value_keeps_its_spelling_and_typed_value() {
    let source = "!T null\n";
    let document =
        edit::<Tagged<Option<String>>>(source, |mut root| root.update(|value: Value| value));
    assert_eq!(document.source(), source);
    assert_eq!(document.value().value, None);
}

#[test]
fn updating_a_quoted_tagged_number_keeps_its_quotes() {
    let source = "!Port '42'\n";
    let document = edit::<Tagged<u16>>(source, |mut root| root.update(|port: Tagged<u16>| port));
    assert_eq!(document.source(), source);
    assert_eq!(document.value().value, 42);
}

// https://yaml.org/spec/1.2.2/#73-flow-scalar-styles
#[test]
fn quoting_a_tagged_number_preserves_its_text_and_numeric_value() {
    let document = edit::<Tagged<u16>>("!Port 080\n", |mut root| {
        root.set_scalar_style(ScalarStyle::SingleQuoted)?;
        assert_eq!(root.read::<Tagged<String>>()?.value, "080");
        Ok(())
    });
    assert_eq!(document.value().value, 80);
    insta::assert_snapshot!(document.source(), @"!<!Port> '080'");
}

#[derive(Debug, Deserialize, PartialEq, serde::Serialize)]
enum Message {
    Text(String),
    Payload(serde_json::Value),
    #[serde(untagged)]
    Number(u16),
}

#[derive(Deserialize, serde::Serialize)]
struct Local(#[serde(with = "astral_yaml_serde::with::yaml_tag")] Message);

#[test]
fn replacing_a_buffered_enum_payload_keeps_its_string_type() {
    let document = edit::<Local>("!Text hi\n", |mut root| {
        root.set(Local(Message::Text("null".into())))
    });
    assert_eq!(document.value().0, Message::Text("null".into()));
    insta::assert_snapshot!(document.source(), @r#"!<!Text> "null""#);
}

#[test_case("!Payload 42", serde_json::json!("42"); "number to string")]
#[test_case("!Payload '42'", serde_json::json!(42); "string to number")]
fn replacing_a_buffered_payload_can_change_type_without_changing_text(
    source: &str,
    payload: serde_json::Value,
) {
    let replacement = Local(Message::Payload(payload));
    let document = edit::<Local>(source, |mut root| {
        root.set(&replacement)?;
        assert_eq!(root.read::<Local>()?.0, replacement.0);
        Ok(())
    });
    assert_eq!(document.value().0, replacement.0);
}

#[test_case("!Payload 42\n"; "number")]
#[test_case("!Payload '42'\n"; "string")]
fn updating_a_buffered_payload_through_value_keeps_its_original_style(source: &str) {
    let document = edit::<Local>(source, |mut root| root.update(|value: Value| value));
    assert_eq!(document.source(), source);
}

#[test_case(true; "style before replacement")]
#[test_case(false; "style after replacement")]
fn a_requested_style_cannot_undo_a_typed_enum_replacement(style_first: bool) {
    let source = "!Payload 42\n";
    let mut document = Editable::<Local>::parse(source).unwrap();
    let error = document
        .edit(|mut root| {
            if style_first {
                root.set_scalar_style(ScalarStyle::Plain)?;
            }

            root.set(Local(Message::Payload(serde_json::json!("42"))))?;
            if !style_first {
                root.set_scalar_style(ScalarStyle::Plain)?;
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(document.source(), source);
    assert_eq!(document.value().0, Message::Payload(serde_json::json!(42)));
}

#[test]
fn an_enum_deserialized_through_an_alias_protects_the_anchor() {
    #[derive(Deserialize)]
    struct Settings {
        value: Tagged<String>,
        copy: Option<Local>,
    }

    let mut doc = Editable::<Settings>::parse("value: &a !Payload '42'\ncopy: *a").unwrap();
    let error = doc
        .edit_at(["value"], |mut value| {
            value.update(|value: Value| value)?;
            value.set_scalar_style(ScalarStyle::Plain)
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(
        doc.value().copy.as_ref().unwrap().0,
        Message::Payload(serde_json::json!("42"))
    );

    doc.edit(|root| {
        let mut map = root.into_mapping()?;
        map.remove("copy")?;
        map.value_at(0)?.set_scalar_style(ScalarStyle::Plain)
    })
    .unwrap();
    assert_eq!(doc.value().value.value, "42");
}

#[test_case(true, "null"; "style before replacement")]
#[test_case(false, "42"; "style after replacement recreates the original syntax")]
fn a_requested_style_cannot_change_a_replacement_for_a_loaded_enum(style_first: bool, value: &str) {
    let mut doc = Editable::<Local>::parse("!Payload 42").unwrap();
    let error = doc
        .edit(|mut root| {
            root.set(123)?;
            if style_first {
                root.set_scalar_style(ScalarStyle::Plain)?;
            }
            root.set(Tagged {
                tag: "!Payload".to_owned(),
                value,
            })?;
            if !style_first {
                root.set_scalar_style(ScalarStyle::Plain)?;
            }
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(doc.source(), "!Payload 42");
}

#[test]
fn a_new_tagged_scalar_is_checked_as_a_variant_of_the_destination_type() {
    let mut document = edit::<Vec<Local>>("[]", |root| {
        root.into_sequence()?
            .push(Local(Message::Payload(serde_json::json!("42"))))?
            .set_scalar_style(ScalarStyle::SingleQuoted)
    });
    let error = document
        .edit(|root| {
            let mut items = root.into_sequence()?;
            items.remove(0)?;
            items
                .push(Tagged {
                    tag: "!Payload".to_owned(),
                    value: "43",
                })?
                .set_scalar_style(ScalarStyle::Plain)
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(error.source_range().unwrap().text(), "43");
    assert_eq!(
        document.value()[0].0,
        Message::Payload(serde_json::json!("42"))
    );
}

#[test_case(true; "style before replacement")]
#[test_case(false; "style after replacement")]
fn replacing_a_serialized_variant_with_a_data_tag_allows_restyling(style_first: bool) {
    let doc = edit::<Value>("null", |mut root| {
        root.set(Local(Message::Text("text".into())))?;
        if style_first {
            root.set_scalar_style(ScalarStyle::SingleQuoted)?;
        }
        root.set(Tagged {
            tag: "!Port".to_owned(),
            value: 42,
        })?;
        if !style_first {
            root.set_scalar_style(ScalarStyle::SingleQuoted)?;
        }
        Ok(())
    });
    assert_eq!(doc.source(), "!<!Port> '42'");
}

#[test]
fn nested_variants_and_data_tags_with_the_same_name_have_distinct_style_rules() {
    let mut document = Editable::<Value>::parse("{}").unwrap();
    let error = document
        .edit(|root| {
            let mut map = root.into_mapping()?;
            let data = Tagged {
                tag: "!Payload".to_owned(),
                value: 42,
            };
            let variant = Local(Message::Payload(serde_json::json!(42)));
            let mut items = map.set("items", (data, variant))?.into_sequence()?;

            items.item(0)?.set_scalar_style(ScalarStyle::SingleQuoted)?;
            assert_eq!(items.item(0)?.read::<Tagged<u16>>()?.value, 42);
            items.item(1)?.update(|variant: Value| variant)?;
            items.item(1)?.set_scalar_style(ScalarStyle::SingleQuoted)
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(document.source(), "{}");
}

#[test]
fn a_collection_tag_does_not_override_child_scalar_resolution() {
    let source = "!Ports [80]\n";
    let mut document = Editable::<Tagged<Vec<u16>>>::parse(source).unwrap();
    let error = document
        .edit(|root| {
            let mut ports = root.into_sequence()?;
            ports.push(443)?;
            ports.item(0)?.set_scalar_style(ScalarStyle::SingleQuoted)
        })
        .unwrap_err();
    assert_eq!(error.message, "requested style changes the scalar type");
    assert_eq!(document.source(), source);
    assert_eq!(document.value().value, [80]);
}

#[test]
fn unrelated_edits_preserve_empty_strings_and_tagged_payloads() {
    // Empty nodes: https://yaml.org/spec/1.2.2/#72-empty-nodes
    #[derive(Deserialize)]
    struct Config {
        plain: String,
        tagged: Tagged<String>,
        copy: String,
    }

    let source = indoc! {r"
        plain: &empty
        tagged: !custom
        copy: *empty
        other: keep
    "};
    let mut diffs = Vec::new();
    for operation in 0..3 {
        let document = edit::<Config>(source, |mut root| {
            match operation {
                0 => {
                    root.into_mapping()?.set("enabled", true)?;
                }
                1 => {
                    root.into_mapping()?.remove("other")?;
                }
                _ => root.set_collection_style(CollectionStyle::Flow)?,
            }
            Ok(())
        });
        assert_eq!(document.value().plain, "");
        assert_eq!(document.value().tagged.value, "");
        assert_eq!(document.value().tagged.tag, "!custom");
        assert_eq!(document.value().copy, "");
        diffs.push(edit_diff(source, document.source()));
    }
    insta::assert_snapshot!(diffs.join("\n"), @"
    @@ -1,4 +1,5 @@
    -plain: &empty
    -tagged: !custom
    +plain: &empty ⏎
    +tagged: !<!custom> ⏎
     copy: *empty
     other: keep
    +enabled: true

    @@ -1,4 +1,3 @@
    -plain: &empty
    -tagged: !custom
    +plain: &empty ⏎
    +tagged: !<!custom> ⏎
     copy: *empty
    -other: keep

    @@ -1,4 +1 @@
    -plain: &empty
    -tagged: !custom
    -copy: *empty
    -other: keep
    +{plain: &empty , tagged: !<!custom> , copy: *empty, other: keep}
    ");
}

#[test]
fn structural_edits_preserve_separate_block_scalar_comments() {
    // The comment after the anchor and the one on the scalar header both precede the content.
    // https://yaml.org/spec/1.2.2/#67-separation-lines
    // https://yaml.org/spec/1.2.2/#811-block-scalar-headers
    #[derive(Deserialize)]
    struct Config {
        text: String,
    }

    let source = indoc! {r"
        text: &text # anchor
          | # header
            content
    "};
    let document = edit::<Config>(source, |root| {
        root.into_mapping()?.set("enabled", true)?;
        Ok(())
    });
    assert_eq!(
        document.value().text,
        indoc! {r"
            content
        "}
    );
    insta::assert_snapshot!(edit_diff(source, document.source()), @"
    @@ -1,3 +1,4 @@
     text: &text # anchor
       | # header
    -    content
    +  content
    +enabled: true
    ");
}

#[test]
fn insertion_uses_explicit_syntax_for_long_escaped_keys() {
    // Implicit keys: https://yaml.org/spec/1.2.2/#822-block-mappings
    let key = "\u{1}".repeat(171);
    let document = edit::<serde_json::Value>("existing: 1\n", |root| {
        root.into_mapping()?.set(&key, true)?;
        Ok(())
    });
    assert_eq!(document.value()[&key], true);
    assert_eq!(document.value()["existing"], 1);

    let escaped = r"\u0001".repeat(171);
    assert_eq!(
        document.source(),
        format!("existing: 1\n? \"{escaped}\"\n: true\n")
    );
}

#[test]
fn typed_root_edits_preserve_document_framing_and_comment_order() {
    // Start and end markers delimit the editable document.
    // https://yaml.org/spec/1.2.2/#912-document-markers
    let source = indoc! {r"
        --- [old]
        ...
    "};
    let document = edit::<Vec<String>>(source, |mut root| {
        root.set(["new", "values"])?;
        root.set_collection_style(CollectionStyle::Block)
    });
    assert_eq!(document.value().as_slice(), ["new", "values"]);
    insta::assert_snapshot!(edit_diff(source, document.source()), @r#"
    @@ -1,2 +1,4 @@
    ---- [old]
    +--- ⏎
    +- "new"
    +- "values"
     ...
    "#);

    let source = indoc! {r"
        value

        # old
    "};
    let mut document = edit::<String>(source, |mut root| {
        root.append_comment(" new", CommentPlacement::Detached)
    });
    document
        .edit(|mut root| root.replace_comment(1, " changed"))
        .unwrap();
    assert_eq!(document.value(), "value");
    insta::assert_snapshot!(edit_diff(source, document.source()), @"
    @@ -1,3 +1,4 @@
     value
     ⏎
     # old
    +# changed
    ");
}

#[test_case("first\nsecond", ScalarStyle::Plain, "first\n\n  second\n\n"; "plain")]
#[test_case("first\nsecond", ScalarStyle::SingleQuoted, "'first\n\n  second'\n\n"; "single quoted")]
#[test_case("\n", ScalarStyle::Literal, "|3+\n  \n"; "literal")]
#[test_case("\n", ScalarStyle::Folded, ">3+\n  \n"; "folded")]
fn value_setters_can_request_multiline_scalar_styles(
    value: &str,
    style: ScalarStyle,
    expected: &str,
) {
    // Plain and quoted styles fold line breaks. The block cases keep the trailing break.
    // https://yaml.org/spec/1.2.2/#65-line-folding
    // https://yaml.org/spec/1.2.2/#8112-block-chomping-indicator
    let document = edit::<String>("'old'\n\n", |mut root| {
        root.set(value)?;
        root.set_scalar_style(style)
    });
    assert_eq!(document.value(), value);
    assert_eq!(document.source(), expected);
}

// Document markers: https://yaml.org/spec/1.2.2/#912-document-markers
#[test_matrix(
    ["", "--- ", "  ", "\u{feff}", "&a "],
    ["---", "...", "--- text", "... text", "---\ntext"]
)]
fn typed_root_setters_distinguish_strings_from_document_markers(prefix: &str, value: &str) {
    let document = edit::<String>(&format!("{prefix}old\n"), |mut root| root.set(value));

    let expected = match prefix {
        "" | "\u{feff}" => format!("{value:?}"),
        "  " => value.replace('\n', "\n\n    "),
        _ => value.replace('\n', "\n\n  "),
    };
    assert_eq!(document.source(), format!("{prefix}{expected}\n"));
    assert_eq!(document.value(), value);
}

// Document markers are recognized at column zero even inside a flow collection.
// https://yaml.org/spec/1.2.2/#912-document-markers
#[test_case("[one,\nold]", 1, "--- x", "[one,\n --- x]"; "start marker in an item")]
#[test_case("[one,\nold]", 1, "... end", "[one,\n ... end]"; "end marker in an item")]
#[test_case("{key:\nold\n}", "key", "...", "{key:\n ...\n}"; "mapping value")]
#[test_case("[old]", 0, "...", "[...]"; "inline item")]
#[test_case("[\nold\n]", 0, "---word", "[\n---word\n]"; "plain prefix")]
fn flow_scalar_edits_at_column_zero(
    source: &str,
    segment: impl Into<PathSegment<'static>>,
    value: &str,
    expected: &str,
) {
    let mut document = Editable::<serde_json::Value>::parse(source).unwrap();
    document.set_at([segment], value).unwrap();
    assert_eq!(document.source(), expected);
}

#[test]
fn typed_setters_preserve_comments_interleaved_with_properties() {
    // Separation lines can appear between node properties and content.
    // https://yaml.org/spec/1.2.2/#67-separation-lines
    // https://yaml.org/spec/1.2.2/#69-node-properties
    let source = indoc! {r"
        key: # header
          &a # anchor
          # before content
          old
    "};
    let document = edit::<serde_json::Value>(source, |root| root.field("key")?.set("new"));
    assert_eq!(document.value()["key"], "new");
    let diff = edit_diff(source, document.source());
    insta::assert_snapshot!(diff, @"
    @@ -1,4 +1,4 @@
     key: # header
       &a # anchor
    -  # before content
    -  old
    +    # before content
    +    new
    ");
}

#[test_case(&serde_json::json!("new"), "new"; "scalar")]
#[test_case(&serde_json::json!(["new"]), r#"- "new""#; "sequence")]
#[test_case(&serde_json::json!({"key": "new"}), r#"key: "new""#; "mapping")]
fn typed_setters_terminate_an_empty_roots_header_comment(value: &serde_json::Value, yaml: &str) {
    // The comment on the marker line ends before the new content begins.
    // https://yaml.org/spec/1.2.2/#66-comments
    // https://yaml.org/spec/1.2.2/#914-explicit-documents
    let source = "--- # keep";
    let document = edit::<serde_json::Value>(source, |mut root| root.set(value));
    assert_eq!(document.source(), format!("{source}\n{yaml}"));
    assert_eq!(document.value(), value);
}

// An explicit document can contain an empty node followed by comments. The
// editor retains those comment lines when filling the document.
// https://yaml.org/spec/1.2.2/#rule-l-explicit-document
#[test]
fn an_empty_document_keeps_its_header_comments_before_the_replacement() {
    let mut document = Editable::<Option<String>>::parse("---\n# keep\n...").unwrap();
    let syntax = document.syntax();
    let root = syntax.node(syntax.root()).unwrap();
    assert_eq!(root.span(), astral_yaml::Span::new(3, 3).unwrap());
    assert_eq!(root.comments()[0].placement(), CommentPlacement::Leading);

    document.set_at([] as [&str; 0], "new").unwrap();
    assert_eq!(document.source(), "---\n# keep\nnew\n...");
}

#[test_case(&serde_json::json!("new"), "new"; "scalar")]
#[test_case(&serde_json::json!(["a", "b"]), "- \"a\"\n- \"b\""; "sequence")]
#[test_case(&serde_json::json!({"a": "b"}), r#"a: "b""#; "mapping")]
fn typed_setters_fill_empty_documents_without_consuming_markers(
    value: &serde_json::Value,
    yaml: &str,
) {
    // An explicit document can be empty. The end marker is outside its content.
    // https://yaml.org/spec/1.2.2/#914-explicit-documents
    // https://yaml.org/spec/1.2.2/#912-document-markers
    let prefix = "# config\n%YAML 1.2\n---\n";
    let suffix = "... # end\n";
    let source = format!("{prefix}{suffix}");
    let document = edit::<serde_json::Value>(&source, |mut root| root.set(value));
    assert_eq!(document.source(), format!("{prefix}{yaml}\n{suffix}"));
    assert_eq!(document.value(), value);
}

#[test_case(false, "-", ""; "mapping strip")]
#[test_case(false, "", ""; "mapping clip")]
#[test_case(false, "+", "  \n"; "mapping keep")]
#[test_case(true, "-", ""; "sequence strip")]
#[test_case(true, "", ""; "sequence clip")]
#[test_case(true, "+", "  \n"; "sequence keep")]
fn unrelated_collection_edits_preserve_chomping_around_detached_comments(
    sequence: bool,
    chomp: &str,
    trailing: &str,
) {
    // Chomping: https://yaml.org/spec/1.2.2/#8112-block-chomping-indicator
    let (first, indicator) = if sequence {
        ("- old", "-")
    } else {
        ("a: old", "b:")
    };
    let prefix = format!("{first}\n\n# detached\n\n{indicator} ");
    let source = format!("{prefix}|{chomp}\n  text\n\n");
    let mut document = Editable::<serde_json::Value>::parse(&source).unwrap();
    let mut expected = document.value().clone();

    let block = format!("{prefix}|{chomp}\n  text\n{trailing}");
    let yaml = if sequence {
        document
            .edit(|root| root.into_sequence()?.insert(0, "new").map(|_| ()))
            .unwrap();
        expected
            .as_array_mut()
            .unwrap()
            .insert(0, serde_json::json!("new"));
        format!("- \"new\"\n{block}")
    } else {
        document
            .edit(|root| root.into_mapping()?.set("added", "new").map(|_| ()))
            .unwrap();
        expected["added"] = serde_json::json!("new");
        format!("{block}added: \"new\"\n")
    };
    assert_eq!(document.source(), yaml);
    assert_eq!(document.value(), &expected);
}

#[test_case("&root", "&root"; "anchor")]
#[test_case("!!seq", "!<tag:yaml.org,2002:seq>"; "tag")]
fn typed_collection_edits_preserve_root_property_comments(property: &str, emitted: &str) {
    // A tag or anchor can precede a collection on a separate line.
    // https://yaml.org/spec/1.2.2/#69-node-properties
    let source = format!("{property} [old] # inline\n");
    let document = edit::<Vec<String>>(&source, |mut root| {
        root.set_collection_style(CollectionStyle::Block)?;
        root.into_sequence()?.push("new")?;
        Ok(())
    });
    assert_eq!(
        document.source(),
        format!("{emitted} # inline\n- old\n- \"new\"\n")
    );
    assert_eq!(document.value(), &["old", "new"]);
}

#[test]
fn typed_insertions_keep_flow_delimiter_comments() {
    // Flow collections allow separation lines around entries and delimiters.
    // https://yaml.org/spec/1.2.2/#74-flow-collection-styles
    // https://yaml.org/spec/1.2.2/#67-separation-lines
    let source = indoc! {r"
        [ # open
          old
        ] # close
    "};
    let document = edit::<Vec<String>>(source, |root| {
        root.into_sequence()?.push("new")?;
        Ok(())
    });
    assert_eq!(document.value(), &["old", "new"]);
    let diff = edit_diff(source, document.source());
    insta::assert_snapshot!(diff, @r#"
    @@ -1,3 +1,2 @@
     [ # open
    -  old
    -] # close
    +  old, "new"] # close
    "#);
}

#[test_case(
    indoc! {r"
        outer:
        # detached

          key: old
        unknown: keep
    "}
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1,5 +1,5 @@
         outer:
        -# detached
        +  # detached
         ⏎
        -  key: old
        +  {key: old, added: "new"}
         unknown: keep
    "#);
    "detached comment"
)]
#[test_case(
    indoc! {r"
        outer:
        # leading
          {key: old}
        unknown: keep
    "}
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1,4 +1,3 @@
        -outer:
         # leading
        -  {key: old}
        +outer: {key: old, added: "new"}
         unknown: keep
    "#);
    "leading comment"
)]
fn typed_collection_edits_retain_outside_comments(source: &str) -> String {
    #[derive(Deserialize)]
    struct Config {
        outer: std::collections::BTreeMap<String, String>,
    }

    let document = edit::<Config>(source, |root| {
        let mut outer = root.field("outer")?.into_mapping()?;
        outer.set_collection_style(CollectionStyle::Flow)?;
        outer.set("added", "new")?;
        Ok(())
    });
    assert_eq!(
        document.value().outer,
        std::collections::BTreeMap::from([
            ("key".to_owned(), "old".to_owned()),
            ("added".to_owned(), "new".to_owned()),
        ])
    );
    edit_diff(source, document.source())
}

#[test]
fn typed_collection_edits_use_document_comment_boundaries() {
    // A document suffix may carry the closing comment.
    // https://yaml.org/spec/1.2.2/#rule-l-document-suffix
    let source = indoc! {r"
        ---
        [ # open
          old
        ] # close
        ...
    "};
    let document = edit::<Vec<String>>(source, |root| {
        let mut root = root.into_sequence()?;
        root.set_collection_style(CollectionStyle::Block)?;
        root.push("new")?;
        Ok(())
    });
    assert_eq!(document.value(), &["old", "new"]);
    let diff = edit_diff(source, document.source());
    insta::assert_snapshot!(diff, @r#"
    @@ -1,5 +1,4 @@
    ----
    -[ # open
    -  old
    -] # close
    -...
    +--- # open
    +- old
    +- "new"
    +... # close
    "#);
}

#[test]
fn setting_root_to_null_refreshes_the_value_and_preserves_comments() {
    // The plain scalar `null` resolves to the core null tag.
    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    let source = indoc! {r"
        ---
        # leading
        old # inline
        ...
    "};
    let document = edit::<Option<String>>(source, |mut root| root.set(None::<String>));
    assert_eq!(document.value(), &None);
    let diff = edit_diff(source, document.source());
    insta::assert_snapshot!(diff, @"
    @@ -1,4 +1,4 @@
     ---
     # leading
    -old # inline
    +null # inline
     ...
    ");
}

#[test]
fn typed_scalar_style_edits_keep_comments_out_of_the_value() {
    // Indentation separates the trailing comment from the literal scalar.
    // https://yaml.org/spec/1.2.2/#8111-block-indentation-indicator
    // https://yaml.org/spec/1.2.2/#8112-block-chomping-indicator
    let source = indoc! {r"
          old
        # tail
    "};
    let document = edit::<String>(source, |mut root| {
        root.set_scalar_style(ScalarStyle::Literal)
    });
    assert_eq!(document.value(), "old");
    let diff = edit_diff(source, document.source());
    insta::assert_snapshot!(diff, @"
    @@ -1,2 +1,3 @@
    +  |-
       old
     # tail
    ");
}

// https://yaml.org/spec/1.2.2/#51-character-set
#[test_case("'old'", '\u{7f}'; "DEL in a single-quoted edit")]
#[test_case("'old'", '\u{80}'; "C1 control in a single-quoted edit")]
#[test_case("\"old\"", '\u{fffe}'; "double-quoted noncharacter")]
#[test_case("old", '\u{ffff}'; "plain fallback")]
#[test_case("'old'", '\u{feff}'; "content byte order mark")]
fn edited_scalars_escape_non_printable_characters(source: &str, character: char) {
    let value = format!("a{character}b");
    let mut document = Editable::<String>::parse(source).unwrap();
    document.edit(|mut root| root.set(&value)).unwrap();
    let yaml = document.into_source();
    assert!(!yaml.contains(character));
    assert_eq!(astral_yaml_serde::from_str::<String>(&yaml).unwrap(), value);
}

#[test]
fn normalization_preserves_an_escaped_noncharacter() {
    // A hexadecimal escape can represent a character excluded from printable YAML.
    // https://yaml.org/spec/1.2.2/#51-character-set
    // https://yaml.org/spec/1.2.2/#57-escaped-characters
    let document = Editable::<String>::parse(r#""a\uFFFFb""#).unwrap();
    let yaml = document.syntax().normalized_yaml().unwrap();
    assert!(!yaml.contains('\u{ffff}'));
    assert_eq!(
        astral_yaml_serde::from_str::<String>(&yaml).unwrap(),
        "a\u{ffff}b"
    );
}

#[test_case("'a\u{80}b'"; "single quoted")]
#[test_case("\"a\u{80}b\""; "double quoted")]
fn loading_reader_only_characters_preserves_unrelated_source(scalar: &str) {
    // The JSON compatibility rule permits additional literal characters in quoted input.
    // https://yaml.org/spec/1.2.2/#51-character-set
    let source = format!("keep : [x,   y]\nitem: &s {scalar} # data\ncopy: *s\n");
    let document = astral_yaml_serde::EditableYaml::parse(&source).unwrap();
    assert_eq!(
        document.into_source(),
        source.replace(scalar, r#""a\u0080b""#)
    );
}

#[test]
fn escaping_a_reader_only_character_can_require_an_explicit_key() {
    // The implicit key limit counts characters in the YAML source, including escape sequences.
    // https://yaml.org/spec/1.2.2/#822-block-mappings
    let key = "\u{7f}".repeat(171);
    let source = format!("'{key}': value\n");
    let document = Editable::<std::collections::BTreeMap<String, String>>::parse(&source).unwrap();
    assert_eq!(document.value()[&key], "value");
    assert_eq!(
        document.into_source(),
        format!("? \"{}\"\n: value\n", r"\u007F".repeat(171))
    );
}

#[test_case(ScalarStyle::SingleQuoted, "a\u{80}b"; "requires an escape")]
#[test_case(ScalarStyle::Plain, "true"; "would resolve to a boolean")]
fn incompatible_scalar_requests_fail_in_either_order(style: ScalarStyle, value: &str) {
    // Backslash escapes for non-printable characters require double quotes.
    // https://yaml.org/spec/1.2.2/#57-escaped-characters
    // https://yaml.org/spec/1.2.2/#732-single-quoted-style
    let mut document = Editable::<String>::parse("'old'").unwrap();
    let before = document
        .edit(|mut root| {
            root.set_scalar_style(style)?;
            root.set(value)
        })
        .unwrap_err();
    let after = document
        .edit(|mut root| {
            root.set(value)?;
            root.set_scalar_style(style)
        })
        .unwrap_err();
    assert!(before.message.contains("requested style"));
    assert_eq!(before.message, after.message);
    assert_eq!(document.source(), "'old'");
}

// https://yaml.org/spec/1.2.2/#74-flow-collection-styles
#[test]
fn comments_on_flow_commas_stay_between_the_same_items() {
    let source = "[1 # item\n , # gap\n 2\n\n # detached\n\n , # end\n ] # list";
    let mut doc = Editable::<Vec<u16>>::parse(source).unwrap();
    doc.edit(|root| root.into_sequence()?.push(3).map(|_| ()))
        .unwrap();
    insta::assert_snapshot!(doc.source(), @"
    [1 # item
      , # gap
      2, 3
    \x20\x20
      # detached
      , # end
      ]
    ... # list
    ");
    let error = doc
        .edit(|mut root| root.set_collection_style(CollectionStyle::Block))
        .unwrap_err();
    assert_eq!(
        error.message,
        "requested style is not representable in this context"
    );
}

#[test]
fn a_comment_before_the_first_remaining_key_moves_to_the_opening_brace() {
    let mut doc = Editable::<Value>::parse("{a: 1 # item\n , # gap\n b: 2}").unwrap();
    insta::assert_snapshot!(doc.syntax().normalized_yaml().unwrap(), @"
    {a: 1 # item
      , # gap
      b: 2}
    ");
    doc.edit(|root| root.into_mapping()?.remove_at(0)).unwrap();
    insta::assert_snapshot!(doc.source(), @"
    { # gap
      b: 2}
    ");
}

#[test]
fn replacing_a_collection_with_a_scalar_keeps_the_separator_comment() {
    let doc = edit::<Value>("[a\n , # gap\n b]", |mut root| root.set(42));
    insta::assert_snapshot!(doc.source(), @"42 # gap");
}
