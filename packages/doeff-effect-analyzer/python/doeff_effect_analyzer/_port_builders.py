"""The fields of a port record, read from the function a repo declares builds the record's type.

A composition root builds a record of ports (``HostPorts(turn_desk=partial(turn_desk, sink), …)``) and
the core calls a field of a record it was handed (``ports.turn_desk()`` / ``desk.hand(event)``).  The
record's type lives in the core and the function its field holds in the entry, so neither the type nor
the caller can name it.  The repo names it once, in its pyproject.toml::

    [tool.doeff-effect-analyzer.port-builders]
    "pkg.core.state:TurnDesk" = "pkg.entry.adopt:turn-desk"

— "this record type is built, in production, by this function".  The analysis takes the table as an
argument (``port_builders`` of ``AnalyzeProgram`` / ``CheckCoverage`` / ``analyze_program``); left out,
it is the table of the nearest pyproject.toml above the target's module that has one.  The reader
(``_program_effects._Reader``) asks ``field_call`` about a call ``x.f(…)`` whose target it cannot
resolve, and reads the call this module answers; anything this module cannot read stays a place the
reader cannot follow (never read as closed).

The handlers a body installs are read by readers ``_handler_effects`` makes; ``_read_install`` hands
them the table of the reader that reads the install for the time it reads them (``handlers_reading``)
— a value of the one analysis under way, as ``_handler_effects._READING`` is, not a setting of the
process.
"""

import ast
import contextlib
import contextvars
import dataclasses
import functools
import hashlib
import importlib
import inspect
import itertools
import types
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path

from doeff_effect_analyzer._program_effects import (
    _NO_BINDINGS,
    UNBOUND,
    Binding,
    Imported,
    Unresolved,
    _argument_value,
    _Bound,
    _declared_hint,
    _function_of,
    _is_control_class,
    _is_effect_class,
    _locate,
    _mangle,
    _Scope,
    _WrittenArgument,
)


@dataclass(frozen=True, order=True)
class PortBuilder:
    """One row of the table: the record type ``record`` (``"module:Name"``) is built by the function
    ``builder`` (``"module:name"``; a Hy name is mangled when it is looked up)."""

    record: str
    builder: str


#: The section of pyproject.toml that holds the table.
SECTION = ("tool", "doeff-effect-analyzer", "port-builders")


def port_builders(table: Mapping[str, str]) -> tuple[PortBuilder, ...]:
    """The table as the analysis takes it: one row per record type, in the order of the names (a
    hashable value — the key of both caches)."""
    rows = []
    for record, builder in table.items():
        if not isinstance(record, str) or not isinstance(builder, str):
            raise ValueError(f"port-builders: {record!r} = {builder!r} is not a pair of names")
        for name in (record, builder):
            if name.count(":") != 1 or not all(name.split(":")):
                raise ValueError(f"port-builders: {name!r} is not 'module:name'")
        rows = [*rows, PortBuilder(record, builder)]
    return tuple(sorted(rows))


def table_digest(table: tuple[PortBuilder, ...]) -> str:
    """The digest of a table (what the caches are keyed on)."""
    text = "\n".join(f"{row.record}={row.builder}" for row in table)
    return f"port-builders={hashlib.sha256(text.encode('utf-8')).hexdigest()[:32]}"


def table_for(function: types.FunctionType) -> tuple[PortBuilder, ...]:
    """The table of the nearest pyproject.toml above ``function``'s module that has one — a
    pyproject.toml without the section (a subpackage's) is passed over.  The walk stops at the
    repo's root (the directory holding ``.git``); no table up to there is the empty table."""
    module = importlib.import_module(function.__module__)
    filename = getattr(module, "__file__", None)
    if not filename:
        return ()
    return _table_above(Path(filename).resolve().parent)


def _table_above(directory: Path) -> tuple[PortBuilder, ...]:
    for place in (directory, *directory.parents):
        candidate = place / "pyproject.toml"
        if candidate.is_file():
            found = _section_of(candidate)
            if found is not None:
                return port_builders(found)
        if (place / ".git").exists():
            return ()
    return ()


def _section_of(pyproject: Path) -> Mapping[str, str] | None:
    """The port-builders section of one pyproject.toml (None when it has none)."""
    import tomllib

    held: object = tomllib.loads(pyproject.read_text(encoding="utf-8"))
    for key in SECTION:
        if not isinstance(held, dict) or key not in held:
            return None
        held = held[key]
    if not isinstance(held, dict):
        raise ValueError(f"{pyproject}: [{'.'.join(SECTION)}] is not a table")
    return held


