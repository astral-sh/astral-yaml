#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.14"
# dependencies = []
#
# [tool.uv]
# require-build-hashes = true
# preview-features = ["build-dependency-hashes"]
# ///
"""Render a completed Benchmark workflow run from its GitHub REST metadata on stdin."""

import json
import math
import sys
import time
import tomllib
from datetime import datetime, timedelta
from html import escape
from pathlib import Path
from string import Template
from typing import Any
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
LABELS = {"pyyaml": "PyYAML", "pyyaml-libyaml": "PyYAML + LibYAML"}


def query(fields: str) -> dict[str, Any]:
    body = '{repository(owner:"astral-sh",name:"astral-yaml"){' + fields + "}}"
    request = Request(
        "https://gql.codspeed.io/",
        data=json.dumps({"query": body}).encode(),
        headers={"Content-Type": "application/json"},
    )
    with urlopen(request, timeout=20) as response:
        payload = json.load(response)
    if payload.get("errors"):
        raise ValueError(payload["errors"])
    return payload["data"]["repository"]


def match_run(workflow: dict, runs: list[dict]) -> dict | None:
    start = datetime.fromisoformat(workflow["run_started_at"])
    # GitHub timestamps have second precision. CodSpeed includes milliseconds.
    end = datetime.fromisoformat(workflow["updated_at"]) + timedelta(seconds=1)
    matches = [
        run
        for run in runs
        if run["commit"]["hash"] == workflow["head_sha"]
        and start <= datetime.fromisoformat(run["date"]) < end
    ]
    if len(matches) > 1:
        raise ValueError("Multiple CodSpeed runs match the Benchmark workflow")
    return matches[0] if matches else None


def fetch_run(workflow: dict) -> dict:
    for _ in range(20):
        recent = query("paginatedRuns(take:100){runs{id status date commit{hash}}}")
        run = match_run(workflow, recent["paginatedRuns"]["runs"])
        if run and run["status"] == "COMPLETED":
            fields = "url date commit{hash} results{benchmark{uri} value}"
            return query(f"run(id:{json.dumps(run['id'])}){{{fields}}}")["run"]
        time.sleep(15)
    raise TimeoutError("No completed CodSpeed run for " + workflow["html_url"])


def uri(group: str, fixture: str, impl: str) -> str:
    if group == "services":
        return f"{RUST}deserialize_services_128::{impl}"
    if group in ("parse", "deserialize"):
        return f"{RUST}{group}::{fixture}[{impl}]"
    # pytest hides the implementation parameter for astral-yaml.
    suffix = "" if impl == BASELINE else f"-{impl}"
    return f"{PYTHON}test_{group}[{fixture}{suffix}]"


def timings(results: list[dict]) -> dict[str, float]:
    expected = {
        uri(group, fixture, impl)
        for group, (fixtures, implementations) in GROUPS.items()
        for fixture in fixtures
        for impl in implementations
    }
    values = {}
    for result in results:
        key = result["benchmark"]["uri"]
        if not key.startswith((RUST, PYTHON)):
            continue
        if key not in expected or key in values:
            raise ValueError(f"Unexpected or duplicate benchmark: {key}")
        seconds = result["value"]
        if (
            type(seconds) not in (int, float)
            or not math.isfinite(seconds)
            or seconds <= 0
        ):
            raise ValueError(f"Invalid time for {key}: {seconds}")
        values[key] = seconds
    if missing := expected - values.keys():
        raise ValueError(f"Missing benchmarks: {sorted(missing)}")
    return values


def versions(lock: str, names: set[str]) -> str:
    with (ROOT / lock).open("rb") as file:
        packages = tomllib.load(file)["package"]
    labels = []
    for name in sorted(names):
        versions = [p["version"] for p in packages if p["name"] == name]
        if len(versions) != 1:
            raise ValueError(f"Expected one version of {name} in {lock}")
        labels.append(f"<span>{LABELS.get(name, name)} {escape(versions[0])}</span>")
    return " ".join(labels)


def duration(seconds: float) -> str:
    for unit, scale in (("s", 1), ("ms", 1e3), ("µs", 1e6), ("ns", 1e9)):
        if seconds * scale >= 1:
            break
    return f"{seconds * scale:.2f} {unit}"


def chart(fixture: str, times: dict[str, float]) -> str:
    baseline = times[BASELINE]
    longest = max(times.values())
    rows = []
    for impl, seconds in times.items():
        rows.append(
            f'<tr style="--width:{100 * seconds / longest:.4f}%">'
            f'<th scope="row">{LABELS.get(impl, impl)}</th>'
            f"<td>{duration(seconds)}</td><td>{seconds / baseline:.2f}×</td></tr>"
        )
    return (
        f"<table><caption>{fixture}</caption>"
        "<thead><tr><th>Implementation</th><th>Time</th><th>Ratio</th></tr></thead>"
        f"<tbody>{''.join(rows)}</tbody></table>"
    )


def render(run: dict) -> str:
    values = timings(run["results"])
    charts = {}
    for group, (fixtures, implementations) in GROUPS.items():
        charts[group] = "".join(
            chart(
                fixture,
                {impl: values[uri(group, fixture, impl)] for impl in implementations},
            )
            for fixture in fixtures
        )

    sha = escape(run["commit"]["hash"])
    template = Template((ROOT / "benchmarks/pages.html").read_text())
    return template.substitute(
        **charts,
        sha=sha,
        short_sha=sha[:8],
        date=datetime.fromisoformat(run["date"]).date(),
        url=escape(run["url"]),
        astral=versions("Cargo.lock", {BASELINE}),
        rust=versions(
            "Cargo.lock",
            set(GROUPS["parse"][1] + GROUPS["deserialize"][1]) - {BASELINE},
        ),
        python=versions("uv.lock", {"pyyaml", "ryaml"}),
    )


if __name__ == "__main__":
    print(render(fetch_run(json.load(sys.stdin))))
