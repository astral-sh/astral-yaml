import io
import sys
from collections.abc import Callable
from unittest.mock import Mock

import astral_yaml as yaml
import pytest
from inline_snapshot import snapshot


def test_parse_options() -> None:
    options = yaml.ParseOptions()
    assert options.max_depth == 64
    assert options.max_nodes == 1_000_000
    assert options.max_input_bytes == 64 * 1024 * 1024
    assert options.allow_under_indented_flow_nodes is False
    with pytest.raises(AttributeError):
        options.max_depth = 1  # ty: ignore[invalid-assignment]
    with pytest.raises(TypeError):
        yaml.ParseOptions(1)  # ty: ignore[too-many-positional-arguments]


@pytest.mark.parametrize("depth", [0, 129])
def test_invalid_max_depth(depth: int) -> None:
    with pytest.raises(ValueError, match="max_depth"):
        yaml.ParseOptions(max_depth=depth)


@pytest.mark.parametrize(
    ("load", "make_input", "expected"),
    [
        (yaml.loads, str, ["é"]),
        (yaml.load, io.StringIO, ["é"]),
        (yaml.loads_all, lambda s: bytearray(s, "utf-8"), [["é"]]),
        (yaml.load_all, lambda s: io.BytesIO(s.encode()), [["é"]]),
    ],
)
def test_loader_limits(
    load: Callable[..., object], make_input: Callable[[str], object], expected: object
) -> None:
    source = "[é]"
    options = yaml.ParseOptions(max_depth=2, max_nodes=2, max_input_bytes=4)
    with pytest.raises(TypeError):
        load(make_input(source), options)
    assert load(make_input(source), options=options) == expected

    with pytest.raises(yaml.YAMLError, match="nesting limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_depth=1))
    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_nodes=1))
    with pytest.raises(yaml.YAMLError, match="input byte limit exceeded"):
        load(make_input(source), options=yaml.ParseOptions(max_input_bytes=3))


def test_under_indented_flow_nodes_require_opt_in() -> None:
    # https://yaml.org/spec/1.2.2/#823-block-nodes
    source = "ports: [\n80, 443\n]"
    with pytest.raises(yaml.YAMLError, match="flow continuation must be indented"):
        yaml.loads(source, options=None)
    options = yaml.ParseOptions(allow_under_indented_flow_nodes=True)
    assert yaml.loads(source, options=options) == {"ports": [80, 443]}


def test_python_scalar_construction() -> None:
    assert yaml.loads("[! 1, 010, 0x10]") == ["1", 10, 16]


def test_explicit_core_tags() -> None:
    values = yaml.loads(
        "!!seq [!!str 1, !!bool 'TRUE', !!float '1', !!int '0x10', !!map {x: !!null '~'}]"
    )
    assert values == ["1", True, 1.0, 16, {"x": None}]
    assert isinstance(values[2], float)


def _loads_error(data: str | bytes) -> str:
    with pytest.raises(yaml.YAMLError) as exc:
        yaml.loads(data)
    return str(exc.value)


def test_loads_rejects_multiple_documents() -> None:
    assert _loads_error("---\nfirst\n---\nsecond\n") == snapshot(
        "expected one YAML document at bytes 10..20 (line 3, column 1)"
    )


def test_loads_rejects_equal_bool_and_int_keys() -> None:
    assert _loads_error("{true: first, 1: second}") == snapshot(
        "duplicate mapping key at bytes 14..15 (line 1, column 15)"
    )


def test_loads_rejects_equal_keys_through_a_tagged_alias() -> None:
    assert _loads_error("[&n !!float '1', {1: a, *n : b}]") == snapshot(
        "duplicate mapping key at bytes 24..26 (line 1, column 25)"
    )


def test_loads_rejects_duplicate_nan_keys() -> None:
    assert _loads_error("{.nan: a, .NaN: b}") == snapshot(
        "duplicate mapping key at bytes 10..14 (line 1, column 11)"
    )


def test_loads_rejects_duplicate_keys_before_dict_construction() -> None:
    assert _loads_error("{[1]: a, [1]: b}".encode("utf-16-le")) == snapshot(
        "duplicate mapping key at bytes 18..24 (line 1, column 10)"
    )


def test_loads_rejects_keys_that_round_to_the_same_float() -> None:
    assert _loads_error("{1.0: a, 1.0000000000000001: b}") == snapshot(
        "duplicate mapping key at bytes 9..27 (line 1, column 10)"
    )


def test_loads_rejects_oversized_integer_value() -> None:
    assert _loads_error(f"n: {-(2**127) - 1}") == snapshot(
        "integer out of range at bytes 3..43 (line 1, column 4)"
    )


@pytest.mark.parametrize(
    ("sign", "value"), [("", 2**128 - 1), ("+", 2**128 - 1), ("-", -(2**127)), ("-", 0)]
)
def test_integer_range_ignores_leading_zeroes(sign: str, value: int) -> None:
    assert yaml.loads(sign + "0" * 5000 + str(abs(value))) == value


@pytest.mark.parametrize("spelling", [hex(2**128 - 1), oct(2**128 - 1)])
def test_wide_radix_integers(spelling: str) -> None:
    assert yaml.loads(spelling) == 2**128 - 1


def test_loads_rejects_sequence_key() -> None:
    assert _loads_error("{[1]: a}") == snapshot(
        "collection keys cannot be used in a Python dict at bytes 1..4 (line 1, column 2)"
    )


def test_loads_rejects_custom_tag() -> None:
    assert _loads_error("!custom text") == snapshot(
        "unsupported YAML tag !custom at bytes 0..12 (line 1, column 1)"
    )