# The table the readers ``_handler_effects`` makes take (``handlers_reading``).
_HANDLERS_TABLE: contextvars.ContextVar[tuple[PortBuilder, ...]] = contextvars.ContextVar(
    "doeff_effect_analyzer_port_builders", default=()
)


@contextlib.contextmanager
def handlers_reading(table: tuple[PortBuilder, ...]) -> Iterator[None]:
    """While the handlers an install puts around its body are read: the readers made for them take
    ``table`` (the table of the reader reading the install)."""
    token = _HANDLERS_TABLE.set(table)
    try:
        yield
    finally:
        _HANDLERS_TABLE.reset(token)


def for_handlers() -> tuple[PortBuilder, ...]:
    """The table a reader made for a handler takes (``handlers_reading``)."""
    return _HANDLERS_TABLE.get()


# --------------------------------------------------------------------------- the fields


@dataclass(frozen=True)
class FieldCall:
    """``x.f(c…)`` read as the call of the function the field holds: ``call`` is that call written
    with the arguments the builder applied first (names bound in ``scope`` to what the builder's
    body gives them) and then the caller's ``c…``; ``scope`` is the caller's with those names."""

    target: Imported
    function: types.FunctionType
    call: ast.Call
    scope: _Scope


@dataclass(frozen=True)
class _Held:
    """The function a field holds and the arguments its builder applied (``partial(g, a…, k=v)``),
    each read in the builder's body — ``UNBOUND`` where the body does not say what it is."""

    target: Imported
    function: types.FunctionType
    args: tuple[Imported, ...]
    keywords: tuple[tuple[str, Imported], ...]


def field_call(
    call: ast.Call, scope: _Scope, table: tuple[PortBuilder, ...]
) -> FieldCall | None:
    """``x.f(c…)`` where ``x``'s declared type ``T`` has a builder in ``table``, as the call of the
    function the field ``f`` holds in the one construction of ``T`` in the builder — None when it
    cannot be read that way (the call stays a place the reader cannot follow)."""
    if not table or not isinstance(call.func, ast.Attribute):
        return None
    hint = _declared_hint(call.func.value, scope)
    if not isinstance(hint, type):
        return None
    held = _field_value(hint, call.func.attr, table, frozenset())
    if held is None:
        return None
    return _applied(held, call, scope)


def _applied(held: _Held, call: ast.Call, scope: _Scope) -> FieldCall:
    """The call of ``held``'s function: the builder's arguments (read in its body, bound in the
    caller's scope under names no source writes) then the caller's own."""
    tag = f"<port {id(call)}"
    args = [ast.Name(id=f"{tag} {index}>", ctx=ast.Load()) for index in range(len(held.args))]
    replaced = {keyword.arg for keyword in call.keywords if keyword.arg is not None}
    kept = [(name, value) for name, value in held.keywords if name not in replaced]
    keywords = [
        ast.keyword(arg=name, value=ast.Name(id=f"{tag} {name}>", ctx=ast.Load()))
        for name, _ in kept
    ]
    bound = _Bound(
        tuple(
            Binding(name.id, value)
            for name, value in (
                *zip(args, held.args, strict=True),
                *((keyword.value, value) for keyword, (_, value) in zip(keywords, kept, strict=True)),
            )
            if value is not UNBOUND and isinstance(name, ast.Name)
        )
    )
    written = ast.copy_location(
        ast.Call(
            func=ast.Name(id=f"{tag} function>", ctx=ast.Load()),
            args=[*args, *call.args],
            keywords=[*keywords, *call.keywords],
        ),
        call,
    )
    ast.fix_missing_locations(written)
    function_bound = _Bound((Binding(f"{tag} function>", held.target),))
    merged = dataclasses.replace(scope, bound=scope.bound.plus(bound).plus(function_bound))
    return FieldCall(held.target, held.function, written, merged)


def _field_value(
    cls: type, attr: str, table: tuple[PortBuilder, ...], seen: frozenset[tuple[type, str]]
) -> _Held | None:
    """What the field ``attr`` of ``cls`` holds in the one construction of ``cls`` in its builder."""
    if (cls, attr) in seen:
        return None  # back to a field already followed: a chain that never ends
    builder = _builder_of(cls, table)
    if builder is None:
        return None
    located = _locate(builder, _NO_BINDINGS)
    if isinstance(located, Unresolved):
        return None
    scope = located.scope
    built = [
        node
        for node in ast.walk(located.node)
        if isinstance(node, ast.Call) and scope.resolve(node.func) is cls
    ]
    if len(built) != 1:
        return None
    value = _filled(cls, built[0], attr)
    if value is None:
        return None
    return _held(value, scope, table, seen | {(cls, attr)})


