# Editing YAML

astral-yaml-serde provides a transactional YAML editing API.

You can enable it with the `editable` feature:

```toml
[dependencies]
astral-yaml-serde = { version = "0.0.9", features = ["editable"] }
serde = { version = "1", features = ["derive"] }
```

The editing API has two top-level interfaces:

- Use `EditableYaml` to edit a YAML document without defining a Rust type for it.

- Use `Editable<T>` to edit a document that must deserialize as `T` after every edit.

Both editors let you borrow the YAML text with `source()` or take ownership
with `into_source()`. With `Editable<T>`, use `value()` or `into_value()`
to borrow or take ownership of the deserialized `T`.

## `EditableYaml`

To update `image` in this service configuration, pass its path and the
new value to `set_at()`.

```yaml
image: 'api:v1' # release
ports: [80]
```

```rust
use astral_yaml_serde::EditableYaml;

fn main() -> Result<(), astral_yaml_serde::Error> {
    let yaml = "image: 'api:v1' # release\nports: [80]\n";
    let mut service = EditableYaml::parse(yaml)?;
    service.set_at(["image"], "api:v2")?;
    print!("{}", service.source());
    Ok(())
}
```

The image keeps its quotes and inline comment.

```yaml
image: 'api:v2' # release
ports: [80]
```

`set_at()` serializes the Rust value you give it. For example,
`service.set_at(["ports"], [80, 443])?` writes a sequence. Passing
`"[80, 443]"` writes a string.

