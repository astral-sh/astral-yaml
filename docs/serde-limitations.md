# Serde limitations

## Streaming deserialization

`from_str` starts deserializing as the parser reads the input. A custom
`Deserialize` implementation can run before the parser finds a duplicate
key or another syntax error later in the stream. `from_str` still reports
the syntax error, even if deserialization failed first. To validate the
entire input before running any visitors, use `astral_yaml::parse` followed
by `astral_yaml_serde::from_stream`.

`documents` reads one document at a time and stops at the first error.
An earlier document can succeed even if a later document is invalid.
The iterator checks only the documents you request.

The parser emits scalars, aliases, and collection boundaries in source
order. It keeps the keys of open mappings for duplicate detection. Serde
can borrow scalar text from the input. A collection's length can be
unknown when its visitor starts, so visitors must handle a missing size hint.

Following an alias, comparing complex mapping keys, or requesting
`Commented<T>` can require random access. In those cases the parser
reads the current document again to build a syntax tree. The tree is
shared across these requests and released at the end of the document.
The second pass never calls the user's `Deserialize` implementation.

## Enums and flattened fields

Suppose your configuration accepts a single `Device`. You add an untagged
enum so it can also accept a list of devices. Now `serial: 080` fails to
deserialize, even though the `serial` field is still a `String`.

```rust
use astral_yaml_serde::from_str;
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
struct Device {
    serial: String,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(untagged)]
enum Devices {
    One(Device),
    Many(Vec<Device>),
}

fn main() -> Result<(), astral_yaml_serde::Error> {
    let yaml = "serial: 080";
    let device: Device = from_str(yaml)?;
    assert_eq!(device.serial, "080");

    assert!(from_str::<Devices>(yaml).is_err());
    assert_eq!(from_str::<Devices>("serial: '080'")?, Devices::One(device));
    Ok(())
}
```

When deserializing `Device` directly, Serde asks astral-yaml-serde to
read `serial` as a string. The deserializer returns the text `"080"`.

For `Devices`, Serde reads the mapping once and tries each variant against
a buffered copy. At the time it reads `serial`, Serde hasn't asked for a
string yet, so astral-yaml-serde resolves `080` to the integer `80`.
By the time Serde tries `One(Device)`, the original text is gone and the
`String` field rejects the integer.

Serde also buffers values in internally tagged enums and fields marked
`#[serde(flatten)]`. If you need a string that would otherwise resolve to
a number, boolean, or null, quote it or tag it explicitly, e.g. `!!str 080`.

### Spans, comments, and tags

Serde's buffer also loses source spans, comments, and tags. `Spanned`,
`Commented`, and `Tagged` need direct access to the YAML deserializer.

For example, `One(Spanned<Device>)` fails even with `serial: '080'`.
Use `Spanned<Devices>` to capture the span of the whole value. Similarly,
wrap a struct with flattened fields in `Spanned` or `Commented` to capture
its span or comments.

## Optional values

Without an explicit tag, `None`, `Some(())`, `Some(None)`, and
`Some(Value::Null)` all serialize as `null`. Deserializing `null` as
`Option<T>` gives `None`. To distinguish a present null, use a struct
with a named field so that `Some` serializes as a mapping like `{value: null}`.

`Option<Tagged<T>>` also reads `!!null null` as `None`, discarding the tag.
`Tagged<Option<T>>` keeps the tag and reads the payload as `None`.
Serializing `Tagged<Option<T>>` fails for a `Some` payload with `!!null`
or a `None` payload with `!!str` or `!`.

### Optional values with application tags

With `Tagged<Option<String>>`, both `!Text null` and `!Text "null"` give
you the tag `!Text` and the value `None`. The deserializer checks the
decoded text, so quoting any YAML null spelling (empty text, `~`, `null`,
`Null`, or `NULL`) has no effect.

The serializer rejects `Some` containing any of these strings because it
would deserialize as `None`. To preserve the string `"null"`, move the
`Option` outside `Tagged` or into a field.

- If the tag can be absent, use `Option<Tagged<String>>`. Write `null`
  for `None` and `!Text "null"` for the tagged string.
- If the tag is required, put the optional field in a tagged mapping.
  Write `!Text {value: null}` for a field set to `None` and
  `!Text {value: "null"}` for one set to `Some("null")`.

### Enums with tagged and untagged variants

Quoting matters when you use `astral_yaml_serde::with::yaml_tag` with
an enum that mixes tagged and untagged variants. Serde buffers
`!Text "null"` as `{Text: "null"}` before choosing a variant. A
`Text(String)` variant accepts `!Text "null"` and rejects `!Text null`.

A `Text(Option<String>)` variant can read `!Text "null"` as
`Text(Some("null"))`, but serializing that value fails. Serde doesn't
tell the serializer which enums it buffers on read. Use a struct variant
such as `Text { value: Option<String> }` to write a tagged mapping.

## Numeric overflow

Numbers outside the [parser’s range](conformance.md#numeric-limits) produce
`ErrorKind::Syntax` even in ignored fields and fields of type `String`.

A number can also overflow the destination type. For example, the parser
accepts `256`, but deserializing it as a `u8` fails with `ErrorKind::Serde`.

## Duplicate mapping keys

The parser reports [duplicate keys](conformance.md#duplicate-mapping-keys)
as `ErrorKind::Syntax`, including in ignored fields.

The following mapping passes the parser's check because one key is an
integer and the other is a string.

```yaml
1: first
"1": second
```

If you deserialize this mapping into a `BTreeMap<String, String>`, both
keys become the string `"1"` and `"second"` overwrites `"first"`.
`HashMap` behaves the same way.

Serde's `MapAccess` doesn't tell the deserializer how the destination map
compares keys. To reject duplicates after conversion to the Rust key
type, annotate the map field with
[`serde_with::MapPreventDuplicates`](https://docs.rs/serde_with/latest/serde_with/struct.MapPreventDuplicates.html).

```rust
use std::collections::BTreeMap;

use astral_yaml_serde::from_str;
use serde::Deserialize;
use serde_with::{MapPreventDuplicates, serde_as};

#[serde_as]
#[derive(Deserialize)]
struct Config {
    #[serde_as(as = "MapPreventDuplicates<_, _>")]
    values: BTreeMap<String, String>,
}

fn main() -> Result<(), astral_yaml_serde::Error> {
    assert!(from_str::<Config>(r#"values: {1: first, "1": second}"#).is_err());

    let config: Config = from_str(r#"values: {1: first, "01": second}"#)?;
    assert_eq!(config.values["1"], "first");
    assert_eq!(config.values["01"], "second");
    Ok(())
}
```
