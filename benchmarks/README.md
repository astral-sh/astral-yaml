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

The `parse` group counts documents, nodes, and comments across each fixture.
`astral-yaml` builds a syntax tree and reads the counts from it. `granit-parser`
counts events as it reads the stream, with strict indentation and comments enabled.
The benchmark checks that both parsers return the same counts before timing them.
The deserialization groups measure construction of values and typed structs separately.

Pull requests receive CodSpeed reports. Add the `benchmarks:compare` label to
include comparisons with other implementations. Local `cargo bench` timings
measure elapsed time and are not directly comparable to CodSpeed's simulation.

## Python bindings

Run the Python benchmarks locally with a release build of the extension:

```sh
uv run --locked --python 3.14 --no-editable pytest benchmarks --codspeed -s -m 'not compare'
```

Run [ryaml](https://github.com/emmatyping/ryaml) and both the pure-Python and
LibYAML versions of PyYAML's safe loader and dumper in a separate process:

```sh
uv run --locked --python 3.14 --no-editable --group compare pytest benchmarks --codspeed -s -m compare
```

In CI, the `benchmarks:compare` label adds a separate job for these libraries.
This keeps their allocations out of the process measuring astral-yaml.

For local comparisons, read the per-call medians in nanoseconds from
`benchmarks[].stats.median_ns` in `.codspeed/results_*.json`.

Each public API is measured on a small configuration, the uv CI workflow, and
the Airflow Compose file, which uses anchors and aliases. `loads` reads text and
`load` reads a fresh binary stream. The dump benchmarks start from Python
objects constructed before timing. `dump` writes to a fresh text stream.

The loaders also read sequences of mappings with repeated or unique strings.
Two cases vary the values and repeat a field name, either from the start or
after a prefix of distinct keys. The corpus benchmarks load every fixture
listed in [python-corpus.txt](python-corpus.txt). Each loader must accept
every listed document.

With `-s`, pytest prints the retained size in bytes for the synthetic and
public `loads` workloads.
This sums `sys.getsizeof` once per distinct object reachable through lists
and dictionaries, including keys. The corpus total sums these measurements
per document. The size calculation runs outside the timed region.

CI also runs the astral-yaml `loads` workloads in
[CodSpeed memory mode](https://codspeed.io/docs/instruments/memory).
Total allocated bytes and allocation count include temporary allocations
by the parser and Python. Peak heap measures the most allocated memory
live at once. The public workload releases each result before loading the
next document. `test_loads_corpus_retained[public]` keeps all results alive
through the end of the measurement.

The memory run sets `PYTHONMALLOC=malloc` so CodSpeed can observe small
Python allocations individually. It disables physical memory tracking.
For a representative peak RSS comparison, run each build in a fresh process
with CPython's default allocator.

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
