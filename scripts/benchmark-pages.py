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
    for _ in range(20):
        with urlopen(request, timeout=20) as response:
            payload = json.load(response)
        if payload.get("errors"):
            raise ValueError(payload["errors"])
        run = payload["data"]["repository"]["run"]
        if run and run["status"] == "COMPLETED":
            if run["commit"]["hash"] != sha:
                raise ValueError(f"CodSpeed run {run_id} does not match commit {sha}")
            return run
        time.sleep(15)
    raise TimeoutError(f"CodSpeed run {run_id} has not completed")


def uri(group: str, fixture: str, impl: str) -> str:
    if group == "services":
        return f"{RUST}deserialize_services_128::{impl}"
    if group in ("parse", "deserialize"):
        return f"{RUST}{group}::{fixture}[{impl}]"
    # pytest hides the implementation parameter for astral-yaml.
    suffix = "" if impl == BASELINE else f"-{impl}"
    return f"{PYTHON}test_{group}[{fixture}{suffix}]"


def timings(results: list[dict]) -> dict[str, float]:
    values = {}
    for result in results:
        benchmark = result["benchmark"]
        # CodSpeed reports CPU simulation and memory under the same URI.
        if benchmark["executor"] != "valgrind":
            continue
        key = benchmark["uri"]
        if not key.startswith((RUST, PYTHON)):
            continue
        if key in values:
            raise ValueError(f"Duplicate benchmark: {key}")
        seconds = result["value"]
        if (
            type(seconds) not in (int, float)
            or not math.isfinite(seconds)
            or seconds <= 0
        ):
            raise ValueError(f"Invalid time for {key}: {seconds}")
        values[key] = seconds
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


def chart(fixture: str, times: dict[str, float]) -> str:
    baseline = times[BASELINE]
    longest = max(times.values())
    rows = []
    for impl, seconds in sorted(times.items(), key=lambda item: item[1]):
        rows.append(
            f'<tr class="{impl}" style="--width:{100 * seconds / longest:.4f}%">'
            f'<th scope="row">{LABELS.get(impl, impl)}</th>'
            f"<td>{duration(seconds)}</td><td>{seconds / baseline:.2f}×</td></tr>"
        )
    return (
        f'<table aria-label="{fixture}"><thead><tr>'
        f'<th aria-label="Implementation">{fixture}</th>'
        "<th>Time</th><th>Ratio</th></tr></thead>"
        f"<tbody>{''.join(rows)}</tbody></table>"
    )


def render(run: dict) -> str:
    values = timings(run["results"])
    charts = {}
    for group, (fixtures, implementations) in GROUPS.items():
        tables = []
        for fixture in fixtures:
            times = {
                impl: values.pop(uri(group, fixture, impl)) for impl in implementations
            }
            tables.append(chart(fixture, times))
        charts[group] = "".join(tables)

    if values:
        raise ValueError(f"Unexpected benchmarks: {sorted(values)}")

    rust = versions("Cargo.lock", set(GROUPS["parse"][1] + GROUPS["deserialize"][1]))
    version = rust.pop(BASELINE)
    python = versions("uv.lock", {"pyyaml", "ryaml"})
    sha = escape(run["commit"]["hash"])
    template = Template((ROOT / "benchmarks/pages.html").read_text())
    return template.substitute(
        **charts,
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
