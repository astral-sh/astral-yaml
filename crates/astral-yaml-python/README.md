# astral-yaml for Python

`astral_yaml` reads and writes YAML 1.2 on CPython 3.11 and newer.

## Reading YAML

The loader uses the YAML 1.2 core schema. In this configuration, the port
numbers become Python integers and the unquoted word `on` stays a string.

```python
import astral_yaml as yaml

config = yaml.loads("ports: [80, 443]\nmode: on")
assert config == {"ports": [80, 443], "mode": "on"}
```

`load` and `loads` accept at most one document per call. Empty or
comment-only input returns `None`. A second document raises `yaml.YAMLError`.

Use `load_all` for an open text or binary file and `loads_all` for a string
or encoded bytes. Both return a list in document order. An empty or
comment-only stream gives `[]`, and an explicit empty document contributes
`None`. An error in any document raises during the call.

```python
configs = yaml.loads_all("---\nmode: on\n---\nports: [80, 443]\n")
assert configs == [{"mode": "on"}, {"ports": [80, 443]}]
```

The loader accepts only scalar keys. [Distinct YAML keys] must also be
distinct in Python. For example, `{true: first, 1: second}` raises
`yaml.YAMLError` because `True == 1` in Python.

### Parser options

All four loaders accept an immutable `ParseOptions` through `options=`.
Each call starts with fresh limits.

```python
options = yaml.ParseOptions(max_nodes=4)
items = yaml.loads("[&ports [80], *ports]", options=options)
assert items[0] is items[1]
```

The alias counts as one node because it reuses the inner list.

- `max_depth` defaults to 64 and accepts 1–128. The root counts as one level.
- `max_nodes` defaults to 1,000,000 across all documents in the stream.
  Comments, directives, byte order marks, and document end markers also count.
- `max_input_bytes` defaults to 64 MiB. Both the original input and its
  UTF-8 representation must fit.
- Set `allow_under_indented_flow_nodes=True` to accept [under-indented
  continuation lines] in flow collections and quoted scalars.

## Writing YAML

`dumps` returns YAML as a string, and `dump` writes it to a text stream.
Both use block style by default, with two spaces per indentation level.
Safe single-line string keys and values are plain. Strings such as `on`
and `2026-01-01` are quoted to preserve their type in YAML 1.1 readers.
Both functions accept an immutable `SerializationPolicy` through `policy=`.
To migrate from `style="flow"`, set `collection_style="flow"` and
`quoting_style="always"` to retain double quotes around every string.
Set `list_indentation="match_parent"` to align block sequence dashes with
their mapping key.
Empty collections use `[]` or `{}` in either style.

```python
config["ports"].append(8080)
assert yaml.dumps(config) == 'ports:\n  - 80\n  - 443\n  - 8080\nmode: "on"\n'
flow = yaml.SerializationPolicy(collection_style="flow", quoting_style="always")
assert yaml.dumps(config, policy=flow) == '{"ports": [80, 443, 8080], "mode": "on"}\n'

with open("config.yaml", "w", encoding="utf-8") as file:
    yaml.dump(config, file)

# In binary mode, load detects UTF-8, UTF-16, or UTF-32.
with open("config.yaml", "rb") as file:
    assert yaml.load(file) == config
```

Tuples serialize as sequences and load back as lists. If two dictionary
entries share a list, the dumper uses a YAML alias so the entries still
share a list when you read them back. Aliases also preserve cycles.

## Errors

- **YAML errors.** The loader and dumper raise `yaml.YAMLError` for invalid
  YAML, unsupported tags, and inputs that exceed [numeric limits] or
  resource limits.
  Parse errors report byte offsets in the original encoding for binary input
  and in UTF-8 for text.
- **Unsupported Python values.** The dumper accepts `None` and exact instances
  of `bool`, `int`, `float`, `str`, `list`, `tuple`, and `dict`. Other types
  raise `TypeError`.
- **I/O errors.** Exceptions from the file's `read` or `write` method
  propagate to the caller.

[Distinct YAML keys]: https://github.com/astral-sh/astral-yaml/blob/main/docs/conformance.md#duplicate-mapping-keys
[under-indented continuation lines]: https://github.com/astral-sh/astral-yaml/blob/main/docs/conformance.md#under-indented-flow-style-nodes
[numeric limits]: https://github.com/astral-sh/astral-yaml/blob/main/docs/conformance.md#numeric-limits
