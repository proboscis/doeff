"""``x.f(…)`` read as the call of the function the field ``f`` holds in its record's builder.

``field_call`` is what the reader (``_program_effects._Reader``) asks about a call whose target it
cannot resolve: the record's type is looked up in the table (``_port_builders``), the one construction
of it in the builder is read, and the field's value there gives the function the call runs and the
arguments the builder applied first.  Anything it cannot read gives None — the call stays a place the
reader cannot follow, never read as closed.

``field_value`` is the same question for a field that is not called (``x.f`` as a handler a list places or
spreads): the expression the one construction wrote for the field, with the builder's scope, or the
dataclass's static default when the construction leaves the field out (an empty tuple).
"""

import ast
import dataclasses
import functools
import importlib
import inspect
import itertools
import types
from dataclasses import dataclass

from doeff_effect_analyzer._port_builders import PortBuilder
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
    _module_source,
    _Reader,
    _Scope,
    _WrittenArgument,
)


class PortsReader(_Reader):
    """A reader that reads for an analysis with a port-builders table."""

    def __init__(self, table: tuple[PortBuilder, ...]) -> None:
        """A reader for an analysis whose port-builders table is ``table``."""
        super().__init__()
        self._table = table

    def port_table(self) -> tuple[PortBuilder, ...]:
        """The table the analysis was given."""
        return self._table

    def port_field(self, call: ast.Call, scope: _Scope) -> "FieldCall | None":
        """The call of the function the field ``call`` names holds, when the table says."""
        return field_call(call, scope, self._table)


def ports_reader(table: tuple[PortBuilder, ...]) -> _Reader:
    """The reader for an analysis with ``table``."""
    return PortsReader(table)


@dataclass(frozen=True)
class FieldCall:
    """``x.f(c…)`` read as the call of the function the field holds, written with the arguments the
    builder applied first (names bound in ``scope`` to what the builder's body gives them) followed
    by the caller's ``c…``, in the caller's scope extended with those names."""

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


@dataclass(frozen=True)
class FieldValue:
    """What a field holds where its builder constructs the record: the ``expr`` written there, read in
    the builder's ``scope`` (a static default is an expression with no names in it)."""

    expr: ast.expr
    scope: _Scope

    @property
    def filename(self) -> str:
        """The file the expression was written in."""
        return _module_source(self.scope.module).filename


def field_value(
    expr: ast.expr, scope: _Scope, table: tuple[PortBuilder, ...]
) -> FieldValue | None:
    """``x.f`` where ``x``'s declared type ``T`` has a builder in ``table``, as the expression the one
    construction of ``T`` in the builder fills the field ``f`` with — or the field's static default
    (an empty tuple) when the construction leaves it out.  None when it cannot be read that way (two
    constructions, none, a ``default_factory`` or any other default, a type with no row): the place stays
    one the reader cannot follow."""
    if not table or not isinstance(expr, ast.Attribute):
        return None
    hint = _declared_hint(expr.value, scope)
    if not isinstance(hint, type):
        return None
    return _field_expression(hint, expr.attr, table, frozenset())


def _field_expression(
    cls: type, attr: str, table: tuple[PortBuilder, ...], seen: frozenset[tuple[type, str]]
) -> FieldValue | None:
    """The field ``attr`` of ``cls`` where its builder constructs it: what the construction wrote
    (``y.g`` of a local ``y`` of a declared type is followed to that type's builder), else the default."""
    if (cls, attr) in seen:
        return None  # back to a field already followed: a chain that never ends
    construction = _construction_of(cls, table)
    if construction is None:
        return None
    scope = construction.scope
    written = _filled(cls, construction.call, attr)
    if written is None:
        return _static_default(cls, attr, scope)
    if isinstance(written, ast.Attribute):
        hint = _declared_hint(written.value, scope)
        if isinstance(hint, type):
            return _field_expression(hint, written.attr, table, seen | {(cls, attr)})
    return FieldValue(written, scope)


def _static_default(cls: type, attr: str, scope: _Scope) -> FieldValue | None:
    """The default a dataclass declares for ``attr`` when it is the empty tuple (written as ``()``);
    None for no default, a ``default_factory`` (a new value per construction) or any other default."""
    if not dataclasses.is_dataclass(cls):
        return None
    declared = {field.name: field.default for field in dataclasses.fields(cls)}
    if attr in declared and _is_empty_tuple(declared[attr]):
        return FieldValue(ast.Tuple(elts=[], ctx=ast.Load()), scope)
    return None


def _is_empty_tuple(value: object) -> bool:
    return isinstance(value, tuple) and len(value) == 0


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
    construction = _construction_of(cls, table)
    if construction is None:
        return None
    scope = construction.scope
    value = _filled(cls, construction.call, attr)
    if value is None:
        return None
    return _held(value, scope, table, seen | {(cls, attr)})


@dataclass(frozen=True)
class _Construction:
    """A construction of a record in its builder, with the builder's scope."""

    scope: _Scope
    call: ast.Call


def _construction_of(
    cls: type, table: tuple[PortBuilder, ...]
) -> "_Construction | None":
    """The one construction of ``cls`` in the function ``table`` names as its builder, with the
    builder's scope — None when the type has no row, the builder cannot be read, or it constructs
    ``cls`` no or more than one time."""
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
    return _Construction(scope, built[0]) if len(built) == 1 else None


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
    """Whether ``call`` is ``functools.partial(g, …)`` with a function first."""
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
    """What an argument the builder applied denotes, read in its body: the value when known, the
    expression written there when the body can read it (a call of a module-level function, a local
    it binds), else ``UNBOUND`` (the builder's own parameter)."""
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
