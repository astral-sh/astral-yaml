#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
#
# [tool.uv]
# require-build-hashes = true
# preview-features = ["build-dependency-hashes"]
# ///
"""Render comparison results for a CodSpeed run ID and commit."""

import json
import math
import sys
import time
import tomllib
from datetime import datetime
from html import escape
from pathlib import Path
from string import Template
from urllib.request import Request, urlopen

ROOT = Path(__file__).resolve().parents[1]
RUST = "crates/astral-yaml-dev/benches/compare.rs::"
PYTHON = "benchmarks/test_python.py::"
BASELINE = "astral-yaml"
RUST_FIXTURES = ("kubernetes-guestbook", "openapi-petstore", "uv-ci")
PYTHON_FIXTURES = ("small-config", "uv-ci", "airflow-compose")
DESERIALIZERS = (BASELINE, "ayaml", "deser-yaml", "serde-saphyr")
GROUPS = {
    "parse": (RUST_FIXTURES, (BASELINE, "ayaml", "granit-parser")),
    "deserialize": (RUST_FIXTURES, (*DESERIALIZERS, "yaml_serde")),
    "services": (("services-128",), DESERIALIZERS),
    **{
        op: (PYTHON_FIXTURES, (BASELINE, "pyyaml", "pyyaml-libyaml", "ryaml"))
        for op in ("load", "loads", "dump", "dumps")
    },
}
LABELS = {"pyyaml": "PyYAML (Python)", "pyyaml-libyaml": "PyYAML (LibYAML)"}


def fetch_run(run_id: str, sha: str) -> dict:
    if not run_id:
        raise ValueError("Missing CodSpeed run ID")

    query = """
        query($id: String!) {
          repository(owner: "astral-sh", name: "astral-yaml") {
            run(id: $id) {
              status url date commit { hash }
              results { benchmark { uri executor } value }
            }
          }
        }
    """
    request = Request(
        "https://gql.codspeed.io/",
        data=json.dumps({"query": query, "variables": {"id": run_id}}).encode(),
        headers={"Content-Type": "application/json"},
    )
    deadline = time.monotonic() + 10 * 60
    while (remaining := deadline - time.monotonic()) > 0:
        with urlopen(request, timeout=min(20, remaining)) as response:
            payload = json.load(response)
        if payload.get("errors"):
            raise ValueError(payload["errors"])

        run = payload["data"]["repository"]["run"]
        status = run["status"] if run else "not found"
        print(f"CodSpeed run {run_id}: {status}", file=sys.stderr)
        if run and status == "COMPLETED":
            if run["commit"]["hash"] != sha:
                raise ValueError(f"CodSpeed run {run_id} does not match commit {sha}")
            return run

        remaining = deadline - time.monotonic()
        if remaining > 0:
            time.sleep(min(15, remaining))

    raise TimeoutError(f"CodSpeed run {run_id} did not complete within 10 minutes")


def uri(group: str, fixture: str, impl: str) -> str:
    if group == "services":
        return f"{RUST}deserialize_services_128::{impl}"
    if group in ("parse", "deserialize"):
        return f"{RUST}{group}::{fixture}[{impl}]"
    # pytest hides the implementation parameter for astral-yaml.
    suffix = "" if impl == BASELINE else f"-{impl}"
    return f"{PYTHON}test_{group}[{fixture}{suffix}]"


def measurements(results: list[dict], executor: str) -> dict[str, float]:
    values = {}
    for result in results:
        benchmark = result["benchmark"]
        if benchmark["executor"] != executor:
            continue
        key = benchmark["uri"]
        if not key.startswith((RUST, PYTHON)):
            continue
        if key in values:
            raise ValueError(f"Duplicate {executor} benchmark: {key}")
        # CodSpeed reports simulated seconds and peak heap bytes under the same URI.
        value = result["value"]
        if (
            type(value) not in (int, float)
            or not math.isfinite(value)
            or value < 0
            or (executor == "valgrind" and value == 0)
            or (executor == "memory" and not value.is_integer())
        ):
            raise ValueError(f"Invalid {executor} measurement for {key}: {value}")
        values[key] = value
    return values


