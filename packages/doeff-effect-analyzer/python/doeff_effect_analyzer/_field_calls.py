"""A port record's field ``x.f`` read from the one construction of its type in the builder the table names.

This module resolves the port-builders table and nothing else.  ``field_value`` is the one reading: the
record's type is looked up in the table (``_port_builders``), the one construction of it in the builder is
read, and the expression it wrote for the field (with the builder's scope) is the answer — the dataclass's
static default when it leaves the field out (an empty tuple).  A field that is not called (``x.f`` as a
handler a list places or spreads) is that expression.  ``field_call`` is what the reader
(``_program_effects._Reader``) asks about a call ``x.f(…)`` whose target it cannot resolve: the same
expression, read as what it holds when called (``_program_effects._held``) applied to the call (``_Held.applied``,
which a caller's ``partial`` handed on shares).  Anything it cannot read gives None — the place stays one
the reader cannot follow, never read as closed.
"""

import ast
import dataclasses
import importlib
import types
from dataclasses import dataclass
from typing import Any

from doeff_effect_analyzer._port_builders import PortBuilder
from doeff_effect_analyzer._program_effects import (
    _NO_BINDINGS,
    Unresolved,
    _AppliedCall,
    _ConstructedInstance,
    _declared_hint,
    _evaluated_annotation,
    _filled,
    _function_of,
    _held,
    _locate,
    _mangle,
    _module_source,
    _ProgramArg,
    _Reader,
    _Scope,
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

    def port_field(self, call: ast.Call, scope: _Scope) -> _AppliedCall | None:
        """The call of the function the field ``call`` names holds, when the table says."""
        return field_call(call, scope, self._table)


def ports_reader(table: tuple[PortBuilder, ...]) -> _Reader:
    """The reader for an analysis with ``table``."""
    return PortsReader(table)


def field_call(
    call: ast.Call, scope: _Scope, table: tuple[PortBuilder, ...]
) -> _AppliedCall | None:
    """``x.f(c…)`` where ``x``'s declared type ``T`` has a builder in ``table``, as the call of the
    function the field ``f`` holds in the one construction of ``T`` in the builder — None when it
    cannot be read that way (the call stays a place the reader cannot follow).  The reader asks only
    about a call it could not resolve from the values, so what a value says is never replaced here."""
    if not table or not isinstance(call.func, ast.Attribute):
        return None
    hint = _called_holder_hint(call.func.value, scope)
    if not isinstance(hint, type):
        return None
    found = _field_expression(hint, call.func.attr, table, frozenset())
    if found is None:
        return None
    held = _held(found.expr, found.scope)
    if held is None:
        return None  # not a function (an empty-tuple default, a value the builder cannot name)
    return held.applied(call, scope)


def _called_holder_hint(holder: ast.expr, scope: _Scope) -> Any:
    """The type declared for ``x`` of a call ``x.f(…)`` the reader could not resolve (None when there
    is none to read): ``_declared_hint``, else — for a parameter whose value the caller wrote as a
    construction (``g(Running(hand=desk.hand))``) or as a Program (``g(running_of(r))``) that does not
    say what ``f`` holds — the parameter's own annotation."""
    hint = _declared_hint(holder, scope)
    if hint is not None or not isinstance(holder, ast.Name):
        return hint
    annotation = scope.local_declared.get(holder.id)
    if annotation is None or not isinstance(
        scope.resolve(holder), (_ConstructedInstance, _ProgramArg)
    ):
        return None
    return _evaluated_annotation(annotation, scope.module)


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
    """The empty-tuple default a dataclass declares for ``attr``, or None when it has any other default."""
    if not dataclasses.is_dataclass(cls):
        return None
    declared = {field.name: field.default for field in dataclasses.fields(cls)}
    if attr in declared and _is_empty_tuple(declared[attr]):
        return FieldValue(ast.Tuple(elts=[], ctx=ast.Load()), scope)
    return None


def _is_empty_tuple(value: object) -> bool:
    """Whether a dataclass default is the empty tuple."""
    return isinstance(value, tuple) and len(value) == 0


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
