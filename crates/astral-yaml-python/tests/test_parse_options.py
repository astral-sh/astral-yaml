import io
import sys
from collections.abc import Callable
from unittest.mock import Mock, call

import astral_yaml as yaml
import pytest
from inline_snapshot import snapshot


def test_parse_options_defaults() -> None:
    options = yaml.ParseOptions()
    assert options.max_depth == 64
    assert options.max_nodes == 1_000_000
    assert options.max_input_bytes == 64 * 1024 * 1024
    assert options.allow_under_indented_flow_nodes is False


def test_parse_options_are_read_only() -> None:
    options = yaml.ParseOptions(
        max_depth=128,
        max_nodes=0,
        max_input_bytes=42,
        allow_under_indented_flow_nodes=True,
    )
    assert options.max_depth == 128
    assert options.max_nodes == 0
    assert options.max_input_bytes == 42
    assert options.allow_under_indented_flow_nodes is True
    with pytest.raises(AttributeError):
        options.max_depth = 1  # ty: ignore[invalid-assignment]


@pytest.mark.parametrize("depth", [0, 129])
def test_invalid_max_depth(depth: int) -> None:
    with pytest.raises(ValueError, match="max_depth"):
        yaml.ParseOptions(max_depth=depth)


@pytest.mark.parametrize("field", ["max_depth", "max_nodes", "max_input_bytes"])
@pytest.mark.parametrize("value", [-1, 2 * (sys.maxsize + 1)])
def test_parse_limit_out_of_range(field: str, value: int) -> None:
    with pytest.raises(OverflowError):
        yaml.ParseOptions(**{field: value})  # ty: ignore[invalid-argument-type]


def test_parse_options_constructor() -> None:
    with pytest.raises(TypeError):
        yaml.ParseOptions(1)  # ty: ignore[too-many-positional-arguments]
    with pytest.raises(TypeError):
        yaml.ParseOptions(max_nodes="1")  # ty: ignore[invalid-argument-type]
    with pytest.raises(TypeError):
        yaml.ParseOptions(allow_under_indented_flow_nodes=1)  # ty: ignore[invalid-argument-type]


@pytest.mark.parametrize(
    ("load", "source", "expected"),
    [
        (yaml.loads, "1", 1),
        (yaml.load, io.StringIO("1"), 1),
        (yaml.loads_all, "1", [1]),
        (yaml.load_all, io.StringIO("1"), [1]),
    ],
)
def test_loader_options_argument(
    load: Callable[..., object], source: object, expected: object
) -> None:
    with pytest.raises(TypeError):
        load(source, yaml.ParseOptions())
    with pytest.raises(TypeError):
        load(source, options={})
    assert load(source, options=None) == expected


@pytest.mark.parametrize(
    ("load", "make_input", "expected"),
    [
        (yaml.loads, str, ["é", 1]),
        (yaml.loads, lambda s: bytearray(s, "utf-8"), ["é", 1]),
        (yaml.load, io.StringIO, ["é", 1]),
        (yaml.loads_all, str.encode, [["é", 1]]),
        (yaml.load_all, lambda s: io.BytesIO(s.encode()), [["é", 1]]),
    ],
)
def test_loader_limits(
    load: Callable[..., object], make_input: Callable[[str], object], expected: object
) -> None:
    source = "[é, 1]"
    options = yaml.ParseOptions(max_depth=2, max_nodes=3, max_input_bytes=7)
    assert load(make_input(source), options=options) == expected

    with pytest.raises(yaml.YAMLError, match="nesting limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_depth=1))
    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_nodes=2))
    with pytest.raises(yaml.YAMLError, match="input byte limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_input_bytes=6))


def test_depth_above_default() -> None:
    source = "[" * 128 + "]" * 128
    with pytest.raises(yaml.YAMLError, match="nesting limit exceeded"):
        yaml.loads(source)
    yaml.loads(source, options=yaml.ParseOptions(max_depth=128))


def test_zero_byte_limit() -> None:
    options = yaml.ParseOptions(max_input_bytes=0)
    assert yaml.load_all(io.BytesIO(), options=options) == []
    with pytest.raises(yaml.YAMLError, match="input byte limit exceeded"):
        yaml.load_all(io.BytesIO(b"1"), options=options)


def test_zero_node_limit() -> None:
    options = yaml.ParseOptions(max_nodes=0)
    assert yaml.loads_all("", options=options) == []
    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        yaml.loads_all("# comment", options=options)


@pytest.mark.parametrize("load", [yaml.load, yaml.load_all])
def test_short_reads_at_byte_limit(load: Callable[..., object]) -> None:
    reader = Mock()
    reader.read.side_effect = ["é", "x", "!"]
    with pytest.raises(yaml.YAMLError, match="input byte limit exceeded"):
        load(reader, options=yaml.ParseOptions(max_input_bytes=3))
    assert reader.read.call_args_list == [call(4), call(2), call(1)]


def test_read_size_does_not_overflow() -> None:
    options = yaml.ParseOptions(max_input_bytes=2 * sys.maxsize + 1)
    assert yaml.load(io.BytesIO(b"1"), options=options) == 1


def test_encoded_byte_limit() -> None:
    source = "abc".encode("utf-16-le")
    assert yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=6)) == "abc"
    with pytest.raises(yaml.YAMLError, match="input byte limit exceeded"):
        yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=5))


