# YAML conformance

astral-yaml parses [YAML 1.2.2](https://yaml.org/spec/1.2.2/) and resolves
scalar types using the [core schema](https://yaml.org/spec/1.2.2/#103-core-schema).

## Character encodings

For byte input, `Source::from_bytes` uses YAML's
[encoding detection rules](https://yaml.org/spec/1.2.2/#52-character-encodings).
A nonempty stream must begin with a byte order mark or an ASCII character.

`parse` and `parse_with_options` take already decoded text. They accept an
initial non-ASCII character without a byte order mark. For example, `parse("é")`
succeeds, while `Source::from_bytes("é".as_bytes())` returns an error.

## Scalars and mapping keys

The parser stores each scalar’s resolved type alongside its decoded text and
style. For example, `!!int "01"` has type `ScalarType::Int` and text `01`.
Explicit core tags must match the node kind and scalar text. The parser rejects
`!!int bad` and `!!map []` even when a caller skips those nodes. Application tags
such as `!Port` retain their tag and leave the text for the application to interpret.

YAML 1.1's special scalars are not supported. In particular, the plain
scalars `yes`, `no`, `on`, `off`, and timestamps such as `2001-01-01` resolve as strings.

YAML 1.2 does not include [merge keys](https://yaml.org/type/merge.html), so
`<<` is an ordinary string key.

### Numeric limits

The parser checks both keys and values, even if the application skips them.

- [Integers](https://yaml.org/spec/1.2.2/#10213-integer) must fit in an
  `i128` or `u128` (−2¹²⁷ through 2¹²⁸ − 1).
- [Floats](https://yaml.org/spec/1.2.2/#10214-floating-point) may round to
  zero but must not overflow double precision (`f64`). Explicit infinities
  and NaN (`.inf`, `-.inf`, `.nan`) are valid.

The scalar’s resolved type determines which limit applies. For example,
`1e9999` and `!!float "1e9999"` overflow. To keep the text as a string,
write `"1e9999"` or `!!str 1e9999`.

### Duplicate mapping keys

The parser compares keys by [tag and content](https://yaml.org/spec/1.2.2/#3213-node-comparison)
and reports a duplicate at the second occurrence. For example, `1`, `01`, and
`0x1` are the same integer key. The float `1.0` and the string `"1"` are
distinct from that integer and from each other.

The parser compares integers exactly and floating-point keys as `f64`.
For example, `1.0` and `1.0000000000000001` round to the same key.
Positive and negative zero compare equal within each numeric type.
All spellings of NaN compare equal.

Scalar keys with application tags compare by tag and decoded text.
For example, `!Port 80` and `!Port 080` are distinct keys.

Sequence order matters, but mapping order does not. An alias compares as
its target. In recursive keys, aliases back to enclosing collections compare
equal only if they refer to the same collection.

## Directives and warnings

Call `stream.warnings()` after parsing to locate unknown directives and declarations of a
higher YAML 1.x minor version.

In a document that declares YAML 1.1, the iterator also reports each literal
`U+0085`, `U+2028`, or `U+2029`, which YAML 1.2 treats as content.
See YAML 1.2.2 [Directives](https://yaml.org/spec/1.2.2/#68-directives) and [line break characters](https://yaml.org/spec/1.2.2/#54-line-break-characters).

## Under-indented flow-style nodes

[Many YAML parsers](https://matrix.yaml.info/details/QB6E.html)
incorrectly allow under-indented flow-style nodes. For example:

```yaml
# invalid
foo: 'abc
def'

# valid
foo: 'abc
  def'
```

astral-yaml rejects that invalid example by default.

However, if you have inputs that you cannot fix for some reason, you
can opt into a **limited** escape hatch.
See `ParseOptions::allow_under_indented_flow_nodes` for more information.

Users are **strongly encouraged** to avoid enabling this escape hatch
unless absolutely necessary.

## Block scalars

A block scalar can include a final newline even when the file has none.
For example, `"|\n  text"` decodes to `"text\n"` because the parser treats
the end of the file as a line break.

This follows the YAML Test Suite's interpretation of an ambiguity in the specification.
See [yaml-test-suite#118](https://github.com/yaml/yaml-test-suite/issues/118).

An indented `#` can be part of a block scalar. Here `message` has the value
`"# heading\n"`.

```yaml
message: |
  # heading
```

When the scalar's indentation is inferred, leading empty lines cannot be more
indented than the first content line. That rule also applies when the first
content line starts with `#`. See
[yaml-test-suite#37](https://github.com/yaml/yaml-test-suite/issues/37).
