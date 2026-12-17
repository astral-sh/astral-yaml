from typing import Any, Literal, Protocol, TypeAlias

class _Reader(Protocol):
    def read(self, size: int, /) -> str | bytes | bytearray: ...

class _Writer(Protocol):
    def write(self, text: str, /) -> object: ...

class YAMLError(ValueError): ...

class ParseOptions:
    def __init__(
        self,
        *,
        max_depth: int = 64,
        max_nodes: int = 1_000_000,
        max_input_bytes: int = 67_108_864,
        allow_under_indented_flow_nodes: bool = False,
    ) -> None: ...
    @property
    def max_depth(self) -> int: ...
    @property
    def max_nodes(self) -> int: ...
    @property
    def max_input_bytes(self) -> int: ...
    @property
    def allow_under_indented_flow_nodes(self) -> bool: ...

# The document determines the types of the returned values, as in json.loads.
def loads(
    data: str | bytes | bytearray, *, options: ParseOptions | None = None
) -> Any: ...  # noqa: ANN401
def load(fp: _Reader, *, options: ParseOptions | None = None) -> Any: ...  # noqa: ANN401
def loads_all(
    data: str | bytes | bytearray, *, options: ParseOptions | None = None
) -> list[Any]: ...
def load_all(fp: _Reader, *, options: ParseOptions | None = None) -> list[Any]: ...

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
