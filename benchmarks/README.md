# Benchmarks

Run the parser, deserializer, and serializer benchmarks from the repository root:

```sh
cargo bench -p astral-yaml-dev --bench yaml --locked
```

Add `--features editable` for editing benchmarks. Pass a filter after `--` to
select a workload, such as `-- uv-ci`.

To compare parsing and deserialization with other implementations, use the `compare` target
(requires Rust 1.89 or later):

```sh
cargo bench -p astral-yaml-dev --features compare --bench compare --locked
```

The `parse` group counts documents and nodes across each fixture. `astral-yaml`
reads the counts from its syntax tree. `granit-parser` and `ayaml` count events
as they read the stream. `granit-parser` uses strict indentation and emits
comments. The benchmark checks all three parsers' document and node counts
before timing them. It also compares comment counts for `astral-yaml` and
`granit-parser`, since `ayaml` omits comments from its event stream.

The deserialization groups measure construction of values and typed structs
separately. Both use `ayaml::Deserializer` to read every document in the stream.

Pull requests confined to `crates/astral-yaml-serde/` run only the Rust benchmarks.
Add the `benchmarks:compare` label to run both suites and compare with other
implementations. Local `cargo bench` timings
measure elapsed time and are not directly comparable to CodSpeed's simulation.

## Python bindings

Run the Python benchmarks locally with a release build of the extension:

```sh
uv run --locked --python 3.14 --no-editable pytest benchmarks --codspeed -m 'not compare'
```

Run [ryaml](https://github.com/emmatyping/ryaml) and both the pure-Python and
LibYAML versions of PyYAML's safe loader and dumper in a separate process:

```sh
uv run --locked --python 3.14 --no-editable --group compare pytest benchmarks --codspeed -m compare
```

In CI, the `benchmarks:compare` label adds a separate job for these libraries.
This keeps their allocations out of the process measuring astral-yaml.

For local comparisons, read the per-call medians in nanoseconds from
`benchmarks[].stats.median_ns` in `.codspeed/results_*.json`.

Each public API is measured on a small configuration, the uv CI workflow, and
the Airflow Compose file, which uses anchors and aliases. `loads` reads text and
`load` reads a fresh binary stream. The dump benchmarks start from Python
objects constructed before timing. `dump` writes to a fresh text stream.

All loaders receive the original documents. PyYAML and ryaml interpret the uv
workflow's `on` key as a boolean and expand the Airflow file's `<<` merge keys.
astral-yaml reads both as strings under the YAML 1.2 core schema.

All dumpers receive the same values loaded by astral-yaml, including shared
objects. astral-yaml and PyYAML use flow style. PyYAML also preserves
insertion order and allows Unicode. ryaml's `dump` and `dumps` use block
style and escape non-ASCII characters by default. Quoting and line wrapping
also vary by emitter.

For a profile-guided wheel, run the following on a host that can load the
target extension:

```sh
rustup component add llvm-tools-preview
MATURIN_PGO=1 uv build --wheel
```

Maturin builds an instrumented extension, runs the Python API tests to collect a
profile, then uses it to build the optimized wheel.
