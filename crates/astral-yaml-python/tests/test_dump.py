import io
from typing import Literal

import astral_yaml as yaml
import pytest
from inline_snapshot import snapshot


def test_default_style() -> None:
    items = [{"name": "café", "flags": []}, [1, 2], {}]
    assert yaml.dumps({"items": items}) == snapshot("""\
items:
  - name: café
    flags: []
  - - 1
    - 2
  - {}
""")


@pytest.mark.parametrize(
    ("value", "expected"), [([], "[]\n"), ((), "[]\n"), ({}, "{}\n")]
)
def test_empty_collections(value: object, expected: str) -> None:
    assert yaml.dumps(value) == expected


@pytest.mark.parametrize(
    "field", ["collection_style", "quoting_style", "list_indentation"]
)
def test_invalid_option(field: str) -> None:
    with pytest.raises(ValueError, match=field):
        yaml.SerializationPolicy(**{field: "invalid"})  # ty: ignore[invalid-argument-type]


def test_option_requires_a_string() -> None:
    with pytest.raises(TypeError):
        yaml.SerializationPolicy(collection_style=None)  # ty: ignore[invalid-argument-type]


def test_invalid_policy_does_not_write() -> None:
    output = io.StringIO()
    with pytest.raises(TypeError):
        yaml.dump(None, output, policy="flow")  # ty: ignore[invalid-argument-type]
    with pytest.raises(TypeError):
        yaml.dump(None, output, style="flow")  # ty: ignore[unknown-argument]
    with pytest.raises(TypeError):
        yaml.dumps(None, style="block")  # ty: ignore[unknown-argument]
    assert not output.getvalue()


def test_policy_is_keyword_only() -> None:
    policy = yaml.SerializationPolicy()
    with pytest.raises(TypeError):
        yaml.SerializationPolicy("flow")  # ty: ignore[too-many-positional-arguments]
    with pytest.raises(TypeError):
        yaml.dumps(None, policy)  # ty: ignore[too-many-positional-arguments]
    with pytest.raises(TypeError):
        yaml.dump(None, io.StringIO(), policy)  # ty: ignore[too-many-positional-arguments]


# https://yaml.org/spec/1.2.2/#822-block-mappings
# The quotes count toward the 1024-character limit.
@pytest.mark.parametrize(
    ("style", "length", "template"),
    [
        ("block", 1024, "\ufeff%s:\n  - 1\n"),
        ("block", 1025, "? %s\n:\n  - 1\n"),
        ("flow", 1022, '{"%s": [1]}\n'),
        ("flow", 1023, '{? "%s": [1]}\n'),
    ],
)
def test_implicit_key_limit(
    style: Literal["block", "flow"], length: int, template: str
) -> None:
    key = "é" * length
    data = {key: [1]}
    document = yaml.dumps(
        data,
        policy=yaml.SerializationPolicy(
            collection_style=style,
            quoting_style="always" if style == "flow" else "default",
        ),
    )
    assert document == template % key
    assert yaml.loads(document.encode()) == data


def test_nested_mapping_order() -> None:
    # The child needs more storage while the parent's last entry is pending.
    child = {i: i + 1 for i in range(10)}
    policy = yaml.SerializationPolicy(collection_style="flow")
    assert yaml.dumps({"first": child, "last": child}, policy=policy) == snapshot("""\
{first: &id1 {0: 1, 1: 2, 2: 3, 3: 4, 4: 5, 5: 6, 6: 7, 7: 8, 8: 9, 9: 10}, last: *id1}
""")


def test_distinct_nan_keys() -> None:
    with pytest.raises(yaml.YAMLError, match="duplicate mapping key"):
        yaml.dumps({float("nan"): 1, float("nan"): 2})


@pytest.mark.parametrize("value", [-(2**127) - 1, 2**128])
def test_integer_out_of_range(value: int) -> None:
    with pytest.raises(yaml.YAMLError, match="integer out of range"):
        yaml.dumps({value: 0})
    with pytest.raises(yaml.YAMLError, match="integer out of range"):
        yaml.dumps({"n": value})


def test_collection_key() -> None:
    with pytest.raises(TypeError, match="mapping keys"):
        yaml.dumps({(): 1})


def test_unpaired_surrogate() -> None:
    with pytest.raises(yaml.YAMLError):
        yaml.dumps("\ud800")


def test_missing_writer() -> None:
    with pytest.raises(TypeError, match="write method"):
        yaml.dump(None, None)  # ty: ignore[invalid-argument-type]


def test_short_write() -> None:
    class ShortWriter:
        def write(self, text: str) -> int:
            return len(text) - 1

    with pytest.raises(OSError, match="short write"):
        yaml.dump("αβγ", ShortWriter())


def test_explicit_block_key_ending_in_a_colon() -> None:
    key = "a" * 1024 + ":"
    document = yaml.dumps({key: 1})
    assert document == f'? "{key}"\n: 1\n'
    assert yaml.loads(document) == {key: 1}


def test_shared_policy_fixtures(pytestconfig: pytest.Config) -> None:
    path = pytestconfig.rootpath / "crates/astral-yaml-serde/tests/support/policy.yaml"
    fixture = yaml.loads(path.read_bytes())
    data = fixture.pop("input")
    for style, cases in fixture.items():
        for quoting, layouts in cases.items():
            for indentation, expected in layouts.items():
                policy = yaml.SerializationPolicy(
                    collection_style=style,
                    quoting_style=quoting,
                    list_indentation=indentation,
                )
                assert (
                    policy.collection_style,
                    policy.quoting_style,
                    policy.list_indentation,
                ) == (style, quoting, indentation)
                assert yaml.dumps(data, policy=policy) == expected


def test_policy_is_immutable() -> None:
    policy = yaml.SerializationPolicy()
    with pytest.raises(AttributeError):
        policy.collection_style = "flow"  # ty: ignore[invalid-assignment]


def test_indentless_alias() -> None:
    items = ["west"]
    policy = yaml.SerializationPolicy(list_indentation="match_parent")
    output = io.StringIO()
    yaml.dump({"first": items, "second": items}, output, policy=policy)
    document = output.getvalue()
    assert document == "first: &id1\n- west\nsecond: *id1\n"
    data = yaml.loads(document)
    assert data["first"] is data["second"]