The path must already exist. To add a key, edit the parent mapping.
Both editors support the same [paths and callbacks](#paths-and-callbacks).

## `Editable<T>`

`Editable<T>` deserializes the document as `T` when you load it. Before
committing a change, it reparses the edited YAML, deserializes it as `T`,
and checks the values, alias targets, styles, and comments against the edit.
If the syntax is unchanged, it keeps the original `T`.

On error, `edit()` leaves both `source()` and `value()` unchanged. It can't
undo side effects of a custom `Deserialize` implementation.

Use one `edit()` call to append port `443` and add `retries: 3` if it's
missing. The callback receives a cursor at the document root.
`root.into_mapping()?` lets you edit both fields of that mapping.

```rust
use astral_yaml_serde::Editable;
use serde::Deserialize;

#[derive(Deserialize)]
struct Service {
    ports: Vec<u16>,
    #[serde(default)]
    retries: u8,
}

fn main() -> Result<(), astral_yaml_serde::Error> {
    let yaml = "image: 'api:v2' # release\nports: [80]\n";
    let mut service = Editable::<Service>::parse(yaml)?;
    assert_eq!(service.value().retries, 0);

    service.edit(|root| {
        let mut fields = root.into_mapping()?;
        fields.field("ports")?.into_sequence()?.push(443)?;
        fields.entry("retries")?.or_insert(3)?;
        Ok(())
    })?;

    assert_eq!(service.value().ports, [80, 443]);
    assert_eq!(service.value().retries, 3);
    print!("{}", service.source());
    Ok(())
}
```

```yaml
image: 'api:v2' # release
ports: [80, 443]
retries: 3
```

`Service` omits `image`, but the YAML keeps it and its comment.
The callback edits the fields of the original mapping. If you replace
the entire mapping, include every field you want to keep.

- On load, if `retries` is missing, `#[serde(default)]` sets the Rust
  field to `0` without adding a key to the YAML.
- During the edit, `or_insert(3)` adds `retries: 3` to the YAML if the
  key is missing. Use `fields.set("retries", 3)?` to overwrite an existing value.

## Editing with either interface

### Paths and callbacks

- Use `set_at()` to replace a value at an existing path.
- Use `edit_at()` to start a callback at that path.
- Use `edit()` to start a callback at the document root.

Inside a callback, `read()` sees changes made earlier in that callback.

Each string in a path is a literal key. For example, `["service.db"]`
selects a key containing a dot. `["service", "db"]` selects `db` inside
`service`.

To mix keys and zero-based sequence indices, import
`astral_yaml_serde::edit::edit_path`. For example,
`service.set_at(edit_path!["ports", 0], 8080)?` replaces the first port.

If a mapping key is an alias to a string, use that string in the path.
Editing the value preserves the alias key.

For non-string keys, use `key_at()` or `value_at()` to select a mapping
entry by index and `remove_at()` to delete it. Indices reflect earlier
edits in the same callback.

### Collection style and comments

- Nonempty mappings and sequences keep their style when possible, even
  if you replace them with a collection of the same kind.
- New collections inherit their parent's style. At the root, they default
  to block style.
- Empty collections use `{}` or `[]`. When you add the first entry,
  the same defaults apply as for a new collection.

The editor quotes new string keys as needed. For example, `x,y` needs
quotes only in a flow mapping, where commas separate entries. `true`
needs quotes in either style to keep it a string.

To override the style, call `set_collection_style()` on the collection's
cursor. For a new field, `fields.set()` returns that cursor. For an empty
collection, set the style in the same edit that adds the first entry.
The edit fails if you request block style for a nonempty collection
inside a flow collection.

This edit puts each port on its own line and adds a comment above `ports`.

```rust
use astral_yaml_serde::EditableYaml;
use astral_yaml_serde::edit::{CollectionStyle, CommentPlacement};

fn main() -> Result<(), astral_yaml_serde::Error> {
    let mut service = EditableYaml::parse("ports: [80, 443]\n")?;
    service.edit_at(["ports"], |mut ports| {
        ports.set_collection_style(CollectionStyle::Block)?;
        ports.append_comment(" HTTP and HTTPS", CommentPlacement::Leading)
    })?;
    print!("{}", service.source());
    Ok(())
}
```

```yaml
# HTTP and HTTPS
ports:
  - 80
  - 443
```

Pass the text after `#`, including the leading space. To put a comment
before existing comments, use `insert_comment()` with index `0`.

### Source preservation

Even before the first edit, `source()` can differ from the input.

- CR and CRLF line endings become LF.
- If the input starts with a non-ASCII character, the editor adds a
  UTF-8 byte order mark unless one is already present.
- The editor escapes literal non-printable characters in quoted scalars.

Editing a field can change spacing and scalar spelling in the surrounding
mapping or sequence. The editor may also reindent the collection or switch
it to flow style to keep comments attached to the same nodes. It copies
the rest of the source verbatim.

The editor preserves the order of comments attached to the same node.
Changing the layout can reorder comments attached to different nodes.

A comment on a comma in a flow collection stays before the next item or
key, or at the end for a trailing comma. If you remove the preceding items,
the comment can move to the opening `[` or `{`. Requesting block style
fails if the comment still needs a comma.

### Aliases

```yaml
default_port: &port 80
port: *port
```

Reading either field returns `80`. Edit `default_port` to change both values.
Edit `port` to replace just the alias.

A path can select an alias but cannot descend into its target. An edit
fails if a surviving alias would lose its anchor or refer to a different
node. If deserialization fails at an alias, the error path identifies the
alias and the byte span may point to its target.

### Errors and limits

A failed mutation aborts the edit even if the callback catches the error.
You can recover from a failed read or lookup and continue editing.

If the callback returns an error, the editor discards its changes.
Use `try_edit()` to return an application error type that implements
`From<astral_yaml_serde::Error>`. Inside the callback, use `root.at(path)?`
to select a descendant.

Both editors check for duplicate keys and limit alias expansion.
`parse_with_options()` configures the parser limits for loading and editing.

### Run the configuration example

To see how to increment a timeout with `update()`, run the
[configuration example](../crates/astral-yaml-serde/examples/edit-config.rs)
from the repository root.

```sh
cargo run -p astral-yaml-serde --features editable --example edit-config
```
