import os
import sys
from collections.abc import Callable
from functools import partial
from io import BytesIO, StringIO
from pathlib import Path
from typing import NamedTuple

import astral_yaml
import pytest
from pytest_codspeed import BenchmarkFixture

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures" / "real-world"


class YamlAPI(NamedTuple):
    loads: Callable[[str], object]
    load: Callable[[BytesIO], object]
    dumps: Callable[[object], str]
    dump: Callable[[object, StringIO], None]


@pytest.fixture(
    params=[
        pytest.param("astral-yaml", id=pytest.HIDDEN_PARAM),
        pytest.param("pyyaml", marks=pytest.mark.compare),
        pytest.param("pyyaml-libyaml", marks=pytest.mark.compare),
        pytest.param("ryaml", marks=pytest.mark.compare),
    ]
)
def api(request: pytest.FixtureRequest) -> YamlAPI:
    if request.param == "astral-yaml":
        return YamlAPI(
            astral_yaml.loads,
            astral_yaml.load,
            partial(astral_yaml.dumps, style="flow"),
            partial(astral_yaml.dump, style="flow"),
        )

    if request.param == "ryaml":
        ryaml = pytest.importorskip(
            "ryaml", reason="install the compare dependency group for ryaml"
        )
        return YamlAPI(
            ryaml.loads,
            ryaml.load,
            ryaml.dumps,
            lambda value, stream: ryaml.dump(stream, value),
        )

    yaml = pytest.importorskip(
        "yaml", reason="install the compare dependency group for PyYAML"
    )
    if request.param == "pyyaml":
        loader, dumper = yaml.SafeLoader, yaml.SafeDumper
    else:
        loader, dumper = yaml.CSafeLoader, yaml.CSafeDumper
    load = partial(yaml.load, Loader=loader)
    dump = partial(
        yaml.dump,
        Dumper=dumper,
        default_flow_style=True,
        sort_keys=False,
        allow_unicode=True,
    )
    return YamlAPI(load, load, dump, dump)


@pytest.fixture(params=["small-config", "uv-ci", "airflow-compose"])
def document(request: pytest.FixtureRequest) -> str:
    if request.param == "small-config":
        return "name: café\nports: [8000, 8443]\nratio: 0.75\nenabled: true\n"
    return (FIXTURES / f"{request.param}.yaml").read_text(encoding="utf-8")


def test_loads(benchmark: BenchmarkFixture, document: str, api: YamlAPI) -> None:
    benchmark(api.loads, document)


def test_load(benchmark: BenchmarkFixture, document: str, api: YamlAPI) -> None:
    source = document.encode()

    @benchmark
    def read() -> None:
        api.load(BytesIO(source))


def test_dumps(benchmark: BenchmarkFixture, document: str, api: YamlAPI) -> None:
    value = astral_yaml.loads(document)
    benchmark(api.dumps, value)


def test_dump(benchmark: BenchmarkFixture, document: str, api: YamlAPI) -> None:
    value = astral_yaml.loads(document)

    @benchmark
    def write() -> None:
        api.dump(value, StringIO())


def retained_bytes(value: object) -> int:
    seen: set[int] = set()
    pending = [value]
    total = 0
    while pending:
        item = pending.pop()
        if id(item) in seen:
            continue
        seen.add(id(item))
        total += sys.getsizeof(item)
        if isinstance(item, dict):
            pending.extend(item.keys())
            pending.extend(item.values())
        elif isinstance(item, list):
            pending.extend(item)
    return total


@pytest.fixture(
    params=[
        "repeated-strings",
        "unique-strings",
        "repeated-keys",
        "late-keys",
        "public",
    ]
)
def corpus_documents(request: pytest.FixtureRequest) -> list[str]:
    name = request.param
    if name == "public":
        manifest = Path(__file__).with_name("python-corpus.txt")
        names = manifest.read_text(encoding="utf-8").splitlines()
        return [(FIXTURES / filename).read_bytes().decode() for filename in names]

    records = []
    for i in range(1000):
        unique_key = name == "unique-strings" or (name == "late-keys" and i < 128)
        key = f"record-name-{i}" if unique_key else "record-name"
        value = "record-value" if name == "repeated-strings" else f"record-value-{i}"
        records.append(f"- {{{key}: {value}}}")
    return ["\n".join(records)]


def test_loads_corpus(
    benchmark: BenchmarkFixture,
    corpus_documents: list[str],
    api: YamlAPI,
    request: pytest.FixtureRequest,
) -> None:
    @benchmark
    def read() -> None:
        for source in corpus_documents:
            api.loads(source)

    size = sum(retained_bytes(api.loads(source)) for source in corpus_documents)
    print(f"{request.node.name} retained {size} bytes")


def test_load_corpus(
    benchmark: BenchmarkFixture, corpus_documents: list[str], api: YamlAPI
) -> None:
    sources = [document.encode() for document in corpus_documents]

    @benchmark
    def read() -> None:
        for source in sources:
            api.load(BytesIO(source))


@pytest.mark.skipif(
    os.getenv("CODSPEED_RUNNER_MODE") != "memory",
    reason="requires CodSpeed memory mode",
)
@pytest.mark.parametrize("corpus_documents", ["public"], indirect=True)
def test_loads_corpus_retained(
    benchmark: BenchmarkFixture, corpus_documents: list[str]
) -> None:
    @benchmark
    def read() -> list[object]:
        # Keep every result alive until CodSpeed stops measuring.
        return [astral_yaml.loads(source) for source in corpus_documents]
