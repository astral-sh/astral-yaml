import io
from collections.abc import Callable
from typing import Any

import astral_yaml as yaml
import pytest


@pytest.mark.parametrize(
    "text", ["repeated-value", "café-value", "雪だるま☃", "x" * 1024]
)
@pytest.mark.parametrize(
    "load", [yaml.loads, lambda text: yaml.load(io.StringIO(text))]
)
def test_equal_strings_share_storage(text: str, load: Callable[[str], Any]) -> None:
    source = f"- {{{text}: '{text}'}}\n- {{'{text}': \"{text}\"}}\n"
    first, second = load(source)
    key = next(iter(first))
    assert first == second == {text: text}
    assert key is next(iter(second))
    assert first[key] is second[key] is key
    assert first is not second
    first[key] = "changed"
    assert second[key] == text


def test_sharing_uses_decoded_strings() -> None:
    values = yaml.loads('[plain-text, "plain\\u002dtext", !!str plain-text]')
    assert values == ["plain-text"] * 3
    assert values[0] is values[1] is values[2]


def test_sharing_is_document_local() -> None:
    source = "[repeated-value, repeated-value]"
    first, second = yaml.loads(source), yaml.loads(source)
    assert first == second
    assert first[0] is first[1]
    assert second[0] is second[1]
    assert first[0] is not second[0]

    first, second = yaml.loads_all(f"--- {source}\n--- {source}\n")
    assert first == second
    assert first[0] is first[1]
    assert second[0] is second[1]
    assert first[0] is not second[0]
