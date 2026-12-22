# Benchmarks

CI runs the Rust and Python benchmarks with CodSpeed's CPU simulation and
[memory](https://codspeed.io/docs/instruments/memory) instruments. Open a
benchmark in CodSpeed's memory view to see peak resident memory (RSS), peak
heap usage, total bytes allocated, and allocation counts.

The [published comparisons](https://astral-sh.github.io/astral-yaml/) show
simulated CPU time by default. Select **Memory** in the Rust or Python section
to compare peak heap usage. Each chart ranks implementations by the selected
metric and shows ratios relative to astral-yaml.

The local commands below measure elapsed time. Run them from the repository root.

## Rust

Run the parser, deserializer, and serializer benchmarks with Rust 1.89 or later.

```sh
cargo bench -p astral-yaml-dev --locked --bench yaml
```

Add `--features editable` to include editing. To select a workload, pass a
filter after `--`, e.g. `-- uv-ci`.

Use the `compare` target to run other implementations on the same inputs.

```sh
cargo bench -p astral-yaml-dev --locked --features compare --bench compare
```

- **Parsing.** `astral-yaml` builds a syntax tree. `ayaml` and `granit-parser`
  stream events. The benchmark checks document and node counts across all
  three and comment counts between `astral-yaml` and `granit-parser`.
  `granit-parser` uses strict indentation with comments enabled.
- **Deserialization.** Each implementation reads the full stream into generic
  values or deserializes a generated configuration into typed service structs.
  Both cases use `astral_yaml_serde::from_documents` for astral-yaml. The
  benchmark checks that the outputs agree before timing their construction
  and destruction.

## Python

Build the extension in release mode and benchmark the Python bindings.

```sh
uv run --locked --python 3.14 --no-editable pytest benchmarks --codspeed -m 'not compare'
```

Run ryaml and PyYAML's pure-Python and LibYAML backends in a separate process
to keep their allocations out of the astral-yaml measurements.

```sh
uv run --locked --python 3.14 --no-editable --group compare pytest benchmarks --codspeed -m compare
```

Read the median time per call in nanoseconds from `benchmarks[].stats.median_ns`
in `.codspeed/results_*.json`. Each API runs on a small configuration, the uv
CI workflow, and the Airflow Compose file.

- **Loading.** `loads` takes a string. `load` reads a fresh binary stream.
  PyYAML and ryaml interpret the uv workflow's `on` key as a boolean and
  expand Airflow's `<<` merge keys. astral-yaml treats both keys as strings
  under the YAML 1.2 core schema.
- **Dumping.** `dumps` returns a string. `dump` writes to a fresh text stream.
  All dumpers receive the same objects, including shared references, loaded by
  astral-yaml before timing. astral-yaml and PyYAML use flow style. PyYAML
  preserves insertion order and allows Unicode. ryaml uses block style and
  escapes non-ASCII characters. Quoting and line wrapping vary by emitter.

### Profile-guided builds

To build a profile-guided wheel, run these commands on a host that can load
the target extension. Maturin runs the Python API tests against an instrumented
build and uses the resulting profile to optimize the wheel.

```sh
rustup component add llvm-tools-preview
MATURIN_PGO=1 uv build --wheel
```

## Refresh the published comparisons

To check a dependency update on a pull request, add the `benchmarks:compare`
label. This runs both comparison suites, including on changes confined to
`crates/astral-yaml-serde/`, which normally run only the Rust benchmarks.

After merging, run [Rebuild benchmark site](https://github.com/astral-sh/astral-yaml/actions/workflows/benchmark-pages.yml)
on `main`, or dispatch it from the command line.

```sh
gh workflow run benchmark-pages.yml --ref main
```

The workflow runs both suites with the locked dependencies and publishes
the results to GitHub Pages once CodSpeed finishes processing them.
