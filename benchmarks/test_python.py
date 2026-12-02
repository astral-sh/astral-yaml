from collections.abc import Callable
from functools import partial
from io import BytesIO, StringIO
from typing import NamedTuple

import astral_yaml
import pytest
from pytest_codspeed import BenchmarkFixture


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
        flow = astral_yaml.SerializationPolicy(collection_style="flow")
        return YamlAPI(
            astral_yaml.loads,
            astral_yaml.load,
            partial(astral_yaml.dumps, policy=flow),
            partial(astral_yaml.dump, policy=flow),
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
    fixtures = request.config.rootpath / "fixtures/real-world"
    return (fixtures / f"{request.param}.yaml").read_text(encoding="utf-8")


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
