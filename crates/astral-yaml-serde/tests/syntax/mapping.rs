use test_case::test_case;

use super::support::{edit, edits};
use crate::syntax::DocumentSyntax;
use astral_yaml::{CollectionStyle, ParseOptions, ScalarStyle};
use astral_yaml_dev::indoc;

// https://yaml.org/spec/1.2.2/#733-plain-style
// https://yaml.org/spec/1.2.2/#912-document-markers
#[test_case("'---' : v", "---: v"; "document start")]
#[test_case("'...'\t: v", "...: v"; "document end")]
#[test_case("'a:' : v", "a:: v"; "trailing colon")]
#[test_case("'-' : v", "-: v"; "sequence indicator")]
#[test_case("'?' : v", "?: v"; "key indicator")]
#[test_case("{'a:' : v}", "{a:: v}"; "padded flow key")]
#[test_case("{'a:':v}", "{a:: v}"; "adjacent flow value")]
#[test_case("{'a:'}", "{a:: }"; "omitted flow value")]
#[test_case("['a:' : v]", "[{a:: v}]"; "compact pair")]
#[test_case("'ordinary'  : v", "ordinary  : v"; "keep harmless padding")]
fn plain_key_with_retained_separator(source: &str, expected: &str) {
    let mut document = DocumentSyntax::parse(source).unwrap();
    document
        .edit(|root| {
            let mapping = if source.starts_with('[') {
                root.item(0)?
            } else {
                root
            };
            mapping
                .into_mapping()?
                .key_at(0)?
                .set_scalar_style(ScalarStyle::Plain)
        })
        .unwrap();
    assert_eq!(document.source(), expected);
}

#[test_case("", "[]")]
#[test_case("  ", r#"["new"]"#)]
fn bom_preserves_indentless_sequence_columns(indent: &str, replacement: &str) {
    // A BOM may precede the document. A sequence used as a block mapping value
    // may align its dashes with the key.
    // https://yaml.org/spec/1.2.2/#911-document-prefix
    // https://yaml.org/spec/1.2.2/#823-block-nodes
    let source = format!("\u{feff}{indent}v:\n{indent}- old");
    let mut document = DocumentSyntax::parse(&source).unwrap();
    document
        .edit(|root| {
            let mut value = root.field("v")?;
            if replacement == "[]" {
                value.set([(); 0])?;
            } else {
                value.set(["new"])?;
            }
            value.set_collection_style(CollectionStyle::Flow)
        })
        .unwrap();
    assert_eq!(
        document.source(),
        format!("\u{feff}{indent}v: {replacement}")
    );
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case(false, 1022; "block at the limit")]
#[test_case(false, 1023; "block over the limit")]
#[test_case(true, 1022; "compact pair at the limit")]
#[test_case(true, 1023; "compact pair over the limit")]
fn key_edits_count_retained_padding(compact: bool, padding: usize) {
    let spaces = " ".repeat(padding);
    let entry = format!("a{spaces}: v");
    let source = if compact {
        format!("[{entry},   keep]")
    } else {
        entry
    };
    let mut document = DocumentSyntax::parse(&source).unwrap();
    document
        .edit(|root| {
            let mapping = if compact { root.at([0])? } else { root };
            mapping.into_mapping()?.key_at(0)?.set("éé")
        })
        .unwrap();
    let expected = if padding == 1022 {
        source.replacen('a', "éé", 1)
    } else if compact {
        "[{éé: v},   keep]".to_owned()
    } else {
        "éé: v".to_owned()
    };
    let prefix = if compact { "" } else { "\u{feff}" };
    assert_eq!(document.source(), format!("{prefix}{expected}"));
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("", "! ", 1022, ""; "non-specific tag at the block key limit")]
#[test_case("{", "", 1025, "}"; "long key in a braced mapping")]
fn key_edits_fit_the_original_byte_budget(open: &str, tag: &str, length: usize, close: &str) {
    let mapping = |key: &str| format!("{open}{tag}{key}: v{close}\n");
    let source = mapping(&"a".repeat(length));
    let mut document = DocumentSyntax::parse_with_options(
        &source,
        ParseOptions {
            max_input_bytes: source.len(),
            ..ParseOptions::default()
        },
    )
    .unwrap();
    let replacement = "b".repeat(length);
    document
        .edit(|root| {
            let mut fields = root.into_mapping()?;
            let mut key = fields.key_at(0)?;
            if tag.is_empty() {
                key.set(&replacement)
            } else {
                key.set(crate::Tagged {
                    tag: "!".to_owned(),
                    value: &replacement,
                })
            }
        })
        .unwrap();
    assert_eq!(document.source(), mapping(&replacement));
    assert_eq!(document.normalized_yaml().unwrap(), document.source());
}

// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test]
fn block_mapping_with_a_braced_first_key_counts_later_key_padding() {
    let source = format!("{{x: y}}: first\na{}: v", " ".repeat(1023));
    let mut document = DocumentSyntax::parse(&source).unwrap();
    document
        .edit(|root| root.into_mapping()?.key_at(1)?.set("bb"))
        .unwrap();
    insta::assert_snapshot!(document.source(), @"
    ? {x: y}
    : first
    bb: v
    ");
}

// https://yaml.org/spec/1.2.2/#742-flow-mappings
// https://yaml.org/spec/1.2.2/#822-block-mappings
#[test_case("[? ", ":v,   next]\n", true; "explicit compact pair")]
#[test_case("a:   first\n? ", "\n: v\n", false; "explicit block key")]
fn long_explicit_key_edits_preserve_surrounding_source(prefix: &str, suffix: &str, compact: bool) {
    let original = format!("'{}'", "a".repeat(1025));
    let replacement = format!("'{}'", "b".repeat(1025));
    let source = format!("{prefix}{original}{suffix}");
    let mut document = DocumentSyntax::parse(&source).unwrap();
    document
        .edit(|root| {
            if compact {
                root.at([0])?
                    .into_mapping()?
                    .key_at(0)?
                    .set("b".repeat(1025))
            } else {
                root.into_mapping()?.key_at(1)?.set("b".repeat(1025))
            }
        })
        .unwrap();
    assert_eq!(document.source(), format!("{prefix}{replacement}{suffix}"));
}

#[test]
fn flow_conversion_uses_content_indentation_after_properties() {
    // The block collection productions distinguish property indentation from entry indentation.
    // https://yaml.org/spec/1.2.2/#823-block-nodes
    let results = edits(
        [
            indoc! {r"
                outer: &mapping
                  items: &sequence
                    - x
                  untouched:   [a,b]
                copy: *sequence
            "},
            indoc! {r"
                outer: &mapping
                  items: &sequence
                  - x
                  untouched:   [a,b]
                copy: *sequence
            "},
        ],
        |editor| {
            let mapping = editor.mapping_entries(editor.root())?[0].1;
            let sequence = editor.mapping_entries(mapping)?[0].1;
            editor.set_collection_style(sequence, CollectionStyle::Flow)
        },
    );
    insta::assert_snapshot!(results, @"
    @@ -1,5 +1,4 @@
     outer: &mapping
    -  items: &sequence
    -    - x
    +  items: &sequence [x]
       untouched:   [a,b]
     copy: *sequence

    @@ -1,5 +1,5 @@
    -outer: &mapping
    -  items: &sequence
    -  - x
    -  untouched:   [a,b]
    +outer:
    +  &mapping ⏎
    +  items: &sequence [x]
    +  untouched: [a, b]
     copy: *sequence
    ");
}

#[test]
fn edits_inside_complex_keys_share_the_enclosing_mapping_context() {
    // An explicit block key can itself be a block sequence or mapping.
    // https://yaml.org/spec/1.2.2/#822-block-mappings
    let results = edits(
        [
            indoc! {r"
                ? - {nested: &a [old]}
                : *a
                outside:   [x,y]
            "},
            indoc! {r"
                {? [{nested: &a [old]}]: *a, outside:   [x,y]}
            "},
        ],
        |editor| {
            let key = editor.mapping_entries(editor.root())?[0].0;
            let mapping = editor.sequence_items(key)?[0];
            let sequence = editor.mapping_entries(mapping)?[0].1;
            let value = editor.sequence_items(sequence)?[0];
            editor.replace(value, "changed")?;
            editor.insert_item(sequence, 1, "{child: yes}").map(|_| ())
        },
    );
    insta::assert_snapshot!(results, @"
    @@ -1,3 +1,4 @@
    -? - {nested: &a [old]}
    +?
    +  - {nested: &a [changed, {child: yes}]}
     : *a
    -outside:   [x,y]
    +outside: [x, y]

    @@ -1 +1,2 @@
    -{? [{nested: &a [old]}]: *a, outside:   [x,y]}
    +{? [{nested: &a [changed, {child: yes}]}]
    +  : *a, outside: [x, y]}
    ");
}

#[test]
fn fallback_quoted_keys_can_retain_adjacent_value_indicators() {
    // A JSON-like key in a flow mapping allows the value immediately after the colon.
    // https://yaml.org/spec/1.2.2/#742-flow-mappings
    let source = indoc! {r#"
        {"old":value, untouched:   [a,b]}
    "#};
    let diff = edit(source, |editor| {
        let key = editor.mapping_entries(editor.root())?[0].0;
        editor.replace(key, "new, key")
    });
    insta::assert_snapshot!(diff, @r#"
    @@ -1 +1 @@
    -{"old":value, untouched:   [a,b]}
    +{"new, key":value, untouched:   [a,b]}
    "#);
}

#[test]
fn omitted_keys_retain_entries_without_value_indicators() {
    // Empty flow keys need an indicator when their key token disappears:
    // https://yaml.org/spec/1.2.2/#742-flow-mappings
    let results = edits(
        [
            indoc! {"
                {old}
            "},
            indoc! {"
                {old, retained: untouched}
            "},
        ],
        |editor| {
            let key = editor.mapping_entries(editor.root())?[0].0;
            editor.replace(key, "---")
        },
    );
    insta::assert_snapshot!(results, @"
    @@ -1 +1 @@
    -{old}
    +{: }

    @@ -1 +1 @@
    -{old, retained: untouched}
    +{: , retained: untouched}
    ");
}

#[test]
#[allow(clippy::too_many_lines, reason = "inline edit snapshots")]
fn indentless_sequences_can_become_empty_or_flow_values() {
    // A sequence used as a block mapping value may align its dashes with the key.
    // https://yaml.org/spec/1.2.2/#823-block-nodes
    let mut diffs = Vec::new();
    for source in [
        indoc! {r"
            items:
            - x
            other : kept
        "},
        indoc! {r"
            outer:
              items:
              - x
              other : kept
            outside : untouched
        "},
        indoc! {r"
            - items:
              - x
              other : kept
        "},
        indoc! {r"
            &mapping
            items:
            - x
            other : kept
        "},
        indoc! {r"
            items:
            - x
        "},
        indoc! {r"
            items:
            - x"},
    ] {
        for remove in [true, false] {
            diffs.push(edit(source, |editor| {
                let mut mapping = editor.root();
                if source.starts_with("outer:") {
                    mapping = editor.mapping_entries(mapping)?.remove(0).1;
                } else if source.starts_with('-') {
                    mapping = editor.sequence_items(mapping)?.remove(0);
                }
                let sequence = editor.mapping_entries(mapping)?.remove(0).1;
                if remove {
                    editor.remove_item(sequence, 0)
                } else {
                    editor.set_collection_style(sequence, CollectionStyle::Flow)
                }
            }));
        }
    }
    insta::assert_snapshot!(diffs.join("\n"), @r"
    @@ -1,3 +1,2 @@
    -items:
    -- x
    -other : kept
    +items: []
    +other: kept

    @@ -1,3 +1,2 @@
    -items:
    -- x
    -other : kept
    +items: [x]
    +other: kept

    @@ -1,5 +1,4 @@
     outer:
    -  items:
    -  - x
    -  other : kept
    +  items: []
    +  other: kept
     outside : untouched

    @@ -1,5 +1,4 @@
     outer:
    -  items:
    -  - x
    -  other : kept
    +  items: [x]
    +  other: kept
     outside : untouched

    @@ -1,3 +1,2 @@
    -- items:
    -  - x
    -  other : kept
    +- items: []
    +  other: kept

    @@ -1,3 +1,2 @@
    -- items:
    -  - x
    -  other : kept
    +- items: [x]
    +  other: kept

    @@ -1,4 +1,3 @@
    -&mapping
    -items:
    -- x
    -other : kept
    +&mapping ⏎
    +items: []
    +other: kept

    @@ -1,4 +1,3 @@
    -&mapping
    -items:
    -- x
    -other : kept
    +&mapping ⏎
    +items: [x]
    +other: kept

    @@ -1,2 +1 @@
    -items:
    -- x
    +items: []

    @@ -1,2 +1 @@
    -items:
    -- x
    +items: [x]

    @@ -1,2 +1 @@
    -items:
    -- x
    \ No newline at end of file
    +items: []
    \ No newline at end of file

    @@ -1,2 +1 @@
    -items:
    -- x
    \ No newline at end of file
    +items: [x]
    \ No newline at end of file
    ");
}

#[test_case(
    indoc! {r"
        a: b
        : c
    "}
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1,2 +1,2 @@
         a: b
        -: c
        +next: c
    ");
    "final newline"
)]
#[test_case(
    indoc! {r"
        a: b
        : c"}
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1,2 +1,2 @@
         a: b
        -: c
        \ No newline at end of file
        +next: c
        \ No newline at end of file
    ");
    "no final newline"
)]
fn empty_key_insertions_do_not_copy_a_preceding_line_break(source: &str) -> String {
    // Empty nodes: https://yaml.org/spec/1.2.2/#72-empty-nodes
    edit(source, |editor| {
        let key = editor.mapping_entries(editor.root())?.remove(1).0;
        editor.replace(key, "next")
    })
}

#[test_case(
    indoc! {r"
        [[[a]: b]: c]
    "}
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1 +1,3 @@
        -[[[a]: b]: c]
        +[{? [{? [new, a]
        +      : b}]
        +  : c}]
    ");
    "root pair"
)]
#[test_case(
    indoc! {r"
        outer: [[[a]: b]: c]
        outside : untouched
    "}
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1,2 +1,4 @@
        -outer: [[[a]: b]: c]
        +outer: [{? [{? [new, a]
        +      : b}]
        +  : c}]
         outside : untouched
    ");
    "nested pair"
)]
#[test_case(
    indoc! {r"
        [[[[a]: b]: c]: d]
    "}
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1 +1,4 @@
        -[[[[a]: b]: c]: d]
        +[{? [{? [{? [new, a]
        +          : b}]
        +      : c}]
        +  : d}]
    ");
    "recursive pair"
)]
fn nested_flow_pair_keys_expand_the_enclosing_rewrite(source: &str) -> String {
    // A single-pair mapping in a flow sequence can omit its braces.
    // https://yaml.org/spec/1.2.2/#742-flow-mappings
    edit(source, |editor| {
        let mut sequence = editor.root();
        if source.starts_with("outer:") {
            sequence = editor.mapping_entries(sequence)?.remove(0).1;
        }
        while let Ok(items) = editor.sequence_items(sequence) {
            let item = items[0];
            let Ok(entries) = editor.mapping_entries(item) else {
                break;
            };
            sequence = entries[0].0;
        }
        editor.insert_item(sequence, 0, "new").map(|_| ())
    })
}

#[test]
fn mapping_scalar_replacement_adds_omitted_value_indicators() {
    // Empty values: https://yaml.org/spec/1.2.2/#742-flow-mappings
    // Explicit entries: https://yaml.org/spec/1.2.2/#822-block-mappings
    let diffs = edits(
        [
            indoc! {r"
                {key}
            "},
            indoc! {r"
                {? key}
            "},
            indoc! {r"
                ? key
            "},
            indoc! {r"
                ?
            "},
            indoc! {r"
                ? key # note
            "},
            indoc! {"
                {key # a colon in a comment:\x20
                }
            "},
            indoc! {r"
                key:  # note
                other : 'untouched'
            "},
        ],
        |editor| {
            let value = editor.mapping_entries(editor.root())?.remove(0).1;
            editor.replace(value, "42")
        },
    );
    insta::assert_snapshot!(diffs, @"
    @@ -1 +1 @@
    -{key}
    +{key: 42}

    @@ -1 +1 @@
    -{? key}
    +{key: 42}

    @@ -1 +1 @@
    -? key
    +key: 42

    @@ -1 +1 @@
    -?
    +: 42

    @@ -1 +1 @@
    -? key # note
    +key: 42 # note

    @@ -1,2 +1,2 @@
    -{key # a colon in a comment: ⏎
    -}
    +{key: # a colon in a comment: ⏎
    +  42}

    @@ -1,2 +1,2 @@
    -key:  # note
    +key:  42 # note
     other : 'untouched'
    ");
}

#[test_case(
    indoc! {r#"
        {"key":"value"}
    "#},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key":"value"}
        +{next: "value"}
    "#);
    "string value"
)]
#[test_case(
    indoc! {r#"
        {"key":42}
    "#},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key":42}
        +{next: 42}
    "#);
    "numeric value"
)]
#[test_case(
    indoc! {r#"
        {"key":{}}
    "#},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key":{}}
        +{next: {}}
    "#);
    "mapping value"
)]
#[test_case(
    indoc! {r#"
        {"key" :"value"}
    "#},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key" :"value"}
        +{next: "value"}
    "#);
    "spaced colon"
)]
#[test_case(
    indoc! {r"
        key  :  value # note
        other : 'untouched'
    "},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1,2 +1,2 @@
        -key  :  value # note
        +next  :  value # note
         other : 'untouched'
    ");
    "block mapping"
)]
#[test_case(
    indoc! {r#"
        {"key":}
    "#},
    "next"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key":}
        +{next:}
    "#);
    "omitted value"
)]
#[test_case(
    indoc! {r#"
        {"key":"value"}
    "#},
    "'next'"
    => with |diff| insta::assert_snapshot!(diff, @r#"
        @@ -1 +1 @@
        -{"key":"value"}
        +{'next':"value"}
    "#);
    "quoted replacement"
)]
#[test_case(
    "key: value\n",
    "'first\n\n  second'"
    => with |diff| insta::assert_snapshot!(diff, @r"
        @@ -1 +1,4 @@
        -key: value
        +? 'first
        +
        +  second'
        +: value
    ");
    "multiline quoted block key"
)]
fn mapping_scalar_key_replacement_preserves_required_separation(
    source: &str,
    replacement: &str,
) -> String {
    // A JSON-like flow key permits an adjacent value. A multiline block key requires `?`.
    // https://yaml.org/spec/1.2.2/#742-flow-mappings
    // https://yaml.org/spec/1.2.2/#822-block-mappings
    edit(source, |editor| {
        let key = editor.mapping_entries(editor.root())?.remove(0).0;
        editor.replace(key, replacement)
    })
}

#[test]
fn mapping_scalar_key_replacement_can_require_explicit_notation() {
    // Implicit keys: https://yaml.org/spec/1.2.2/#822-block-mappings
    let source = indoc! {r"
        key: value
    "};
    let mut document = DocumentSyntax::parse(source).unwrap();
    let replacement = format!("\"{}\"", "\\x01".repeat(171));
    document
        .edit_syntax(|editor| {
            let key = editor.mapping_entries(editor.root())?.remove(0).0;
            editor.replace(key, &replacement)
        })
        .unwrap();
    let escaped = r"\u0001".repeat(171);
    assert_eq!(document.source(), format!("? \"{escaped}\"\n: value\n"));
}

#[test]
fn mapping_scalar_key_style_changes_preserve_required_separation() {
    // A plain flow key needs separation where a JSON-like quoted key allows an adjacent value.
    // https://yaml.org/spec/1.2.2/#742-flow-mappings
    let source = indoc! {r#"
        outer: {"key":"value"}
        other : 'untouched'
    "#};
    let diff = edit(source, |editor| {
        let mapping = editor.mapping_entries(editor.root())?.remove(0).1;
        let key = editor.mapping_entries(mapping)?.remove(0).0;
        editor.set_scalar_style(key, ScalarStyle::Plain)
    });
    insta::assert_snapshot!(diff, @r#"
    @@ -1,2 +1,2 @@
    -outer: {"key":"value"}
    +outer: {key: "value"}
     other : 'untouched'
    "#);
}

#[test]
#[allow(clippy::too_many_lines, reason = "multiline YAML fixtures")]
fn explicit_keys_accept_block_style_requests() {
    // An explicit block key may use a block scalar or collection.
    // https://yaml.org/spec/1.2.2/#822-block-mappings
    let mut diffs = Vec::new();
    for source in [
        indoc! {r"
            ? |2-
              key
            : value
        "},
        indoc! {r"
            ? >2-
              key
            : value
        "},
        indoc! {r"
            ? - a
              - b
            : value
        "},
        indoc! {r"
            ? k: v
            : value
        "},
        indoc! {r"
            ? [a, b]
            : value
        "},
        indoc! {r"
            ? {k: v}
            : value
        "},
        indoc! {r"
            outer:
              ? [a, b]
              : value
        "},
        indoc! {r"
            ? |2-
              key
            : [value]
        "},
    ] {
        diffs.push(edit(source, |editor| {
            let mut mapping = editor.root();
            if source.starts_with("outer:") {
                mapping = editor.mapping_entries(mapping)?.remove(0).1;
            }
            let (key, value) = editor.mapping_entries(mapping)?.remove(0);
            match editor.node(key)?.kind() {
                crate::syntax::NodeKind::Scalar { style, .. } => {
                    editor.set_scalar_style(key, *style)?;
                }
                _ => editor.set_collection_style(key, CollectionStyle::Block)?,
            }
            // Force a visible change even when the key already has its requested style.
            editor.replace(value, "updated")
        }));
    }
    insta::assert_snapshot!(diffs.join("\n"), @r#"
    @@ -1,3 +1,3 @@
     ? |2-
       key
    -: value
    +: updated

    @@ -1,3 +1,3 @@
     ? >2-
       key
    -: value
    +: updated

    @@ -1,3 +1,3 @@
     ? - a
       - b
    -: value
    +: updated

    @@ -1,2 +1,2 @@
     ? k: v
    -: value
    +: updated

    @@ -1,2 +1,4 @@
    -? [a, b]
    -: value
    +?
    +  - a
    +  - b
    +: updated

    @@ -1,2 +1,3 @@
    -? {k: v}
    -: value
    +?
    +  k: v
    +: updated

    @@ -1,3 +1,5 @@
     outer:
    -  ? [a, b]
    -  : value
    +  ?
    +    - a
    +    - b
    +  : updated

    @@ -1,3 +1,3 @@
    -? |2-
    +? |-
       key
    -: [value]
    +: updated
    "#);
}

#[test]
fn implicit_block_keys_keep_their_own_scalar_context() {
    // Flow collection indicators can occur inside a plain block key but must be quoted in flow.
    // https://yaml.org/spec/1.2.2/#733-plain-style
    let mut diffs = Vec::new();
    for source in [
        indoc! {r"
            old: value
        "},
        indoc! {r"
            {old: value}
        "},
        indoc! {r"
            outer:
              old: value
        "},
    ] {
        for key in ["'---'", "'...'", "'a,b'", "'a[b]'"] {
            diffs.push(edit(source, |editor| {
                let mut mapping = editor.root();
                if source.starts_with("outer:") {
                    mapping = editor.mapping_entries(mapping)?.remove(0).1;
                }
                let key_handle = editor.mapping_entries(mapping)?.remove(0).0;
                editor.replace_preserving_style(key_handle, key)
            }));
        }
    }
    insta::assert_snapshot!(diffs.join("\n"), @r#"
    @@ -1 +1 @@
    -old: value
    +---: value

    @@ -1 +1 @@
    -old: value
    +...: value

    @@ -1 +1 @@
    -old: value
    +a,b: value

    @@ -1 +1 @@
    -old: value
    +a[b]: value

    @@ -1 +1 @@
    -{old: value}
    +{---: value}

    @@ -1 +1 @@
    -{old: value}
    +{...: value}

    @@ -1 +1 @@
    -{old: value}
    +{"a,b": value}

    @@ -1 +1 @@
    -{old: value}
    +{"a[b]": value}

    @@ -1,2 +1,2 @@
     outer:
    -  old: value
    +  ---: value

    @@ -1,2 +1,2 @@
     outer:
    -  old: value
    +  ...: value

    @@ -1,2 +1,2 @@
     outer:
    -  old: value
    +  a,b: value

    @@ -1,2 +1,2 @@
     outer:
    -  old: value
    +  a[b]: value
    "#);
}

#[test]
#[allow(clippy::too_many_lines, reason = "inline edit snapshots")]
fn multiline_scalar_rewrites_use_enclosing_syntax_context() {
    // Line folding and continuation indentation depend on the scalar’s enclosing context.
    // https://yaml.org/spec/1.2.2/#63-line-prefixes
    // https://yaml.org/spec/1.2.2/#65-line-folding
    use crate::syntax::NodeKind;

    let mut diffs = Vec::new();
    for source in [
        indoc! {r"
            - key: 'old'
        "},
        indoc! {r"
            - key: ['old']
        "},
        indoc! {r"
            outer:
              - key: [['old']]
            untouched : value
        "},
        indoc! {r"
            - - key: 'old'
        "},
        indoc! {r#"
            - key: ["new\n\n"]
        "#},
    ] {
        diffs.push(edit(source, |editor| {
            let mut node = editor.root();
            loop {
                node = match editor.node(node)?.kind() {
                    NodeKind::Sequence { .. } => editor.sequence_items(node)?[0],
                    NodeKind::Mapping { .. } => editor.mapping_entries(node)?[0].1,
                    _ => break,
                };
            }
            if matches!(
                editor.node(node)?.kind(),
                NodeKind::Scalar {
                    style: ScalarStyle::DoubleQuoted,
                    ..
                }
            ) {
                return editor.set_scalar_style(node, ScalarStyle::SingleQuoted);
            }
            editor.replace_preserving_style(
                node,
                indoc! {r"
                    |+
                      new

                "},
            )
        }));
    }
    insta::assert_snapshot!(diffs.join("\n"), @r#"
    @@ -1 +1,4 @@
    -- key: 'old'
    +- key: 'new
    +
    +
    +    '

    @@ -1 +1,4 @@
    -- key: ['old']
    +- key: ['new
    +
    +
    +      ']

    @@ -1,3 +1,6 @@
     outer:
    -  - key: [['old']]
    +  - key: [['new
    +
    +
    +        ']]
     untouched : value

    @@ -1 +1,4 @@
    -- - key: 'old'
    +- - key: 'new
    +
    +
    +      '

    @@ -1 +1,4 @@
    -- key: ["new\n\n"]
    +- key: ['new
    +
    +
    +      ']
    "#);
}