def _filled(cls: type, construction: ast.Call, attr: str) -> ast.expr | None:
    """The expression ``construction`` fills the field ``attr`` with (by keyword, or by its place
    among the constructor's parameters) — None when it leaves it to its default."""
    for keyword in construction.keywords:
        if keyword.arg is not None and _mangle(keyword.arg) == attr:
            return keyword.value
    try:
        params = list(inspect.signature(cls).parameters)
    except (TypeError, ValueError):
        return None
    leading = itertools.takewhile(lambda a: not isinstance(a, ast.Starred), construction.args)
    for name, argument in zip(params, leading, strict=False):
        if name == attr:
            return argument
    return None


def _held(
    value: ast.expr, scope: _Scope, table: tuple[PortBuilder, ...], seen: frozenset[tuple[type, str]]
) -> _Held | None:
    """What a field's value written in the builder holds: ``partial(g, a…)``, a function's name, or
    ``y.g`` of a local ``y`` of a declared type (that type's builder's field ``g``)."""
    if isinstance(value, ast.Name) and value.id in scope.local_calls and _is_partial(
        scope.local_calls[value.id], scope
    ):
        value = scope.local_calls[value.id]  # ``run = partial(…)`` … ``Desk(run=run)``
    if isinstance(value, ast.Call) and _is_partial(value, scope):
        if any(isinstance(a, ast.Starred) for a in value.args) or any(
            k.arg is None for k in value.keywords
        ):
            return None  # a spread: the places of the arguments are not known
        function = _called(value.args[0], scope)
        if function is None:
            return None
        return _Held(
            scope.resolve(value.args[0]),
            function,
            tuple(_applied_value(a, scope) for a in value.args[1:]),
            tuple((str(k.arg), _applied_value(k.value, scope)) for k in value.keywords),
        )
    function = _called(value, scope)
    if function is not None:
        return _Held(scope.resolve(value), function, (), ())
    if isinstance(value, ast.Attribute):
        hint = _declared_hint(value.value, scope)
        if isinstance(hint, type):
            return _field_value(hint, value.attr, table, seen)
    return None


def _is_partial(call: ast.Call, scope: _Scope) -> bool:
    return (
        bool(call.args)
        and not isinstance(call.args[0], ast.Starred)
        and scope.resolve(call.func) is functools.partial
    )


def _called(expr: ast.expr, scope: _Scope) -> types.FunctionType | None:
    """The function ``expr`` names in the builder, when it is one a call of runs (not a class)."""
    target = scope.resolve(expr)
    if target is UNBOUND or isinstance(target, type) or _is_effect_class(target):
        return None
    if _is_control_class(target):
        return None
    return _function_of(target)


def _applied_value(argument: ast.expr, scope: _Scope) -> Imported:
    """An argument the builder applied, read in its body: what it denotes when known; an expression
    the body can read (a call of a module-level function, a local the body binds) as the expression
    written there (read where it is placed — a handler where the function installs it); anything
    else (the builder's own parameter) ``UNBOUND`` — unknown, as before."""
    value = _argument_value(argument, scope)
    if value is not UNBOUND:
        return value
    match argument:
        case ast.Call(func=func) if scope.resolve(func) is not UNBOUND:
            return _WrittenArgument(argument, scope)
        case ast.Name(id=name) if name in scope.local_values:
            return _WrittenArgument(argument, scope)
        case _:
            return UNBOUND


def _builder_of(cls: type, table: tuple[PortBuilder, ...]) -> types.FunctionType | None:
    """The function ``table`` names as the builder of ``cls`` (None when it names none).  A name
    that does not import is refused — a misspelt row must not be passed over silently."""
    wanted = f"{cls.__module__}:{cls.__qualname__}"
    for row in table:
        module_name, _, name = row.record.partition(":")
        if f"{module_name}:{_mangle(name)}" != wanted:
            continue
        builder_module, _, builder_name = row.builder.partition(":")
        module = importlib.import_module(builder_module)
        found = getattr(module, _mangle(builder_name), None)
        function = None if found is None else _function_of(found)
        if function is None:
            raise ValueError(f"port-builders: {row.builder} is not a function")
        return function
    return None