def versions(lock: str, names: set[str]) -> dict[str, str]:
    with (ROOT / lock).open("rb") as file:
        packages = tomllib.load(file)["package"]
    pinned = {}
    for name in sorted(names):
        matches = [p["version"] for p in packages if p["name"] == name]
        if len(matches) != 1:
            raise ValueError(f"Expected one version of {name} in {lock}")
        pinned[name] = escape(matches[0])
    return pinned


def duration(seconds: float) -> str:
    for unit, scale in (("s", 1), ("ms", 1e3), ("µs", 1e6), ("ns", 1e9)):
        if seconds * scale >= 1:
            break
    return f"{seconds * scale:.2f} {unit}"


def heap_size(size: float) -> str:
    if size < 1024:
        return f"{size:.0f} B"
    for unit in ("KiB", "MiB", "GiB"):
        size /= 1024
        if size < 1024:
            break
    return f"{size:.2f} {unit}"


def chart(fixture: str, metric: str, values: dict[str, float]) -> str:
    label, format_value = (
        ("Time", duration) if metric == "cpu" else ("Peak heap", heap_size)
    )
    baseline = values[BASELINE]
    largest = max(values.values())
    rows = []
    for impl, value in sorted(values.items(), key=lambda item: item[1]):
        width = 100 * value / largest if largest else 0
        ratio = f"{value / baseline:.2f}×" if baseline else "—"
        rows.append(
            f'<tr class="{impl}" style="--width:{width:.4f}%">'
            f'<th scope="row">{LABELS.get(impl, impl)}</th>'
            f"<td>{format_value(value)}</td><td>{ratio}</td></tr>"
        )
    return (
        f'<table class="{metric}" aria-label="{fixture} {label.lower()}"><thead><tr>'
        f'<th aria-label="Implementation">{fixture}</th>'
        f"<th>{label}</th><th>Ratio</th></tr></thead>"
        f"<tbody>{''.join(rows)}</tbody></table>"
    )


def tabs(language: str) -> str:
    return (
        f'<div class="metrics" role="radiogroup" aria-label="{language} metric">'
        f'<label><input type="radio" name="{language}" value="cpu" checked><span>CPU</span></label>'
        f'<label><input type="radio" name="{language}" value="memory"><span>Memory</span></label>'
        "</div>"
    )


def charts(results: list[dict], metric: str) -> dict[str, str]:
    values = measurements(results, "valgrind" if metric == "cpu" else "memory")
    # Runs from before the memory instrument was enabled only have CPU results.
    if metric == "memory" and not values:
        return {}

    groups = {}
    for group, (fixtures, implementations) in GROUPS.items():
        tables = []
        for fixture in fixtures:
            samples = {}
            for impl in implementations:
                key = uri(group, fixture, impl)
                if key not in values:
                    raise ValueError(f"Missing {metric} benchmark: {key}")
                samples[impl] = values.pop(key)
            tables.append(chart(fixture, metric, samples))
        groups[group] = "".join(tables)

    if values:
        raise ValueError(f"Unexpected {metric} benchmarks: {sorted(values)}")
    return groups


def render(run: dict) -> str:
    cpu = charts(run["results"], "cpu")
    memory = charts(run["results"], "memory")
    rust = versions("Cargo.lock", set(GROUPS["parse"][1] + GROUPS["deserialize"][1]))
    version = rust.pop(BASELINE)
    python = versions("uv.lock", {"pyyaml", "ryaml"})
    sha = escape(run["commit"]["hash"])
    template = Template((ROOT / "benchmarks/pages.html").read_text())
    return template.substitute(
        **{group: cpu[group] + memory.get(group, "") for group in GROUPS},
        rust_tabs=tabs("Rust") if memory else "",
        python_tabs=tabs("Python") if memory else "",
        metric_label="simulated CPU time or peak heap usage"
        if memory
        else "simulated CPU time",
        sha=sha,
        short_sha=sha[:8],
        date=datetime.fromisoformat(run["date"]).date(),
        url=escape(run["url"]),
        version=version,
        rust=" ".join(f"<span>{name} {v}</span>" for name, v in rust.items()),
        pyyaml=python["pyyaml"],
        ryaml=python["ryaml"],
    )


if __name__ == "__main__":
    print(render(fetch_run(sys.argv[1], sys.argv[2])))
