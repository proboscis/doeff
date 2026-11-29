"""MCP tool definition types for doeff.

Provides dataclasses for defining MCP (Model Context Protocol) tools
backed by doeff programs (defk). These are the core data structures
that defmcp-tool Hy macro expands into.

Usage from Hy:

    (defmcp-tool submit-order-tool
      "Submit a trading order"
      [{:name "symbol" :type "string" :description "Stock symbol code"}
       {:name "side" :type "string" :enum ["buy" "sell"] :description "Order side"}
       {:name "qty" :type "integer" :description "Quantity to trade"}]
      (<- result (submit-order symbol side qty))
      result)

The tool's name (submit-order-tool) differs from the defk its body calls (submit-order):
the macro binds the name to the McpToolDef, so a body calling the tool's own name would
call the tool, and the macro refuses that body when it expands.

Usage from Python:

    from doeff.mcp import McpToolDef, McpParamSchema

    tool = McpToolDef(
        name="submit-order-tool",
        description="Submit a trading order",
        params=(
            McpParamSchema(name="symbol", type="string", description="Stock symbol code"),
            McpParamSchema(name="side", type="string", description="Order side", enum=("buy", "sell")),
            McpParamSchema(name="qty", type="integer", description="Quantity to trade"),
        ),
        handler=my_do_function,
    )
"""

from collections.abc import Callable, Mapping
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from doeff.program import Expand

# Sentinel for "no default provided"
_MISSING = object()


@dataclass(frozen=True)
class McpJsonType:
    """What one JSON Schema type means on the Python side (one row of the table ``MCP_JSON_TYPES``).

    Both the type annotation of a handler parameter (the text the defmcp-tool expansion writes) and the check of
    the values the tool server receives (``McpParamSchema.decode``) read this row. With two copies, the server's
    check and the annotation came to different judgements — for example, checking number with an ``isinstance``
    of ``float`` refuses the valid JSON integer ``2``, and checking integer with an ``isinstance`` of ``int`` lets
    ``true`` through (blind case B of the design validation).
    """

    name: str
    #: the annotation of the handler parameter (a string annotation — not evaluated at run time)
    annotation: str
    #: the Python types accepted among the decoded JSON values (bool is accepted only by a type that lists bool here)
    accepts: tuple[type, ...]
    #: whether a received integer is passed on as a float (number — so that the float annotation and the
    #: contract's isinstance also hold at run time)
    as_float: bool = False

    def admits(self, value: object) -> bool:
        """Whether the decoded JSON value ``value`` is a value of this type (bool does not count as an int)."""
        if isinstance(value, bool) and bool not in self.accepts:
            return False
        return isinstance(value, self.accepts)

    def to_python(self, value: object) -> object:
        """Turn a received value into the value passed to the handler (only an integer for number becomes a float)."""
        if self.as_float and isinstance(value, int):
            return float(value)
        return value


#: The table from a JSON Schema type to its meaning on the Python side (the single source). The defmcp-tool
#: annotations, the server's check and the type-name check of ``McpParamSchema`` read it.
MCP_JSON_TYPES: tuple[McpJsonType, ...] = (
    McpJsonType("string", "str", (str,)),
    McpJsonType("integer", "int", (int,)),
    McpJsonType("number", "float", (int, float), as_float=True),
    McpJsonType("boolean", "bool", (bool,)),
    McpJsonType("array", "list[object]", (list,)),
    McpJsonType("object", "dict[str, object]", (dict,)),
)


def mcp_json_type(name: str) -> McpJsonType | None:
    """The row of the table ``MCP_JSON_TYPES`` named ``name`` (None for an unknown name)."""
    return next((json_type for json_type in MCP_JSON_TYPES if json_type.name == name), None)


def mcp_json_type_names() -> tuple[str, ...]:
    """The type names of the table ``MCP_JSON_TYPES`` (shown in error messages — the table is read on each call)."""
    return tuple(json_type.name for json_type in MCP_JSON_TYPES)


def mcp_param_annotation(type_name: str, required: bool) -> str | None:
    """The type annotation (a string) of a handler parameter — None for an unknown type name.

    A parameter that is not required gets ``| None``: the server passes None for an argument that was not sent
    and has no default (``McpParamSchema.decode``).
    """
    json_type = mcp_json_type(type_name)
    if json_type is None:
        return None
    return json_type.annotation if required else f"{json_type.annotation} | None"


