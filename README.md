# astral-yaml

A fast, safe [YAML 1.2.2](https://yaml.org/spec/1.2.2/) parser.

## Usage

See each crate (or Python package) for its APIs:

- [astral-yaml](./crates/astral-yaml/README.md): parsing, syntax, source spans, and comments
- [astral-yaml-serde](./crates/astral-yaml-serde/README.md): serialization and deserialization
- [astral-yaml-python](./crates/astral-yaml-python/README.md): Python bindings
- [yamlchk](./crates/yamlchk/README.md) checks and formats YAML files

See each or the following as well:

- [YAML conformance](docs/conformance.md) and [Serde limitations](docs/serde-limitations.md)
- [SECURITY.md](SECURITY.md) for resource limits and vulnerability reporting

## Development

See [CONTRIBUTING.md](CONTRIBUTING.md) for development setup and checks.

## Performance

astral-yaml aims to be significantly faster on real-world inputs
than every other widely used YAML parser, without sacrificing correctness.

See [benchmarks](benchmarks/README.md) as well as our
[published comparisons](https://astral-sh.github.io/astral-yaml/).

<div align="center">
  <a target="_blank" href="https://astral.sh" style="background:none">
    <img src="https://raw.githubusercontent.com/astral-sh/uv/main/assets/svg/Astral.svg" alt="Made by Astral">
  </a>
</div>