def test_decoded_byte_limit() -> None:
    source = "a界界".encode("utf-16-le")
    assert yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=7)) == "a界界"
    with pytest.raises(yaml.YAMLError) as exc:
        yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=6))
    assert str(exc.value) == snapshot(
        "decoded byte limit exceeded at bytes 4..6 (line 1, column 3)"
    )


def test_parser_limit_reports_original_byte_offsets() -> None:
    source = "[1]".encode("utf-16-le")
    with pytest.raises(yaml.YAMLError) as exc:
        yaml.load(io.BytesIO(source), options=yaml.ParseOptions(max_depth=1))
    assert str(exc.value) == snapshot(
        "nesting limit exceeded at bytes 2..4 (line 1, column 2)"
    )


def test_under_indented_flow_nodes_require_opt_in() -> None:
    # https://yaml.org/spec/1.2.2/#823-block-nodes
    source = "ports: [\n80, 443\n]"
    with pytest.raises(yaml.YAMLError, match="flow continuation must be indented"):
        yaml.loads(source)
    options = yaml.ParseOptions(allow_under_indented_flow_nodes=True)
    assert yaml.loads(source, options=options) == {"ports": [80, 443]}


def test_alias_counts_as_one_node() -> None:
    # https://yaml.org/spec/1.2.2/#3222-anchors-and-aliases
    source = "[&ports [80], *ports]"
    items = yaml.loads(source, options=yaml.ParseOptions(max_nodes=4))
    assert items[0] is items[1]

    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        yaml.loads(source, options=yaml.ParseOptions(max_nodes=3))


def test_recursive_alias_at_node_limit() -> None:
    options = yaml.ParseOptions(max_nodes=2, max_depth=2)
    items = yaml.loads("&root [*root]", options=options)
    assert items[0] is items


def test_node_limit_is_per_stream() -> None:
    options = yaml.ParseOptions(max_nodes=2)
    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        yaml.loads_all("--- 1\n--- 2\n--- 3\n", options=options)

    assert yaml.loads_all("--- 1\n--- 2\n", options=options) == [1, 2]


@pytest.mark.parametrize("limit", [200_000, 100_000_000])
def test_numeric_key_work_is_independent_of_parser_limits(limit: int) -> None:
    def mapping(size: int) -> str:
        return "---\n" + "".join(f"{i}: x\n" for i in range(size))

    # These mappings cost (1 + ... + 8191) + (1 + ... + 8192) = 67,108,864 units.
    source = mapping(8191) + mapping(8192)
    options = yaml.ParseOptions(max_nodes=limit, max_input_bytes=limit)
    yaml.loads_all(source, options=options)
    with pytest.raises(yaml.YAMLError, match="numeric mapping key work limit exceeded"):
        yaml.loads_all(source + mapping(1), options=options)