@dataclass(frozen=True)
class McpDecodedArgument:
    """The result of checking one argument — the value to pass to the handler, or the reason to refuse it
    (refused when problem is not None)."""

    value: object
    problem: str | None


@dataclass(frozen=True)
class McpArguments:
    """The result of checking the arguments of one tool call — the values in schema order and the reasons to
    refuse (when empty, the handler can be called)."""

    values: tuple[object, ...]
    problems: tuple[str, ...]


@dataclass(frozen=True)
class McpParamSchema:
    """JSON Schema for a single MCP tool parameter.

    Maps directly to the ``inputSchema.properties[name]`` object
    in the MCP ``tools/list`` response. ``type`` must name a row of
    ``MCP_JSON_TYPES``.
    """

    name: str
    type: str  # "string" | "integer" | "number" | "boolean" | "array" | "object"
    description: str
    required: bool = True
    enum: tuple[str, ...] | None = None
    default: Any = _MISSING

    def __post_init__(self) -> None:
        if mcp_json_type(self.type) is None:
            names = ", ".join(mcp_json_type_names())
            raise ValueError(
                f"McpParamSchema {self.name}: type {self.type!r} is not one of {names}"
            )

    def decode(self, arguments: Mapping[str, object]) -> McpDecodedArgument:
        """Take this parameter's value from the arguments of a tool call (the decoded JSON object) and check it.

        An argument that was not sent: its default if there is one, refused if it is required, otherwise None. A
        value that was sent is checked against the table's type and the enum, and an integer for number becomes a
        float.
        """
        if self.name not in arguments or arguments[self.name] is None:
            if self.default is not _MISSING:
                return McpDecodedArgument(self.default, None)
            if self.required:
                return McpDecodedArgument(None, f"missing required argument: {self.name}")
            return McpDecodedArgument(None, None)
        value = arguments[self.name]
        json_type = mcp_json_type(self.type)
        if json_type is None or not json_type.admits(value):
            return McpDecodedArgument(
                None, f"argument {self.name}: expected {self.type}, got {type(value).__name__}"
            )
        if self.enum is not None and value not in self.enum:
            return McpDecodedArgument(
                None, f"argument {self.name}: expected one of {list(self.enum)}"
            )
        return McpDecodedArgument(json_type.to_python(value), None)

    def to_json_schema(self) -> dict[str, Any]:
        """Produce the JSON Schema property object for this parameter."""
        schema: dict[str, Any] = {
            "type": self.type,
            "description": self.description,
        }
        if self.enum is not None:
            schema["enum"] = list(self.enum)
        if self.default is not _MISSING:
            schema["default"] = self.default
        return schema


@dataclass(frozen=True)
class McpToolDef:
    """Complete MCP tool definition: metadata + doeff handler.

    ``handler`` is a ``@do``-decorated function (like defk). When called
    with the tool's parameters it returns an ``Expand[T]`` program node
    that is executed within the current handler stack.
    """

    name: str
    description: str
    params: tuple[McpParamSchema, ...]
    handler: Callable[..., "Expand[Any]"]

    def input_schema(self) -> dict[str, Any]:
        """Generate the ``inputSchema`` object for the MCP ``tools/list`` response."""
        properties: dict[str, Any] = {}
        required: list[str] = []
        for p in self.params:
            properties[p.name] = p.to_json_schema()
            if p.required:
                required.append(p.name)
        schema: dict[str, Any] = {
            "type": "object",
            "properties": properties,
        }
        if required:
            schema["required"] = required
        return schema

    def param_names(self) -> tuple[str, ...]:
        """Return ordered parameter names (matches handler signature)."""
        return tuple(p.name for p in self.params)

    def decode_arguments(self, arguments: Mapping[str, object]) -> McpArguments:
        """Check the arguments of a tool call in schema order — if there is any reason to refuse, the handler is
        not called (the server refuses the call).

        This is where the types promised by the handler's parameter annotations (the defmcp-tool expansion) are
        made true on the server side as well. When arguments were passed on unchecked, ``"100"`` reached a
        parameter annotated ``int`` and ``(* qty 2)`` returned ``'100100'`` as a success, and None reached an
        omitted required parameter (blind case A of the design validation).
        """
        decoded = tuple(p.decode(arguments) for p in self.params)
        return McpArguments(
            values=tuple(d.value for d in decoded),
            problems=tuple(d.problem for d in decoded if d.problem is not None),
        )
