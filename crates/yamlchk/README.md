# yamlchk

Check YAML 1.2 files and show proposed formatting changes as unified diffs.

```sh
yamlchk .
yamlchk --output-format pretty .github/workflows config.yaml
yamlchk --fix --line-length 100 config.yaml
```

Pass one or more paths. Directories are searched recursively for `.yaml` and
`.yml` files, including hidden directories such as `.github`. Discovery honors
Git ignore rules and skips symlinks. An explicitly named regular file is checked
regardless of its name or ignore status.

## Rules

Each finding includes a stable code and slug. The default output format is
`terse`. Use `--output-format pretty` to highlight the affected source.

```text
config.yaml:3:9: YC001 expected LF line endings (lineendings)
```

| Code | Slug | Checks |
| --- | --- | --- |
| YC001 | `lineendings` | First CRLF or bare CR in each file |
| YC002 | `flow-indentation` | Under-indented continuations in flow collections and quoted scalars |
| YC003 | `compatibility` | Parser warnings about directives and line breaks |
| YC004 | `unused-anchor` | Anchor definitions without an alias |
| YC005 | `line-length` | Lines longer than the limit, including comments and scalar content |
| YC006 | `mapping-keys` | Duplicate keys and key resolution errors under the YAML core schema |
| YC007 | `format` | Indentation, spacing, final newlines, and flow collection layout |

Key equality follows the Serde deserializer. Integer magnitudes must fit
in `u128`. Floating-point keys compare after rounding to `f64`, with all NaNs
equal and both signs of zero equal. YC006 also reports when the scan stops at
a work or byte limit.

## Fixes

`yamlchk` first converts line endings to LF in memory and parses that text.
The parser records each under-indented flow continuation for YC002.
YC007 marks the first layout change outside those repairs.
Other syntax and encoding errors stop checking that file and have no rule code.

The formatter uses two-space indentation, preserves sequences aligned with
their mapping key, and wraps flow collections to fit
`--line-length`, which defaults to 88 Unicode characters. The unified diff
shows all layout edits, including flow indentation repairs, against the LF input.

`--fix` writes the line-ending and layout edits together. Each changed layout
must parse strictly and preserve content, comment ownership, and LF endings.
The formatter repeats until another pass produces identical text. If the input is invalid,
verification fails, or eight rounds of edits still require another change,
the original file is preserved. If formatting fails, the other checks still
report findings on the normalized input.

Before replacing a file, `yamlchk` checks write access and rereads the original
bytes. A concurrent edit between the final check and the atomic rename can still
be lost. `yamlchk` copies the permission bits to the new file. Other hard links
still refer to the old file, and the replacement can lose extended attributes
and access control lists.

After a fix, remaining findings refer to the formatted text. The command
exits with 0 for clean files, 1 for invalid input or outstanding findings, and 2 for usage,
file, output, or formatter errors. If writing a diagnostic fails, `yamlchk`
continues checking and fixing the remaining files.

Rust callers can use the same formatter through `astral_yaml_serde::edit::format_stream`
or `DocumentSyntax::formatted_yaml` with the `editable` feature enabled.