def test_loads_rejects_int_tag_on_sequence() -> None:
    assert _loads_error("!!int []") == snapshot(
        "tag does not match node kind at bytes 0..8 (line 1, column 1)"
    )


def test_loads_rejects_float_overflow() -> None:
    assert _loads_error("1e10000") == snapshot(
        "float out of range at bytes 0..7 (line 1, column 1)"
    )


def test_loads_reports_unterminated_flow_sequence() -> None:
    assert _loads_error("[") == snapshot(
        "unterminated flow sequence at bytes 1..1 (line 1, column 2)"
    )


def test_loads_rejects_invalid_utf8() -> None:
    assert _loads_error(b"\xff") == snapshot(
        "invalid UTF-8 at bytes 0..1 (line 1, column 1)"
    )


def test_loads_reports_byte_offsets_in_utf16() -> None:
    assert _loads_error("!!bool x".encode("utf-16-le")) == snapshot(
        "scalar does not match its tag at bytes 14..16 (line 1, column 8)"
    )


def test_decoded_byte_limit() -> None:
    source = "a界界".encode("utf-16-le")
    assert yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=7)) == "a界界"
    with pytest.raises(yaml.YAMLError) as exc:
        yaml.loads(source, options=yaml.ParseOptions(max_input_bytes=6))
    assert str(exc.value) == snapshot(
        "decoded byte limit exceeded at bytes 4..6 (line 1, column 3)"
    )


def test_unpaired_surrogate() -> None:
    with pytest.raises(yaml.YAMLError, match="surrogates"):
        yaml.loads("\ud800")


@pytest.mark.parametrize("load", [yaml.loads, yaml.load, yaml.loads_all, yaml.load_all])
def test_wrong_input_type(load: Callable[[object], object]) -> None:
    with pytest.raises(TypeError):
        load(object())


def test_short_reads() -> None:
    reader = Mock()
    reader.read.side_effect = ["fir", "st", ""]
    assert yaml.load(reader, options=yaml.ParseOptions(max_input_bytes=5)) == "first"
    reader.read.assert_called_with(1)

    reader.read.side_effect = [b"first", ""]
    with pytest.raises(TypeError, match="mixed text and binary"):
        yaml.load(reader)


def test_read_size_does_not_overflow() -> None:
    options = yaml.ParseOptions(max_input_bytes=2 * sys.maxsize + 1)
    assert yaml.load(io.BytesIO(b"1"), options=options) == 1


@pytest.mark.parametrize(
    ("data", "expected"),
    [
        ("", []),
        ("# no documents\n", []),
        ("---\n", [None]),
        ("--- []\n", [[]]),
        ("--- {mode: on}\n---\n--- [1, true]\n", [{"mode": "on"}, None, [1, True]]),
        (b"--- first\n--- second\n", ["first", "second"]),
        (bytearray(b"--- 1\n--- 2\n"), [1, 2]),
    ],
)
def test_loads_all(data: str | bytes | bytearray, expected: list[object]) -> None:
    assert yaml.loads_all(data=data) == expected


def test_load_all_files() -> None:
    source = "--- café\n--- 2\n"
    assert yaml.load_all(fp=io.StringIO(source)) == ["café", 2]
    assert yaml.load_all(fp=io.BytesIO(source.encode("utf-16"))) == ["café", 2]


def test_load_all_short_reads() -> None:
    reader = Mock()
    reader.read.side_effect = ["--- fir", "st\n--", "- second\n", ""]
    assert yaml.load_all(reader) == ["first", "second"]

    reader.read.side_effect = ["--- first\n", OSError("read failed")]
    with pytest.raises(OSError, match="read failed"):
        yaml.load_all(reader)


def test_load_all_alias_identity() -> None:
    # https://yaml.org/spec/1.2.2/#3222-anchors-and-aliases
    source = "--- [&items [80], *items]\n"
    options = yaml.ParseOptions(max_nodes=8)
    with pytest.raises(yaml.YAMLError, match="syntax element limit exceeded"):
        yaml.loads_all(source * 2 + "--- 1\n", options=options)

    first, second = yaml.loads_all(source * 2, options=options)
    assert first[0] is first[1]
    assert second[0] is second[1]
    assert first[0] is not second[0]


def test_recursive_alias_at_node_limit() -> None:
    items = yaml.loads("&root [*root]", options=yaml.ParseOptions(max_nodes=2))
    assert items[0] is items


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


def _loads_all_error(data: str | bytes) -> str:
    with pytest.raises(yaml.YAMLError) as exc:
        yaml.loads_all(data)
    return str(exc.value)


def test_loads_all_reports_syntax_error_in_second_utf16_document() -> None:
    assert _loads_all_error("--- 0\r\n--- [🌍".encode("utf-16-le")) == snapshot(
        "expected ',' or ']' at bytes 28..28 (line 2, column 7)"
    )


def test_loads_all_rejects_alias_to_previous_document() -> None:
    assert _loads_all_error("--- &items []\n--- *items\n") == snapshot(
        "unknown alias at bytes 24..25 (line 2, column 11)"
    )


def test_loads_all_rejects_custom_tag_in_second_document() -> None:
    assert _loads_all_error("--- 0\n--- !custom text\n") == snapshot(
        "unsupported YAML tag !custom at bytes 10..22 (line 2, column 5)"
    )


def test_loads_all_reports_byte_offsets_in_second_utf16_document() -> None:
    assert _loads_all_error("--- 0\n--- !!bool x\n".encode("utf-16-le")) == snapshot(
        "scalar does not match its tag at bytes 34..36 (line 2, column 12)"
    )
