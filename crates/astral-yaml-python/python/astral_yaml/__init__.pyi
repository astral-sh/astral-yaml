from typing import Any, Literal, Protocol, TypeAlias

class _Reader(Protocol):
    def read(self, size: int, /) -> str | bytes | bytearray: ...

class _Writer(Protocol):
    def write(self, text: str, /) -> object: ...

class YAMLError(ValueError): ...

# The document determines the types of the returned values, as in json.loads.
def loads(data: str | bytes | bytearray) -> Any: ...  # noqa: ANN401
def load(fp: _Reader) -> Any: ...  # noqa: ANN401
def loads_all(data: str | bytes | bytearray) -> list[Any]: ...
def load_all(fp: _Reader) -> list[Any]: ...

_CollectionStyle: TypeAlias = Literal["block", "flow"]
_QuotingStyle: TypeAlias = Literal["default", "always"]
_ListIndentation: TypeAlias = Literal["default", "match_parent"]

class SerializationPolicy:
    def __init__(
        self,
        *,
        collection_style: _CollectionStyle = "block",
        quoting_style: _QuotingStyle = "default",
        list_indentation: _ListIndentation = "default",
    ) -> None: ...
    @property
    def collection_style(self) -> _CollectionStyle: ...
    @property
    def quoting_style(self) -> _QuotingStyle: ...
    @property
    def list_indentation(self) -> _ListIndentation: ...

def dumps(obj: object, *, policy: SerializationPolicy | None = None) -> str: ...
def dump(
    obj: object, fp: _Writer, *, policy: SerializationPolicy | None = None
) -> None: ...
