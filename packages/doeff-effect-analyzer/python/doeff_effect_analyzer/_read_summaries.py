"""What the reader read, kept per read across processes: one change reads again only the reads it touches.

The result cache (``_result_cache``) keeps the answer of a whole coverage check, keyed on every module
file the analysis depends on; one changed byte in any of them made the next check read every function
again (a closure test of a downstream job: 39-53 s against 11-20 s when its answer was kept). Almost
all of that is reading function bodies (``_Reader.facts``, 3,527 reads), in proportion to their
number. This module keeps each read — one function read with one set of bindings, the unit the
reader memoizes — as a *read summary*, so a later analysis restores the reads whose inputs are
unchanged and reads only the others.

A read summary names everything by what finds it again in another process:

- the read itself by the function's module and qualified name and the bindings' names
  (``_portable_read``): a module-level object by ``module:qualname``; a value written in a body (a
  Program argument, a local function) by its place — module, top-level definition (chunk) and its
  index in that chunk's walk (``_program_effects._Place``) — with the bindings of the scope it was
  written in; an instance by its class; candidates by their values;
- its facts the same way: effect classes and carriers by name, places by module and line, the calls
  by the function and the bindings, handlers by what they were read as (their clauses with what they
  emit when that was read, in the same form);
- what it depends on: the modules whose source the read read (its own and every read it took facts
  from), closed over the module graph of the answer (``_result_cache.Dependencies``) — kept as bits
  over the answer's table of module files, so a table is checked once per process.

A restored read binds a value written in a body as a pending value (``_program_effects._Pending``):
its identity is the real value's, so the reader names the callee's read as it would, and only a
callee that has to be read itself makes the store read the body the value was written in again
(``Session.materialize``) — the same for a clause whose emits were not read when the summary was kept.

Not kept (read every time; each counted in ``Tally``): a read whose bindings or facts hold a value
no name finds again (``unnamed`` / ``unencodable``), and a read whose facts depend on the order the
reader went (``order``: a read reached again while it is read, a local function calling itself, a
handler installed inside its own clause). A summary is used only where the handlers being read
(``handler_effects._READING``) include none it looked up (``context``). A summary file that does not
read is a ``corrupt`` module (its reads are read), a directory that cannot be written is
``unwritable`` (the answer is the same), a name that no longer resolves is ``unresolvable`` (that read
is read). ``DOEFF_EFFECT_ANALYZER_READ_SUMMARIES=off`` turns the summaries off;
``DOEFF_EFFECT_ANALYZER_READ_SUMMARY_REPORT`` names a file each session appends its tally to.
The store is asked only by the result cache's miss (``_effects._coverage`` passes ``open_session``).
"""

import ast
import contextlib
import dataclasses
import datetime
import enum
import functools
import hashlib
import importlib
import importlib.metadata
import json
import logging
import os
import pickle
import sys
import tempfile
import types
import typing
from collections.abc import Callable, Iterable, Iterator, Mapping
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, NamedTuple

from doeff_effect_analyzer import _derived_cache as derived_cache
from doeff_effect_analyzer import _env_places as env_places
from doeff_effect_analyzer import _handler_effects as handler_effects
from doeff_effect_analyzer import _program_effects as pe
from doeff_effect_analyzer import _result_cache as rc

_LOG = logging.getLogger(__name__)

# The shape of a summary; another shape is another directory (nothing reads the old one).
_FORMAT = "v1"
# The summaries one read keeps (other contents of its modules — checkouts at other commits).
_KEPT_PER_READ = 4
# The tables of module files kept (one per answer stored with summaries); the oldest go first.
_KEPT_TABLES = 64


class Stale(Exception):
    """A kept read no longer fits what this process reads (a path in it leads nowhere): a fault of
    the store. The result cache reads the analysis again without it (``_result_cache._computed_with``)."""


class _Unnamed(Exception):
    """A value no name finds again in another process: the read holding it is not kept."""


class _Unresolvable(Exception):
    """A name kept in a summary does not find a value here: the read is read."""


# --------------------------------------------------------------------------- names


@dataclass(frozen=True)
class _ByName:
    """A module-level object by its module and qualified name; ``unwrap`` = the function a
    published wrapper (``@do`` / ``defk``) holds (``_program_effects._function_of``)."""

    module: str
    qualname: str
    unwrap: bool = False


@dataclass(frozen=True)
class _At:
    """A ``Location``: the file by the module loaded from it when there is one (another checkout
    names its own file), else as written."""

    module: str | None
    file: str
    line: int


@dataclass(frozen=True)
class _InstanceOf:
    cls: _ByName


@dataclass(frozen=True)
class _FieldOf:
    """A ``ReceivedField`` (``received``) or a ``BuiltField`` (not ``received``)."""

    received: bool
    cls: _ByName
    attr: str


@dataclass(frozen=True)
class _OneOf:
    """``_Candidates``: each value by its portable name (a constant by value, None = None)."""

    values: tuple["_Portable", ...]
    sequence: bool


@dataclass(frozen=True)
class _WrittenId:
    """The identity of a value written in a body: its kind, its place and the bindings of the scope
    it was written in (each parameter by name with its value's identity)."""

    kind: str
    place: pe._Place
    bindings: tuple[tuple[str, "_Portable"], ...]


@dataclass(frozen=True)
class _Received:
    """A clause's received effect (``ReceivedEffect``) in a read's name: a read is the same for every
    effect of the class (its facts are), though each clause read binds an object of its own."""

    cls: _ByName


@dataclass(frozen=True)
class _Struct:
    """A frozen record by its class and the portable names of its fields (``pe._Valued``)."""

    cls: _ByName
    fields: tuple[tuple[str, "_Portable"], ...]


@dataclass(frozen=True)
class _Seq:
    """A tuple by the portable names of its items (``pe._Valued``)."""

    items: tuple["_Portable", ...]


@dataclass(frozen=True)
class _SetOf:
    """A frozenset by the portable names of its items, in the order of their ``repr`` (a set's
    own order differs between processes)."""

    items: tuple["_Portable", ...]


@dataclass(frozen=True)
class _SlotOf:
    """A class's slot descriptor (``Cls.attr`` of a class with ``__slots__``)."""

    cls: _ByName
    attr: str


@dataclass(frozen=True)
class _MapOf:
    """A dict (``cls`` None) or a frozen mapping of class ``cls`` by the portable names of its keys
    and values, in the order of the keys' ``repr`` (rebuilt as ``cls(dict)``)."""

    cls: _ByName | None
    items: tuple[tuple["_Portable", "_Portable"], ...]


@dataclass(frozen=True)
class _MethodOf:
    """A bound method by the portable name of the object it is bound to and the method's name."""

    owner: "_Portable"
    name: str


@dataclass(frozen=True)
class _Reduced:
    """An immutable value of the standard library (a date, a time ...) by its class and the
    arguments it reduces to (rebuilt as ``cls(*args)``)."""

    cls: _ByName
    args: tuple["_Portable", ...]


@dataclass(frozen=True)
class _AliasOf:
    """A type alias by its parts: ``origin[args]`` (a ``types.GenericAlias``), or the union of
    ``args`` (``origin`` None)."""

    origin: "_Portable"
    args: tuple["_Portable", ...]


# The portable identity of a bound value (what names a read across processes).
_Portable = (
    _ByName
    | None
    | _InstanceOf
    | _FieldOf
    | _OneOf
    | _WrittenId
    | _Received
    | pe._Literal
    | _Struct
    | _Seq
    | _SetOf
    | _SlotOf
    | _MapOf
    | _MethodOf
    | _AliasOf
    | _Reduced
)


@dataclass(frozen=True)
class _Step:
    """One step from a read's facts to a value in them (``Session.materialize`` follows a path of
    them in the facts read again): ``kind`` names the field, ``first`` / ``second`` the indices,
    ``name`` the parameter."""

    kind: str
    first: int = 0
    second: int = 0
    name: str = ""


_Path = tuple[_Step, ...]


@dataclass(frozen=True)
class _Pending:
    """A written value in a summary: its identity and where it is in the read's facts."""

    identity: _WrittenId
    path: _Path


@dataclass(frozen=True)
class _Param:
    """A value the read was itself bound to (its parameter ``name``): restored as the restored read's
    own value, the same object, so the reads it is handed on to are named as before."""

    name: str


_Value = _Portable | _Pending | _Param


def _name(obj: object) -> _ByName | None:
    """The name that finds ``obj`` again (None for None); ``_Unnamed`` when there is none."""
    if obj is None:
        return None
    found = rc.importable_name(obj)
    if found is not None:
        module, _, qualname = found.partition(":")
        return _ByName(module, qualname)
    if isinstance(obj, types.FunctionType) and "<" not in obj.__qualname__:
        published: object = sys.modules.get(obj.__module__)
        for part in obj.__qualname__.split("."):
            published = getattr(published, part, None)
        if published is not None and pe._function_of(published) is obj:
            return _ByName(obj.__module__, obj.__qualname__, unwrap=True)
    held = _HELD.name_of(obj)
    if held is not None:
        return held
    raise _Unnamed(f"{type(obj).__module__}.{type(obj).__qualname__}")


@dataclass(frozen=True)
class _HeldAt:
    """An object a module holds and the name that finds it there (one entry of ``_Held``'s cache)."""

    value: object
    name: _ByName


@dataclass(frozen=True)
class _Scanned:
    """A module ``_Held`` has indexed, with the size of its namespace then (a namespace that grew or
    shrank is indexed again)."""

    owner: object
    size: int


@dataclass(frozen=True)
class _Generation:
    """What ``sys.modules`` was at a refresh, read in constant time: its size and its last module (an
    import adds a module at the end; a module imported again is put back at the end)."""

    size: int
    last: str | None


def _generation() -> _Generation:
    """The generation of ``sys.modules`` now."""
    return _Generation(len(sys.modules), next(reversed(sys.modules), None))


class _Held:
    """Where a loaded module holds an object: a module's global (``module:name``) or an attribute of
    a class the module defines (``module:Cls.attr``) -- the name ``_named`` finds it by again. It is
    looked up by the object itself (``is``): first among the names kept by an earlier process
    (``seed``), then in the module that defined it, then by looking for that one object in every
    loaded module (``_search`` — again for the same object only after an import)."""

    def __init__(self) -> None:
        self._mut_index: dict[int, _HeldAt] = {}  # a cache keyed by the object's id, checked with ``is``
        self._mut_modules: dict[str, _Scanned] = {}
        self._mut_absent: dict[int, _Absent] = {}  # keyed by the object's id, checked with ``is``
        self._mut_places: dict[int, _Place] = {}  # every module's places, keyed by the value's id
        self._mut_places_generation: _Generation | None = None
        # The names ``name_of`` has given in this process (``Session.save`` keeps them, so the next
        # process finds them by ``seed`` before it looks in every module).
        self._mut_given: frozenset[_ByName] = frozenset()
        # The seeded names whose module was not loaded yet (``seed`` tries them again on a miss,
        # before ``name_of`` looks in every module).
        self._mut_pending: frozenset[_ByName] = frozenset()

    def name_of(self, obj: object) -> _ByName | None:
        """To name a value that has no name of its own (a closure, a resource handler, a codec) by
        the place a module holds it, so its read is kept; None when no module holds it."""
        found = self._found(obj)
        if found is None and self._mut_pending:
            self.seed(self._mut_pending)
            found = self._found(obj)
        if found is None:
            home = _defining_module(obj)
            if home is not None:
                self._index(home, sys.modules.get(home))
                found = self._found(obj)
        if found is None:
            now = _generation()
            absent = self._mut_absent.get(id(obj))
            if absent is not None and absent.value is obj and absent.generation == now:
                return None
            found = self._search(obj)
            if found is None:
                self._mut_absent[id(obj)] = _Absent(obj, now)
        if found is not None and found not in self._mut_given:
            self._mut_given = self._mut_given | {found}
        return found

    def given(self) -> frozenset[_ByName]:
        """The names ``name_of`` has given in this process."""
        return self._mut_given

    def seed(self, names: Iterable[_ByName]) -> None:
        """To index the objects ``names`` (given in an earlier process) find among the modules loaded
        now, so ``name_of`` finds them without looking in every module. A name whose module is not
        loaded is not imported: it is kept pending and tried again on a miss of ``name_of`` (the
        module may be imported by then). One that finds nothing is passed over: ``name_of`` indexes
        the modules for what it does not find (``_found`` checks each entry with ``is``)."""
        pending: set[_ByName] = set()
        for name in names:
            if name.unwrap:
                continue
            if name.module not in sys.modules:
                pending.add(name)
                continue
            try:
                value = _named(name)
            except _Unresolvable:
                continue
            self._mut_index.setdefault(id(value), _HeldAt(value, name))
        self._mut_pending = frozenset(pending)

    def _found(self, obj: object) -> _ByName | None:
        """To answer from the cache only a name that still finds the object."""
        entry = self._mut_index.get(id(obj))
        if entry is None or entry.value is not obj:
            return None
        return self._found_entry(entry)

    def _search(self, obj: object) -> _ByName | None:
        """To look for ``obj`` itself (``is``) among every loaded module's globals and the attributes
        of the classes it defines -- the first place in the order ``sys.modules`` has them -- and keep
        the name found. The places are listed once for each generation of ``sys.modules`` as plain
        ``_Place`` tuples keyed by id: building ``_HeldAt`` records for every module (hundreds of
        thousands) cost seconds, and so did walking every module once for each value."""
        now = _generation()
        if self._mut_places_generation != now:
            self._mut_places = _places_now()
            self._mut_places_generation = now
        place = self._mut_places.get(id(obj))
        if place is None or place.value is not obj:
            return None
        qualname = place.attr if place.owner is None else f"{place.owner.__qualname__}.{place.attr}"
        entry = _HeldAt(obj, _ByName(place.module, qualname))
        if self._found_entry(entry) is None:
            return None
        self._mut_index[id(obj)] = entry
        return entry.name

    def _found_entry(self, entry: _HeldAt) -> _ByName | None:
        """The entry's name when it finds its value again (``_named``)."""
        try:
            return entry.name if _named(entry.name) is entry.value else None
        except _Unresolvable:
            return None

    def _index(self, module_name: str, module: object) -> None:
        """To index one module's namespace (and the classes it defines) when it is new or changed
        since it was last indexed."""
        held = getattr(module, "__dict__", None) if isinstance(module, types.ModuleType) else None
        if not isinstance(held, dict):
            return
        known = self._mut_modules.get(module_name)
        if known is not None and known.owner is module and known.size == len(held):
            return
        index = self._mut_index
        for entry in _module_entries(module_name, held):
            index.setdefault(id(entry.value), entry)
        for cls in _classes_defined(module_name, held):
            for entry in _class_entries(module_name, cls):
                index.setdefault(id(entry.value), entry)
        self._mut_modules[module_name] = _Scanned(module, len(held))


@dataclass(frozen=True)
class _Absent:
    """A value ``_Held._search`` found in no module, and the generation of ``sys.modules`` then
    (it is looked for again only after an import)."""

    value: object
    generation: _Generation


class _Place(NamedTuple):
    """Where a module holds a value: its global ``attr`` (``owner`` None), or the attribute ``attr``
    of the class ``owner`` it defines. A tuple, not a dataclass: ``_places_now`` makes one for every
    global of every loaded module."""

    value: object
    module: str
    owner: type | None
    attr: str


def _places_now() -> dict[int, _Place]:
    """Every loaded module's globals and the attributes of the classes it defines, keyed by the
    value's id, the first place of each value kept (``_Held._search`` checks it with ``is`` and
    ``_named``)."""
    places: dict[int, _Place] = {}
    for module_name, module in list(sys.modules.items()):
        held = getattr(module, "__dict__", None) if isinstance(module, types.ModuleType) else None
        if not isinstance(held, dict):
            continue
        for name, value in list(held.items()):
            if isinstance(name, str) and not name.startswith("__"):
                places.setdefault(id(value), _Place(value, module_name, None, name))
        for cls in _classes_defined(module_name, held):
            for attr, each in list(vars(cls).items()):
                if isinstance(attr, str) and not attr.startswith("__"):
                    places.setdefault(id(each), _Place(each, module_name, cls, attr))
    return places


def _defining_module(obj: object) -> str | None:
    """The module a function or class was defined in (read from its own ``__dict__``-backed
    attributes, not through a proxy's ``__getattr__``) — the first place ``name_of`` looks for it
    before looking in every module; None for any other value."""
    kind = type(obj)
    if issubclass(kind, types.FunctionType):
        # A plain function (its type checked above, so no proxy runs code here).
        defined: object = getattr(obj, "__module__", None)
    elif issubclass(kind, type):
        defined = vars(obj).get("__module__")
    else:
        return None
    return defined if isinstance(defined, str) else None


def _module_entries(module_name: str, held: dict[str, object]) -> Iterator[_HeldAt]:
    """To list what a module holds under its own globals (``_Held``)."""
    for name, value in list(held.items()):
        if isinstance(name, str) and not name.startswith("__"):
            yield _HeldAt(value, _ByName(module_name, name))


def _classes_defined(module_name: str, held: dict[str, object]) -> Iterator[type]:
    """To list the classes a module defines under their own name (whose attributes ``_Held`` indexes)."""
    for name, value in list(held.items()):
        if isinstance(value, type) and value.__module__ == module_name and value.__qualname__ == name:
            yield value


def _class_entries(module_name: str, cls: type) -> Iterator[_HeldAt]:
    """To list a class's own attributes that getattr finds as they are (not a descriptor's product)."""
    for attr, each in list(vars(cls).items()):
        if isinstance(attr, str) and not attr.startswith("__") and getattr(cls, attr, _MISSING) is each:
            yield _HeldAt(each, _ByName(module_name, f"{cls.__qualname__}.{attr}"))


_HELD = _Held()


def _named(name: _ByName | None) -> object:
    """The object a name finds here; ``_Unresolvable`` when it finds none."""
    if name is None:
        return None
    module = sys.modules.get(name.module)
    if module is None:
        try:
            module = importlib.import_module(name.module)
        except Exception as error:  # noqa: BLE001 — any import failure: the name does not resolve here
            raise _Unresolvable(name.module) from error
    found: object = module
    for part in name.qualname.split("."):
        found = getattr(found, part, _MISSING)
        if found is _MISSING:
            raise _Unresolvable(f"{name.module}:{name.qualname}")
    if name.unwrap:
        found = pe._function_of(found)
        if found is None:
            raise _Unresolvable(f"{name.module}:{name.qualname}")
    return found


_MISSING = object()

_WRITTEN_KINDS = {
    pe._ProgramArg: pe._IdentityKind.PROGRAM,
    pe._ProgramSeq: pe._IdentityKind.PROGRAM_SEQUENCE,
    pe._LocalFunction: pe._IdentityKind.LOCAL_FUNCTION,
    pe._WrittenArgument: pe._IdentityKind.WRITTEN_ARGUMENT,
    # Named by where it was constructed (``_program_effects._written_identity``).
    pe._ConstructedInstance: pe._IdentityKind.CONSTRUCTED_INSTANCE,
}


@dataclass(frozen=True)
class _WrittenAt:
    """A written value's kind, node and scope (as ``_program_effects._identity`` names it)."""

    kind: pe._IdentityKind
    node: ast.AST
    scope: pe._Scope


def _written_place(value: object) -> _WrittenAt | None:
    """Where a value written in a body was written (None for any other value)."""
    match value:
        case pe._ProgramAnyOf(sequence=sequence):
            return _WrittenAt(pe._IdentityKind.PROGRAM_ELEMENT, sequence.expr, sequence.scope)
        case (
            pe._ProgramArg(expr=node, scope=scope)
            | pe._ProgramSeq(expr=node, scope=scope)
            | pe._LocalFunction(node=node, scope=scope)
            | pe._WrittenArgument(expr=node, scope=scope)
            | pe._ConstructedInstance(construction=node, scope=scope)
        ):
            return _WrittenAt(_WRITTEN_KINDS[type(value)], node, scope)
        case _:
            return None


def _portable(value: object) -> _Portable:
    """The identity of a bound value as another process names it; ``_Unnamed`` when it has none."""
    if isinstance(value, pe._Pending):
        return value.portable  # type: ignore[return-value]  # the store put a _Portable there
    written = _written_place(value)
    if written is not None:
        place = pe._place_of(written.node, written.scope.module)
        if place is None:
            raise _Unnamed(f"a value written at a node without a place ({written.kind.value})")
        return _WrittenId(written.kind.value, place, _portable_bindings(written.scope.bound))
    match value:
        case pe._Instance(cls=cls):
            return _InstanceOf(_required(_name(cls)))
        case pe.ReceivedField(cls=cls, attr=attr):
            return _FieldOf(True, _required(_name(cls)), attr)
        case pe.BuiltField(cls=cls, attr=attr):
            return _FieldOf(False, _required(_name(cls)), attr)
        case pe._Candidates(values=values, sequence=sequence):
            return _OneOf(tuple(_portable(each) for each in values), sequence)
        case pe.ReceivedEffect(cls=cls):
            return _Received(_required(_name(cls)))
        case _:
            return _by_value(value)


def _by_value(value: object) -> _Portable:
    """A value that is not one the reader made: a constant by value, a frozen record or a tuple by
    its parts, a slot descriptor by its class, else by the name that finds it."""
    literal = pe._literal_of(value)
    if literal is not None:
        return literal
    part: _Unnamed | None = None
    try:
        if type(value) is tuple:
            return _Seq(tuple(_portable(each) for each in value))  # type: ignore[union-attr]
        if type(value) is frozenset:
            return _SetOf(tuple(sorted((_portable(each) for each in value), key=repr)))  # type: ignore[union-attr]
        if pe.is_value_record(value):
            return _Struct(
                _required(_name(type(value))),
                tuple((field.name, _field_portable(value, field.name)) for field in dataclasses.fields(value)),  # type: ignore[arg-type]
            )
        if (type(value) is dict or pe.is_hashable_mapping(value)) and pe._valued_of(value) is not None:
            return _map_of(value)  # type: ignore[arg-type]
        if isinstance(value, types.MethodType) and getattr(value.__self__, value.__name__, None) == value:
            return _MethodOf(_portable(value.__self__), value.__name__)
        if isinstance(value, types.GenericAlias):
            return _AliasOf(_portable(value.__origin__), tuple(_portable(each) for each in value.__args__))
        if isinstance(value, types.UnionType):
            return _AliasOf(None, tuple(_portable(each) for each in typing.get_args(value)))
    except _Unnamed as error:
        part = error  # a part has no name: the value itself may have one
    if isinstance(value, enum.Enum):
        owner = _required(_name(type(value)))
        if getattr(type(value), value.name, None) is not value:
            raise _Unnamed(f"{type(value).__module__}.{type(value).__qualname__}")
        return _ByName(owner.module, f"{owner.qualname}.{value.name}")
    if type(value) in _REDUCED_TYPES:
        cls, args = value.__reduce__()[:2]  # type: ignore[misc]  # the datetime types reduce to (cls, args)
        return _Reduced(_required(_name(cls)), tuple(_portable(each) for each in args))
    if value is types.NoneType:
        return _ByName("types", "NoneType")  # ``int | None`` holds it; its own module is builtins
    if part is not None:
        try:
            return _name(value)
        except _Unnamed as error:
            raise _Unnamed(f"{error} < {part}") from part
    if isinstance(value, types.MemberDescriptorType):
        owner = value.__objclass__
        return _SlotOf(_required(_name(owner)), value.__name__)
    if isinstance(value, typing.TypeVar):
        # A TypeVar has a name but no qualified name: it is found as the module's attribute.
        held = sys.modules.get(value.__module__)
        if held is not None and getattr(held, value.__name__, None) is value:
            return _ByName(value.__module__, value.__name__)
    return _name(value)


def _field_portable(record: object, name: str) -> _Portable:
    """A record's field by its portable name; ``_Unnamed`` says which field has none."""
    try:
        return _portable(getattr(record, name))
    except _Unnamed as error:
        raise _Unnamed(f"{type(record).__qualname__}.{name}: {error}") from error


# Immutable values of the standard library rebuilt from what they reduce to (``cls(*args)``).
_REDUCED_TYPES = (datetime.date, datetime.datetime, datetime.time, datetime.timedelta, datetime.timezone)


def _map_of(value: Mapping[object, object]) -> _MapOf:
    """A dict or a frozen mapping by its items; ``_Unnamed`` when a frozen mapping's class does not
    rebuild it from a dict of its items."""
    cls: _ByName | None = None
    if type(value) is not dict:
        if type(value)(dict(value)) != value:  # type: ignore[call-arg]
            raise _Unnamed(f"{type(value).__module__}.{type(value).__qualname__}")
        cls = _required(_name(type(value)))
    items = tuple(sorted(((_portable(key), _portable(each)) for key, each in value.items()), key=repr))
    return _MapOf(cls, items)


def _required(name: _ByName | None) -> _ByName:
    """A class's name (a class is never None)."""
    if name is None:
        raise _Unnamed("None where a class is")
    return name


def _portable_bindings(bound: pe._Bound) -> tuple[tuple[str, _Portable], ...]:
    """Each parameter of ``bound`` with its value's portable identity, by parameter name."""
    return tuple(sorted(((b.name, _portable(b.value)) for b in bound.bindings), key=lambda each: each[0]))


@dataclass(frozen=True)
class _ReadName:
    """A read as another process names it: the function and the bindings."""

    function: _ByName
    bindings: tuple[tuple[str, _Portable], ...]

    @property
    def text(self) -> str:
        """The read's name as the key of its summaries in its module's file."""
        return repr((self.function, self.bindings))


def _portable_read(function: types.FunctionType, bound: pe._Bound) -> _ReadName:
    """The read of ``function`` with ``bound`` as another process names it; ``_Unnamed`` when a
    part has no name."""
    return _ReadName(_required(_name(function)), _portable_bindings(bound))


def _identity_here(portable: _Portable) -> pe._Identity:
    """The identity this process gives the value ``portable`` names (``_program_effects._identity``)."""
    match portable:
        case _WrittenId(kind=kind, place=place, bindings=bindings):
            key = pe._BindingsKey(frozenset(pe._KeyEntry(name, _identity_here(each)) for name, each in bindings))
            return pe._Identity(pe._IdentityKind(kind), place, key)
        case _InstanceOf(cls=cls):
            return pe._Identity(pe._IdentityKind.INSTANCE, id(_named(cls)))
        case _FieldOf(received=received, cls=cls, attr=attr):
            built = (pe.ReceivedField if received else pe.BuiltField)(_named(cls), attr)  # type: ignore[arg-type]
            kind = pe._IdentityKind.RECEIVED_FIELD if received else pe._IdentityKind.BUILT_FIELD
            return pe._Identity(kind, hash(built))
        case _OneOf():
            return pe._Identity(pe._IdentityKind.CANDIDATES, _value_here(portable).ident)  # type: ignore[union-attr]
        case _:
            return pe._identity(_value_here(portable))


def _value_here(portable: _Portable) -> object:
    """The value a portable identity of a module-level value names here (not a written value)."""
    match portable:
        case _InstanceOf(cls=cls):
            return pe._Instance(_named(cls))  # type: ignore[arg-type]
        case _FieldOf(received=received, cls=cls, attr=attr):
            return (pe.ReceivedField if received else pe.BuiltField)(_named(cls), attr)  # type: ignore[arg-type]
        case _OneOf(values=values, sequence=sequence):
            return pe._Candidates(tuple(_value_here(each) for each in values), sequence)
        case _WrittenId():
            raise _Unresolvable("a value made by a read outside a summary's facts")
        case _Received(cls=cls):
            # A frozen record of its class: equal to the one the clause read bound (``pe._Valued``).
            return pe.ReceivedEffect(_named(cls))  # type: ignore[arg-type]  # _named finds the class
        case pe._Literal(value=key):
            return pe._literal_value(key)
        case _Seq(items=items):
            return tuple(_value_here(each) for each in items)
        case _SetOf(items=items):
            return frozenset(_value_here(each) for each in items)
        case _Struct(cls=cls, fields=fields):
            return _rebuilt(_named(cls), {name: _value_here(each) for name, each in fields})
        case _MapOf(cls=cls, items=items):
            entries = {_value_here(key): _value_here(each) for key, each in items}
            if cls is None:
                return entries
            made = _named(cls)
            if not callable(made):
                raise _Unresolvable(f"{cls.module}:{cls.qualname} is no longer a mapping class")
            return made(entries)
        case _Reduced(cls=cls, args=args):
            made = _named(cls)
            if not isinstance(made, type):
                raise _Unresolvable(f"{cls.module}:{cls.qualname} is no longer a class")
            return made(*(_value_here(each) for each in args))
        case _MethodOf(owner=owner, name=name):
            found = getattr(_value_here(owner), name, _MISSING)
            if not isinstance(found, types.MethodType):
                raise _Unresolvable(f"no method {name}")
            return found
        case _AliasOf(origin=None, args=args):
            return typing.Union[tuple(_value_here(each) for each in args)]  # noqa: UP007 — built from its parts
        case _AliasOf(origin=origin, args=args):
            return types.GenericAlias(_value_here(origin), tuple(_value_here(each) for each in args))
        case _SlotOf(cls=cls, attr=attr):
            found = vars(_named(cls)).get(attr)
            if not isinstance(found, types.MemberDescriptorType):
                raise _Unresolvable(f"no slot {attr}")
            return found
        case _:
            return _named(portable)


def _rebuilt(cls: object, fields: dict[str, object]) -> object:
    """An instance of the frozen record ``cls`` with ``fields`` (set as a frozen dataclass sets them,
    without running ``__init__``: the record was made once already)."""
    if not isinstance(cls, type) or not dataclasses.is_dataclass(cls):
        raise _Unresolvable(f"{cls!r} is no longer a record")
    if {field.name for field in dataclasses.fields(cls)} != set(fields):
        raise _Unresolvable(f"{cls.__qualname__}'s fields changed")
    made = object.__new__(cls)
    for name, value in fields.items():
        object.__setattr__(made, name, value)
    return made


# --------------------------------------------------------------------------- records


@dataclass(frozen=True)
class _EffectRecord:
    cls: _ByName
    at: _At
    forwarded: bool


@dataclass(frozen=True)
class _CallRecord:
    function: _ByName
    bindings: tuple[tuple[str, _Value], ...]
    at: _At


@dataclass(frozen=True)
class _UnresolvedRecord:
    reason: str
    text: str
    at: _At
    via: tuple[str, ...] = ()


@dataclass(frozen=True)
class _CarriedRecord:
    carrier: "_Portable"
    body: "_FactsRecord"
    label: str
    at: _At


@dataclass(frozen=True)
class _HandledRecord:
    handlers: tuple[int, ...]
    body: "_FactsRecord"
    text: str
    at: _At


@dataclass(frozen=True)
class _FactsRecord:
    """A ``_Facts`` (handlers by their index in the summary's ``_Shared``)."""

    effects: tuple[_EffectRecord, ...]
    calls: tuple[_CallRecord, ...]
    carried: tuple[_CarriedRecord, ...]
    unresolved: tuple[_UnresolvedRecord, ...]
    handled: tuple[_HandledRecord, ...]
    performed: tuple[_Portable | _Param, ...]
    optional: tuple[_ByName, ...]


@dataclass(frozen=True)
class _Inline:
    """What a clause emits as read when the summary was kept, with the sources that read took
    (``path``: where to read it again when a name in it no longer resolves)."""

    program: int
    sources: tuple[str, ...]
    path: _Path


@dataclass(frozen=True)
class _Later:
    """What a clause emits, not read when the summary was kept: read in the facts read again."""

    path: _Path


_Emitted = _Inline | _Later


@dataclass(frozen=True)
class _TestRecord:
    """A ``PassTest``: ``kind`` class / not / all / any / unknown."""

    kind: str
    classes: tuple[_ByName, ...] = ()
    complete: bool = True
    parts: tuple["_TestRecord", ...] = ()


@dataclass(frozen=True)
class _ClauseRecord:
    handles: _ByName
    emits: _Emitted
    at: _At
    passes: _TestRecord | None
    before_guard: _Emitted | None


@dataclass(frozen=True)
class _HandlerRecord:
    name: str
    clauses: tuple[int, ...]
    unresolved: tuple[_UnresolvedRecord, ...]
    basis: str
    performs: int | None
    optional: tuple[_ByName, ...]


@dataclass(frozen=True)
class _UseRecord:
    effect: _ByName
    at: _At
    via: tuple[str, ...]
    forwarded: bool
    optional: bool


@dataclass(frozen=True)
class _CarriedProgramRecord:
    carrier: "_Portable"
    program: int
    at: _At
    via: tuple[str, ...]


@dataclass(frozen=True)
class _HandledProgramRecord:
    handlers: tuple[int, ...]
    program: int
    at: _At
    via: tuple[str, ...]


@dataclass(frozen=True)
class _ProgramRecord:
    target: str
    effects: tuple[_UseRecord, ...]
    carried: tuple[_CarriedProgramRecord, ...]
    unresolved: tuple[_UnresolvedRecord, ...]
    handled: tuple[_HandledProgramRecord, ...]


@dataclass(frozen=True)
class _Shared:
    """The handlers, clauses and reports of one summary, each once (they are shared, and a clause
    that installs its own handler again reaches itself), referred to by index."""

    handlers: tuple[_HandlerRecord, ...]
    clauses: tuple[_ClauseRecord, ...]
    programs: tuple[_ProgramRecord, ...]


@dataclass(frozen=True)
class _Probe:
    """A handler a read looked up among the handlers being read: its function by module, qualified
    name and line, or the dispatcher written at a place."""

    module: str
    qualname: str = ""
    line: int = 0
    place: pe._Place | None = None


@dataclass(frozen=True)
class Summary:
    """One read as another process restores it: its facts, the shared handlers, the sources it
    read (given to ``reading_sources`` when it is restored), the handlers it looked up, and what it
    depends on — bits over the module files of ``table``."""

    facts: _FactsRecord
    shared: _Shared
    sources: tuple[str, ...]
    probes: frozenset[_Probe]
    table: str
    bits: int


@dataclass(frozen=True)
class _ModuleReads:
    """The summaries of the reads of one module's functions, by read name, most recent first
    (the file's whole content; a mapping because it is looked up by the read name)."""

    reads: Mapping[str, tuple[Summary, ...]]


# --------------------------------------------------------------------------- encoding


class _Encoder:
    """Writes the facts of one read as records, each handler, clause and report once."""

    def __init__(self, files: Mapping[str, str], emitted: Mapping[int, "_EmitsRead"], own: pe._Bound) -> None:
        self._files = files
        self._emitted = emitted
        self._own = own
        self._handlers: dict[int, int] = {}
        self._clauses: dict[int, int] = {}
        self._programs: dict[int, int] = {}
        self._handler_records: list[_HandlerRecord | None] = []
        self._clause_records: list[_ClauseRecord | None] = []
        self._program_records: list[_ProgramRecord | None] = []
        # What the summary depends on beyond the read's sources: the modules of the names in it and
        # the sources and handlers of the emits kept inline.
        self.modules: set[str] = set()
        self.probes: set[_Probe] = set()

    def shared(self) -> _Shared:
        """The shared records (every slot filled once encoding is done)."""
        return _Shared(
            handlers=tuple(_filled(self._handler_records)),
            clauses=tuple(_filled(self._clause_records)),
            programs=tuple(_filled(self._program_records)),
        )

    def name(self, obj: object) -> _ByName | None:
        """``_name``, noting the module the summary depends on through it."""
        found = _name(obj)
        if found is not None:
            self.modules.add(found.module)
        return found

    def carrier(self, obj: object) -> _Portable:
        """What carries a Program (a builder, or a value standing for one), named as a bound value
        is, noting the modules the summary depends on through it."""
        portable = _portable(obj)
        if isinstance(portable, _WrittenId | _Received):
            raise _Unnamed(f"a carrier made by the read ({type(obj).__qualname__})")
        for each in _names_in(portable):
            self.modules.add(each.module)
        return portable

    def cls(self, obj: object) -> _ByName:
        """A class's name."""
        return _required(self.name(obj))

    def at(self, location: pe.Location) -> _At:
        """A place, its file by the module loaded from it."""
        return _At(self._files.get(location.file), location.file, location.line)

    def value(self, value: object, path: _Path) -> _Value:
        """A bound value of a call: one of the read's own values by its parameter, a written one as
        a pending value at ``path``."""
        own = self.own(value)
        if own is not None:
            return own
        portable = _portable(value)
        if isinstance(portable, _WrittenId):
            return _Pending(portable, path)
        for each in _names_in(portable):
            self.modules.add(each.module)
        return portable

    def facts(self, facts: pe._Facts, path: _Path) -> _FactsRecord:
        """A read's facts (``path`` = where they are in the read's own facts)."""
        return _FactsRecord(
            effects=tuple(_EffectRecord(self.cls(cls), self.at(at), forwarded) for cls, at, forwarded in facts.effects),
            calls=tuple(
                _CallRecord(
                    function=_required(self.name(call.function)),
                    bindings=tuple(
                        (b.name, self.value(b.value, (*path, _Step("bound", index, name=b.name))))
                        for b in call.bound.bindings
                    ),
                    at=self.at(call.location),
                )
                for index, call in enumerate(facts.calls)
            ),
            carried=tuple(
                _CarriedRecord(
                    self.carrier(item.carrier),
                    self.facts(item.body, (*path, _Step("carried", index))),
                    item.label,
                    self.at(item.location),
                )
                for index, item in enumerate(facts.carried)
            ),
            unresolved=tuple(_UnresolvedRecord(reason, text, self.at(at)) for reason, text, at in facts.unresolved),
            handled=tuple(
                _HandledRecord(
                    tuple(
                        self.handler(handler, (*path, _Step("handler", index, place)))
                        for place, handler in enumerate(scope.handlers)
                    ),
                    self.facts(scope.body, (*path, _Step("handled", index))),
                    scope.text,
                    self.at(scope.location),
                )
                for index, scope in enumerate(facts.handled)
            ),
            performed=tuple(self.own(value) or _portable(value) for value in facts.performed_arguments.values()),
            optional=tuple(self.cls(cls) for cls in facts.optional_effects),
        )

    def own(self, value: object) -> "_Param | None":
        """``value`` as the read's own parameter, when the read was bound to this very object."""
        for binding in self._own.bindings:
            if binding.value is value:
                return _Param(binding.name)
        return None

    def unresolved(self, item: pe.Unresolved) -> _UnresolvedRecord:
        """A place the reader could not follow, with its call chain."""
        return _UnresolvedRecord(item.reason, item.text, self.at(item.location), item.via)

    def handler(self, handler: pe.HandlerEffects, path: _Path) -> int:
        """A handler's index (encoded at its first place)."""
        known = self._handlers.get(id(handler))
        if known is not None:
            return known
        index = len(self._handler_records)
        self._handlers[id(handler)] = index
        self._handler_records.append(None)
        self._handler_records[index] = _HandlerRecord(
            name=handler.name,
            clauses=tuple(
                self.clause(clause, (*path, _Step("clause", place))) for place, clause in enumerate(handler.clauses)
            ),
            unresolved=tuple(self.unresolved(item) for item in handler.unresolved),
            basis=handler.basis.value,
            performs=None
            if handler.performs is None
            else self.program(handler.performs, (*path, _Step("performs"))),
            optional=tuple(self.cls(cls) for cls in handler.optional_effects),
        )
        return index

    def clause(self, clause: pe.Clause, path: _Path) -> int:
        """A clause's index (encoded at its first place)."""
        known = self._clauses.get(id(clause))
        if known is not None:
            return known
        index = len(self._clause_records)
        self._clauses[id(clause)] = index
        self._clause_records.append(None)
        held = clause.__dict__["_emits"]
        guard = clause.before_guard
        self._clause_records[index] = _ClauseRecord(
            handles=self.cls(clause.handles),
            emits=self.emitted(held, (*path, _Step("emits"))),
            at=self.at(clause.location),
            passes=None if clause.passes is None else self.test(clause.passes),
            before_guard=None if guard is None else self.emitted(guard, (*path, _Step("before_guard"))),
        )
        return index

    def emitted(self, held: object, path: _Path) -> _Emitted:
        """What a clause emits: inline when it was read (and its read did not depend on the
        handlers being read), else to be read again at ``path``."""
        if not isinstance(held, pe.ProgramEffects):
            return _Later(path)
        read = self._emitted.get(id(held))
        if read is None or read.program is not held or read.tainted:
            return _Later(path)
        self.modules.update(read.sources)
        self.probes.update(read.probes)
        return _Inline(self.program(held, path), tuple(sorted(read.sources)), path)

    def test(self, test: pe.PassTest) -> _TestRecord:
        """A guard's test."""
        match test:
            case pe.ClassTest(classes=classes, complete=complete):
                return _TestRecord("class", tuple(self.cls(cls) for cls in classes), complete)
            case pe.NotTest(part=part):
                return _TestRecord("not", parts=(self.test(part),))
            case pe.AllTest(parts=parts):
                return _TestRecord("all", parts=tuple(self.test(part) for part in parts))
            case pe.AnyTest(parts=parts):
                return _TestRecord("any", parts=tuple(self.test(part) for part in parts))
            case _:
                return _TestRecord("unknown")

    def program(self, program: pe.ProgramEffects, path: _Path) -> int:
        """A report's index (encoded at its first place)."""
        known = self._programs.get(id(program))
        if known is not None:
            return known
        index = len(self._program_records)
        self._programs[id(program)] = index
        self._program_records.append(None)
        self._program_records[index] = _ProgramRecord(
            target=program.target,
            effects=tuple(
                _UseRecord(self.cls(use.effect), self.at(use.location), use.via, use.forwarded, use.optional)
                for use in program.effects
            ),
            carried=tuple(
                _CarriedProgramRecord(
                    self.carrier(item.carrier),
                    self.program(item.program, (*path, _Step("pcarried", place))),
                    self.at(item.location),
                    item.via,
                )
                for place, item in enumerate(program.carried)
            ),
            unresolved=tuple(self.unresolved(item) for item in program.unresolved),
            handled=tuple(
                _HandledProgramRecord(
                    tuple(
                        self.handler(handler, (*path, _Step("phandler", place, second)))
                        for second, handler in enumerate(scope.handlers)
                    ),
                    self.program(scope.program, (*path, _Step("phandled", place))),
                    self.at(scope.location),
                    scope.via,
                )
                for place, scope in enumerate(program.handled)
            ),
        )
        return index


def _filled(records: list[Any]) -> Iterator[Any]:
    """The records of a shared table, each slot filled (an empty one is a fault of the encoder)."""
    for record in records:
        if record is None:
            raise Stale("a shared record left unfilled")
        yield record


def _names_in(portable: _Portable) -> tuple[_ByName, ...]:
    """The names a portable identity holds (their modules are what a summary depends on)."""
    match portable:
        case _ByName():
            return (portable,)
        case _InstanceOf(cls=cls) | _FieldOf(cls=cls) | _Received(cls=cls):
            return (cls,)
        case _OneOf(values=values):
            return tuple(name for each in values for name in _names_in(each))
        case _WrittenId(bindings=bindings):
            return tuple(name for _, each in bindings for name in _names_in(each))
        case _Struct(cls=cls, fields=fields):
            return (cls, *(name for _, each in fields for name in _names_in(each)))
        case _Seq(items=items) | _SetOf(items=items):
            return tuple(name for each in items for name in _names_in(each))
        case _SlotOf(cls=cls):
            return (cls,)
        case _MapOf(cls=cls, items=items):
            parts = tuple(name for pair in items for each in pair for name in _names_in(each))
            return parts if cls is None else (cls, *parts)
        case _MethodOf(owner=owner):
            return _names_in(owner)
        case _Reduced(cls=cls, args=args):
            return (cls, *(name for each in args for name in _names_in(each)))
        case _AliasOf(origin=origin, args=args):
            return (*_names_in(origin), *(name for each in args for name in _names_in(each)))
        case _:
            return ()


# --------------------------------------------------------------------------- decoding


class _Touches:
    """Whether a read read in full depends on a module changed since its summary was kept: one of
    the modules it read, its function's, or those its bindings were written in or named by, or a
    module they reach over the answer's module graph (for the report only)."""

    def __init__(self, edges: Mapping[str, frozenset[str]], done: Iterable["_Done"]) -> None:
        self._edges = edges
        self._reach: dict[str, frozenset[str]] = {}
        self.changed = frozenset(
            module
            for each in done
            if each.why.startswith("changed:")
            for module in each.why.removeprefix("changed:").split(",")
        )

    def of(self, done: "_Done") -> bool:
        """Whether ``done`` depends on a changed module."""
        modules = {*done.sources, done.function.__module__}
        for binding in done.bound.bindings:
            with contextlib.suppress(_Unnamed, Stale):
                modules.update(_modules_in(_portable(binding.value)))
        return any(self.changed & self._reached(module) for module in modules)

    def _reached(self, root: str) -> frozenset[str]:
        """``root`` and the modules it reaches over the graph."""
        found = self._reach.get(root)
        if found is not None:
            return found
        seen = {root}
        work = [root]
        while work:  # noqa: DOEFF012 - a walk over the module graph, without recursion
            for successor in self._edges.get(work.pop(), ()):
                if successor not in seen:
                    seen.add(successor)
                    work.append(successor)
        found = frozenset(seen)
        self._reach[root] = found
        return found


def _modules_in(portable: _Portable) -> frozenset[str]:
    """The modules a portable identity names or was written in."""
    written = (
        {portable.place.module, *(m for _, each in portable.bindings for m in _modules_in(each))}
        if isinstance(portable, _WrittenId)
        else set()
    )
    return frozenset({*written, *(name.module for name in _names_in(portable))})


@dataclass(frozen=True)
class _Origin:
    """Where a restored read came from: what reads it again (``Session.materialize``)."""

    reader: pe._Reader
    key: pe._ReadKey
    function: types.FunctionType
    bound: pe._Bound
    reading: Mapping[Any, Any]


class _Decoder:
    """Builds a restored read's facts from its summary, each shared record once."""

    def __init__(self, session: "Session", summary: Summary, origin: _Origin) -> None:
        self._session = session
        self._summary = summary
        self._origin = origin
        self._handlers: dict[int, pe.HandlerEffects] = {}
        self._clauses: dict[int, pe.Clause] = {}
        self._programs: dict[int, pe.ProgramEffects] = {}

    def at(self, at: _At) -> pe.Location:
        """A place, its file as this process loaded its module from."""
        if at.module is not None:
            module = sys.modules.get(at.module)
            filename = getattr(module, "__file__", None)
            if isinstance(filename, str):
                return pe.Location(filename, at.line)
        return pe.Location(at.file, at.line)

    def value(self, value: _Value) -> object:
        """A bound value: a pending one read again only when a callee has to be read."""
        if isinstance(value, _Param):
            return self.param(value)
        if isinstance(value, _Pending):
            origin, path, session = self._origin, value.path, self._session
            return pe._Pending(
                identity=_identity_here(value.identity),
                resolve=lambda: session.materialize(origin, path),
                portable=value.identity,
            )
        return _value_here(value)

    def param(self, param: _Param) -> object:
        """The restored read's own value of a parameter."""
        found = self._origin.bound.get(param.name)
        if found is pe.UNBOUND:
            raise _Unresolvable(f"no parameter {param.name}")
        return found

    def performed(self, each: "_Portable | _Param") -> pe._Identity:
        """A performed argument's identity here."""
        if isinstance(each, _Param):
            return pe._identity(self.param(each))
        return _identity_here(each)

    def facts(self, record: _FactsRecord) -> pe._Facts:
        """A read's facts."""
        return pe._Facts(
            effects=[(_named(e.cls), self.at(e.at), e.forwarded) for e in record.effects],  # type: ignore[misc]
            calls=[
                pe._Call(
                    _named(call.function),  # type: ignore[arg-type]
                    pe._Bound(tuple(pe.Binding(name, self.value(each)) for name, each in call.bindings)),
                    self.at(call.at),
                )
                for call in record.calls
            ],
            carried=[
                pe._Carried(_value_here(item.carrier), self.facts(item.body), item.label, self.at(item.at))
                for item in record.carried
            ],
            unresolved=[(item.reason, item.text, self.at(item.at)) for item in record.unresolved],
            handled=[
                pe._HandledFacts(
                    tuple(self.handler(index) for index in scope.handlers),
                    self.facts(scope.body),
                    scope.text,
                    self.at(scope.at),
                )
                for scope in record.handled
            ],
            # The values are not read again: a restored read is never kept again.
            performed_arguments={self.performed(each): each for each in record.performed},
            optional_effects=frozenset(_named(cls) for cls in record.optional),  # type: ignore[misc]
        )

    def unresolved(self, record: _UnresolvedRecord) -> pe.Unresolved:
        """A place the reader could not follow."""
        return pe.Unresolved(record.reason, record.text, self.at(record.at), record.via)

    def handler(self, index: int) -> pe.HandlerEffects:
        """A shared handler (its clauses' emits read when asked)."""
        known = self._handlers.get(index)
        if known is not None:
            return known
        record = self._summary.shared.handlers[index]
        built = pe.HandlerEffects(
            name=record.name,
            clauses=tuple(self.clause(each) for each in record.clauses),
            unresolved=tuple(self.unresolved(each) for each in record.unresolved),
            basis=pe.Basis(record.basis),
            performs=None if record.performs is None else self.program(record.performs),
            optional_effects=tuple(_named(cls) for cls in record.optional),  # type: ignore[misc]
        )
        self._handlers[index] = built
        return built

    def clause(self, index: int) -> pe.Clause:
        """A shared clause: what it emits is built (or read again) the first time it is asked for."""
        known = self._clauses.get(index)
        if known is not None:
            return known
        record = self._summary.shared.clauses[index]
        built = pe.Clause(
            handles=_named(record.handles),  # type: ignore[arg-type]
            emits=self.emitted(record.emits),
            location=self.at(record.at),
            passes=None if record.passes is None else self.test(record.passes),
            before_guard=None if record.before_guard is None else self.emitted(record.before_guard),
        )
        self._clauses[index] = built
        return built

    def emitted(self, emitted: _Emitted) -> Callable[[], pe.ProgramEffects]:
        """What a clause emits, when first asked for: the kept report, its sources counted where it
        is asked as a read would count them — or the clause of the facts read again."""
        match emitted:
            case _Inline(program=program, sources=sources, path=path):
                origin, session = self._origin, self._session

                def kept() -> pe.ProgramEffects:
                    """The report kept inline (read again when a name in it no longer resolves)."""
                    try:
                        built = self.program(program)
                    except (_Unresolvable, _Unnamed):
                        session.tally.unresolvable += 1
                        found = session.materialize(origin, path)
                        if not isinstance(found, pe.ProgramEffects):
                            raise Stale(f"a clause's emits at {path} is a {type(found).__name__}") from None
                        return found
                    _count_sources(frozenset(sources))
                    return built

                return kept
            case _Later(path=path):
                origin, session = self._origin, self._session

                def again() -> pe.ProgramEffects:
                    """The clause's emits in the facts read again."""
                    found = session.materialize(origin, path)
                    if not isinstance(found, pe.ProgramEffects):
                        raise Stale(f"a clause's emits at {path} is a {type(found).__name__}")
                    return found

                return again

    def test(self, record: _TestRecord) -> pe.PassTest:
        """A guard's test."""
        match record.kind:
            case "class":
                return pe.ClassTest(tuple(_named(cls) for cls in record.classes), record.complete)  # type: ignore[misc]
            case "not":
                return pe.NotTest(self.test(record.parts[0]))
            case "all":
                return pe.AllTest(tuple(self.test(part) for part in record.parts))
            case "any":
                return pe.AnyTest(tuple(self.test(part) for part in record.parts))
            case _:
                return pe.UnknownTest()

    def program(self, index: int) -> pe.ProgramEffects:
        """A shared report."""
        known = self._programs.get(index)
        if known is not None:
            return known
        record = self._summary.shared.programs[index]
        built = pe.ProgramEffects(
            target=record.target,
            effects=tuple(
                pe.EffectUse(_named(use.effect), self.at(use.at), use.via, use.forwarded, use.optional)  # type: ignore[arg-type]
                for use in record.effects
            ),
            carried=tuple(
                pe.CarriedProgram(_value_here(item.carrier), self.program(item.program), self.at(item.at), item.via)
                for item in record.carried
            ),
            unresolved=tuple(self.unresolved(each) for each in record.unresolved),
            handled=tuple(
                pe.HandledProgram(
                    handlers=tuple(self.handler(each) for each in scope.handlers),
                    program=self.program(scope.program),
                    location=self.at(scope.at),
                    via=scope.via,
                )
                for scope in record.handled
            ),
        )
        self._programs[index] = built
        return built


def _count_sources(sources: frozenset[str]) -> None:
    """Count ``sources`` as read in the ``reading_sources`` around (as reading them would)."""
    read = pe._SOURCES_READ.get()
    if read is not None:
        pe._SOURCES_READ.set(read | sources)


def _follow(facts: pe._Facts, path: _Path) -> object:
    """The value at ``path`` in a read's facts (``_Step``); ``Stale`` when the path leads nowhere."""
    at: object = facts
    try:
        for step in path:
            at = _stepped(at, step)
    except (IndexError, AttributeError, TypeError) as error:
        raise Stale(f"no value at {path}") from error
    return at


def _stepped(at: Any, step: _Step) -> object:
    """One step of a path (see ``_Step``)."""
    match step.kind:
        case "bound":
            found = at.calls[step.first].bound.get(step.name)
            if found is pe.UNBOUND:
                raise Stale(f"no binding {step.name}")
            return found
        case "carried":
            return at.carried[step.first].body
        case "handled":
            return at.handled[step.first].body
        case "handler":
            return at.handled[step.first].handlers[step.second]
        case "clause":
            return at.clauses[step.first]
        case "performs":
            return at.performs
        case "emits":
            return at.emits
        case "before_guard":
            return at.performed_before_guard()
        case "pcarried":
            return at.carried[step.first].program
        case "phandled":
            return at.handled[step.first].program
        case "phandler":
            return at.handled[step.first].handlers[step.second]
        case _:
            raise Stale(f"unknown step {step.kind}")


# --------------------------------------------------------------------------- the session


@dataclass
class Tally:
    """What one session did with each read (the observed counts — logged and reported).

    ``restored`` = read from a summary; ``read`` = read in full, of which ``absent`` had no
    summary, ``changed`` had only summaries some module of which changed, ``unnamed`` has no name,
    ``context`` looked up a handler being read here, ``unresolvable`` / ``corrupt`` could not be
    restored; ``materialized`` = reads read again to give a value a restored read holds; ``kept`` =
    summaries written; ``unencodable`` / ``order`` = reads not kept (a value without a name, facts
    that depend on the order the reader went); ``unwritable`` = files that could not be written."""

    restored: int = 0
    read: int = 0
    absent: int = 0
    changed: int = 0
    unnamed: int = 0
    context: int = 0
    unresolvable: int = 0
    corrupt: int = 0
    materialized: int = 0
    kept: int = 0
    unencodable: int = 0
    order: int = 0
    unwritable: int = 0
    # Analyses set aside because a kept read no longer fit (``Stale``) and read again without the store.
    stale: int = 0
    # An unreadable file of the names ``_HELD`` gave before (``Session._held_names``): those values
    # are named by looking in every module instead.
    held_corrupt: int = 0


@dataclass
class _Frame:
    """A read (or a clause's emits) under way: the handlers looked up in it and whether what it
    finds depends on the order the reader went. ``intrinsic`` = the handler whose clause is read
    (it is being read wherever the clause is — finding it again there does not depend on order)."""

    probes: set[_Probe] = field(default_factory=set)
    tainted: bool = False
    intrinsic: object = None
    # The read this frame stands for (None for a clause's emits).
    place: object = None
    # The outermost read under way this frame saw part of the facts of (a recursion closed inside
    # it): the frame's facts are those found when that read is entered first, so it is not kept,
    # but that read is (it sees its own part only through reads that are not kept).
    cut: object = None


@dataclass(frozen=True)
class _Done:
    """A read read in full in this session."""

    function: types.FunctionType
    bound: pe._Bound
    facts: pe._Facts
    sources: frozenset[str]
    probes: frozenset[_Probe]
    tainted: bool
    why: str


@dataclass(frozen=True)
class _EmitsRead:
    """A clause's emits read in this session: its sources, the handlers it looked up (not its own)
    and whether it depends on the order the reader went."""

    program: pe.ProgramEffects
    sources: frozenset[str]
    probes: frozenset[_Probe]
    tainted: bool


@dataclass(frozen=True)
class _Known:
    """What a read restored or read here took (counted again where it is reused)."""

    sources: frozenset[str]
    probes: frozenset[_Probe]
    tainted: bool
    # The read under way whose part this read saw (``_Frame.cut``), None when it saw none.
    cut: object = None


class _Table:
    """The module files of one stored answer, and which of them changed here (bits by index)."""

    def __init__(self, material: tuple[rc._Material, ...]) -> None:
        self.material = material
        found = tuple(rc._stat_here(used.module) for used in material)
        rc._read_ahead(tuple(status for used, status in zip(material, found, strict=True) if status not in (None, used.stat)))
        self.changed_bits = sum(
            1 << index
            for index, (used, status) in enumerate(zip(material, found, strict=True))
            if status is None or (status != used.stat and rc._digest(status) != used.sha256)
        )

    def changed(self, bits: int) -> tuple[str, ...]:
        """The modules among ``bits`` that changed."""
        hit = bits & self.changed_bits
        return tuple(used.module for index, used in enumerate(self.material) if hit >> index & 1)


def open_session(port_builders: str = "") -> "Session | None":
    """A store for one analysis (None when the caches are off or the summaries are) — one store per
    port-builders table (``port_builders`` = its digest, ``_port_builders.table_digest``): a read of a
    port record's field depends on the table, which is no module file."""
    if env_places.read_summaries_setting() == "off" or env_places.result_cache_setting() == "off":
        return None
    trees = derived_cache._hy_cache_dir()
    if trees is None:
        return None
    key = "\n".join(
        [_FORMAT, sys.version, _analyzer_digest(), _installed_digest(), *([port_builders] if port_builders else [])]
    )
    return Session(trees / "reads" / hashlib.sha256(key.encode("utf-8")).hexdigest()[:32])


@functools.cache
def _analyzer_digest() -> str:
    """The digest of the analyzer's source: every Python file of this package, each by its name and
    content (never its path). A summary is what the whole analysis answered — the readers, this store and
    the result cache's closure (``_result_cache``) — so any change of the package names another store.
    Not the chunks' key (``derived_cache._chunk_digest`` names the code chunks are built with alone)."""
    files = sorted(Path(__file__).parent.glob("*.py"))
    text = "\n".join(f"{file.name}={hashlib.sha256(file.read_bytes()).hexdigest()}" for file in files)
    return f"analyzer={hashlib.sha256(text.encode('utf-8')).hexdigest()}"


@functools.cache
def _installed_digest() -> str:
    """The installed distributions here, by name and version: a read's modules are closed over the
    modules of the workspace only (the result cache does not walk on from an installed distribution's
    module — ``_result_cache._depended_modules``), so a summary would not see a module deeper in a
    distribution change; a store is kept per set of installed distributions instead."""
    found = sorted(
        f"{distribution.metadata['Name']}=={distribution.version}"
        for distribution in importlib.metadata.distributions()
        if distribution.metadata["Name"]
    )
    return hashlib.sha256("\n".join(found).encode("utf-8")).hexdigest()


# The tally of the session that saved last in this process (what a test or a report reads).
_LAST: list[Tally] = []


def last_tally() -> Tally | None:
    """The tally of the last session saved in this process."""
    return _LAST[-1] if _LAST else None


def _resolved(bound: pe._Bound) -> pe._Bound:
    """``bound`` with each pending value read again."""
    if not any(isinstance(b.value, pe._Pending) for b in bound.bindings):
        return bound
    return pe._Bound(
        tuple(
            pe.Binding(b.name, b.value.resolve() if isinstance(b.value, pe._Pending) else b.value)
            for b in bound.bindings
        )
    )


class Session:
    """The read-summary store of one analysis (``_program_effects.ReadStore``)."""

    def __init__(self, root: Path) -> None:
        self.root = root
        self.tally = Tally()
        # Why the analysis was set aside and read again without the store (``set_aside``).
        self._mut_set_aside: tuple[str, ...] = ()
        # What had no name, by kind (the reads that are read every time — reported).
        self._mut_not_named: dict[str, int] = {}
        self._files: dict[str, _ModuleReads | None] = {}
        self._tables: dict[str, _Table | None] = {}
        self._open: list[_Frame] = []
        self._open_keys: set[tuple[pe._Reader, pe._ReadKey]] = set()
        self._done: dict[tuple[pe._Reader, pe._ReadKey], _Done] = {}
        self._known: dict[tuple[pe._Reader, pe._ReadKey], _Known] = {}
        self._emitted: dict[int, _EmitsRead] = {}
        self._real: dict[tuple[pe._Reader, pe._ReadKey], pe._Facts] = {}
        self._contexts: dict[int, tuple[Mapping[Any, Any], frozenset[_Probe] | None]] = {}
        self._why: dict[tuple[pe._Reader, pe._ReadKey], str] = {}
        self._mut_corrupt: frozenset[str] = frozenset()
        # The names ``_HELD`` gave in earlier processes (``_held_names``), read once.
        self._mut_held: frozenset[_ByName] | None = None
        # The reads being read again to give a pending value (``materialize``): one reached again
        # while it is read again has no real value to give.
        self._mut_materializing: dict[tuple[pe._Reader, pe._ReadKey], pe._Facts] = {}
        # The reads read in full or again here and why (named only when a report is asked for).
        self._reporting = bool(env_places.read_summary_report_setting())
        # The reads read in full: the read, why, and whether a changed module is among the modules
        # it depends on (None where that is not known: a restored read read again for a value).
        self.again: list[tuple[str, str, bool | None]] = []
        # The reads read in full that were not kept, and why (``order`` or what had no name).
        self.not_kept: list[tuple[str, str]] = []

    def stale(self) -> type[Exception]:
        """What a kept read that no longer fits raises (``_result_cache._computed_with``)."""
        return Stale

    # --- asked by the reader

    def restore(
        self, reader: pe._Reader, key: pe._ReadKey, function: types.FunctionType, bound: pe._Bound
    ) -> pe._Facts | None:
        """The facts of the read from its summary, when one fits here (else None: it is read)."""
        if self._mut_held is None:
            _HELD.seed(self._held_names())
        try:
            name = _portable_read(function, bound)
        except _Unnamed as error:
            self._why_not_named(error)
            self._miss(reader, key, "unnamed")
            return None
        found = self._module_reads(function.__module__)
        summaries = () if found is None else found.reads.get(name.text, ())
        if not summaries:
            self._miss(reader, key, "corrupt" if found is None and function.__module__ in self._mut_corrupt else "absent")
            return None
        changed: tuple[str, ...] = ()
        for summary in summaries:
            table = self._table(summary.table)
            if table is None:
                self._miss(reader, key, "corrupt")
                return None
            if summary.bits & table.changed_bits:
                changed = changed or table.changed(summary.bits)
                continue
            reading = handler_effects._READING.get()
            if summary.probes & self._context(reading):
                self._miss(reader, key, "context")
                return None
            origin = _Origin(reader, key, function, bound, reading)
            try:
                facts = _Decoder(self, summary, origin).facts(summary.facts)
            except (_Unresolvable, _Unnamed):
                self._miss(reader, key, "unresolvable")
                return None
            sources = frozenset(summary.sources)
            _count_sources(sources)
            self._note_probes(summary.probes)
            self._known[(reader, key)] = _Known(sources, summary.probes, False)
            self.tally.restored += 1
            return facts
        self._miss(reader, key, "changed:" + ",".join(changed))
        return None

    def materialized(self, reader: pe._Reader, key: pe._ReadKey, bound: pe._Bound) -> pe._Bound:
        """``bound`` with each pending value read again (a callee read in full needs real values).
        The read ``key`` counts as under way meanwhile: reading a pending value again may reach it,
        and what reaches it sees part of its facts (``reused``)."""
        if not any(isinstance(b.value, pe._Pending) for b in bound.bindings):
            return bound
        place = (reader, key)
        self._open_keys.add(place)
        try:
            return _resolved(bound)
        finally:
            self._open_keys.discard(place)

    @contextlib.contextmanager
    def reading(
        self, reader: pe._Reader, key: pe._ReadKey, function: types.FunctionType, bound: pe._Bound, facts: pe._Facts
    ) -> Iterator[None]:
        """Note a read in full: the sources it reads and the handlers it looks up."""
        frame = _Frame(place=(reader, key))
        self._open.append(frame)
        self._open_keys.add((reader, key))
        token = pe._SOURCES_READ.set(frozenset())
        try:
            yield
            sources = pe._SOURCES_READ.get() or frozenset()
        finally:
            pe._SOURCES_READ.reset(token)
            self._open.pop()
            self._open_keys.discard((reader, key))
        _count_sources(sources)
        if self._open:
            self._open[-1].probes |= frame.probes
        probes = frozenset(frame.probes)
        self._known[(reader, key)] = _Known(sources, probes, frame.tainted, frame.cut)
        why = self._why.pop((reader, key), "absent")
        unkept = frame.tainted or frame.cut is not None
        self._done[(reader, key)] = _Done(function, bound, facts, sources, probes, unkept, why)
        self.tally.read += 1

    def reused(self, reader: pe._Reader, key: pe._ReadKey) -> None:
        """A read the reader has already: what it took is taken again by the reads under way."""
        if (reader, key) in self._open_keys:
            # Reached again while it is read: the reads inside it see part of its facts.
            self._cut_below((reader, key))
            return
        known = self._known.get((reader, key))
        if known is None:
            return
        _count_sources(known.sources)
        self._note_probes(known.probes)
        if known.tainted:
            self.order_dependent()
        elif known.cut is not None:
            self._cut_below(known.cut)

    def _cut_below(self, place: object) -> None:
        """The reads under way inside the read ``place`` see part of its facts: they are not kept.
        When ``place`` is no longer under way (or is no read), every read under way depends on order."""
        depth = {frame.place: at for at, frame in enumerate(self._open) if frame.place is not None}
        index = depth.get(place)
        if index is None:
            self.order_dependent()
            return
        for frame in self._open[index + 1 :]:
            if frame.cut is None or depth.get(frame.cut, -1) > index:
                frame.cut = place  # the outermost read whose part it saw

    def order_dependent(self) -> None:
        """What the reads under way find depends on the order the reader went: none is kept."""
        for frame in self._open:
            frame.tainted = True

    def handler_probed(self, key: object, module: types.ModuleType | None, *, again: bool) -> None:
        """A handler looked up among the handlers being read (``again`` = it is there)."""
        probe = _probe_of(key, module)
        for frame in self._open:
            if probe is None or (again and not _same_handler(frame.intrinsic, key)):
                frame.tainted = True
            elif probe is not None:
                frame.probes.add(probe)

    def read_emits(self, read: Callable[[], pe.ProgramEffects]) -> pe.ProgramEffects:
        """A clause's emits read: noted with its sources and the handlers it looked up."""
        reading = handler_effects._READING.get()
        intrinsic = next(reversed(reading.keys()), None) if reading else None
        frame = _Frame(intrinsic=intrinsic)
        self._open.append(frame)
        token = pe._SOURCES_READ.set(frozenset())
        try:
            program = read()
            sources = pe._SOURCES_READ.get() or frozenset()
        finally:
            pe._SOURCES_READ.reset(token)
            self._open.pop()
        _count_sources(sources)
        own = _probe_of(intrinsic, None)
        probes = frozenset(frame.probes - ({own} if own is not None else set()))
        if self._open:
            self._open[-1].probes |= probes
        self._emitted[id(program)] = _EmitsRead(program, sources, probes, frame.tainted)
        return program

    def materialize(self, origin: _Origin, path: _Path) -> object:
        """The value at ``path`` in the facts of ``origin``'s read, read again in full (once per
        read): what a restored read binds or a clause it holds emits."""
        place = (origin.reader, origin.key)
        facts = self._real.get(place)
        if facts is None:
            under_way = self._mut_materializing.get(place)
            if under_way is not None:
                # Reached again while it is read again: the value is there when the body read so
                # far wrote it (a read in full sees the same part of its facts).
                self.order_dependent()
                try:
                    return _follow(under_way, path)
                except Stale as error:
                    raise Stale(f"{_text_of(origin.function, origin.bound)} read again while it is read again") from error
            facts = pe._Facts()
            self._mut_materializing = {**self._mut_materializing, place: facts}
            token = handler_effects._READING.set(origin.reading)
            try:
                bound = _resolved(origin.bound)
                self._open_keys.add(place)
                try:
                    with origin.reader.lock, origin.reader.reading_again(origin.key, facts):
                        origin.reader.read_into(origin.function, bound, facts)
                finally:
                    self._open_keys.discard(place)
            finally:
                handler_effects._READING.reset(token)
                self._mut_materializing = {k: v for k, v in self._mut_materializing.items() if k != place}
            self._real[place] = facts
            self.tally.materialized += 1
            if self._reporting:
                self.again.append((_text_of(origin.function, origin.bound), "materialized", None))
        return _follow(facts, path)

    # --- kept after the answer is stored

    def save(self, dependencies: rc.Dependencies) -> None:
        """Keep the reads read in full here that do not depend on the order the reader went, each
        with the bits of the module files it depends on (over ``dependencies``)."""
        files = {
            filename: name
            for name, module in tuple(sys.modules.items())
            if isinstance(filename := getattr(module, "__file__", None), str)
        }
        kept: dict[str, dict[str, Summary]] = {}
        encoded: list[tuple[str, str, _FactsRecord, _Shared, frozenset[str], frozenset[_Probe]]] = []
        touches = _Touches(dependencies.edges, self._done.values()) if self._reporting else None
        for done in self._done.values():
            if touches is not None:
                self.again.append((_text_of(done.function, done.bound), done.why, touches.of(done)))
            if done.tainted:
                self.tally.order += 1
                if touches is not None:
                    self.not_kept.append((_text_of(done.function, done.bound), "order"))
                continue
            try:
                name = _portable_read(done.function, done.bound)
                encoder = _Encoder(files, self._emitted, done.bound)
                record = encoder.facts(done.facts, ())
                shared = encoder.shared()
                for value in (done.function, *(b.value for b in done.bound.bindings)):
                    encoder.modules.update(each.module for each in _names_in(_portable(value)))
            except (_Unnamed, Stale) as error:
                self.tally.unencodable += 1
                self._why_not_named(error)
                if touches is not None:
                    self.not_kept.append((_text_of(done.function, done.bound), f"unencodable:{error}"))
                continue
            encoded.append(
                (
                    done.function.__module__,
                    name.text,
                    record,
                    shared,
                    frozenset(done.sources | encoder.modules),
                    frozenset(done.probes | encoder.probes),
                )
            )
        if not encoded:
            self._keep_held_names()
            self._report()
            return
        seeds = frozenset(module for *_, modules, _ in encoded for module in modules)
        extra = seeds - dependencies.edges.keys()
        material = tuple(sorted((*dependencies.material, *rc._material(extra)), key=lambda used: used.module))
        table = self._write_table(material)
        closures = _Closures(dependencies.edges, table.index)
        for module, text, record, shared, modules, probes in encoded:
            bits = closures.bits(modules)
            summary = Summary(record, shared, tuple(sorted(modules)), probes, table.name, bits)
            kept.setdefault(module, {}).setdefault(text, summary)
        for module, reads in kept.items():
            self._write_module(module, reads)
        self._keep_held_names()
        self._report()

    # --- the files

    def _held_names(self) -> frozenset[_ByName]:
        """The names ``_HELD`` gave in earlier processes (``held.pickle``), read once: what the next
        restore seeds ``_HELD`` with. No file is none; an unreadable one is counted (``held_corrupt``)
        and read as none — ``_HELD`` then looks in every module, as it does with no file."""
        if self._mut_held is not None:
            return self._mut_held
        names: frozenset[_ByName] = frozenset()
        try:
            with (self.root / "held.pickle").open("rb") as handle:
                loaded = pickle.load(handle)
            if isinstance(loaded, frozenset) and all(isinstance(each, _ByName) for each in loaded):
                names = loaded
            else:
                self.tally.held_corrupt += 1
        except FileNotFoundError:
            pass
        except Exception:  # noqa: BLE001 — any unreadable file: the names are found by indexing
            self.tally.held_corrupt += 1
        self._mut_held = names
        return names

    def _keep_held_names(self) -> None:
        """Add the names ``_HELD`` gave here to ``held.pickle`` (when there are new ones)."""
        before = self._held_names()
        names = before | _HELD.given()
        if names != before:
            if self._write(self.root / "held.pickle", names):
                self._mut_held = names
            else:
                self.tally.unwritable += 1

    def _module_reads(self, module: str) -> _ModuleReads | None:
        """The summaries of ``module``'s reads (None when there is no file, or it does not read)."""
        if module in self._files:
            return self._files[module]
        path = self.root / "modules" / f"{module}.pickle"
        found: _ModuleReads | None = None
        try:
            with path.open("rb") as handle:
                loaded = pickle.load(handle)
            found = loaded if isinstance(loaded, _ModuleReads) else None
            if found is None:
                self._mut_corrupt = self._mut_corrupt | {module}
        except FileNotFoundError:
            found = None
        except Exception:  # noqa: BLE001 — any unreadable file is a corrupt module: its reads are read
            self._mut_corrupt = self._mut_corrupt | {module}
            found = None
        self._files[module] = found
        return found

    def _table(self, name: str) -> _Table | None:
        """A table of module files, checked against this process once."""
        if name in self._tables:
            return self._tables[name]
        path = self.root / "tables" / f"{name}.pickle"
        table: _Table | None = None
        try:
            with path.open("rb") as handle:
                loaded = pickle.load(handle)
            if isinstance(loaded, tuple) and all(isinstance(each, rc._Material) for each in loaded):
                table = _Table(loaded)
                with contextlib.suppress(OSError):
                    os.utime(path)
        except Exception:  # noqa: BLE001 — a table that does not read: its summaries are not used
            table = None
        self._tables[name] = table
        return table

    def _write_table(self, material: tuple[rc._Material, ...]) -> "_TableKept":
        """Store the table of ``material`` (named by the modules and contents) and give each module
        its bit."""
        text = "\n".join(f"{used.module}={used.sha256}" for used in material)
        name = hashlib.sha256(text.encode("utf-8")).hexdigest()
        directory = self.root / "tables"
        if not (directory / f"{name}.pickle").exists() and not self._write(directory / f"{name}.pickle", material):
            self.tally.unwritable += 1
        self._drop_old_tables(directory)
        return _TableKept(name, {used.module: index for index, used in enumerate(material)})

    def _write_module(self, module: str, reads: Mapping[str, Summary]) -> None:
        """Add ``reads`` to the module's file, each read's newest first, ``_KEPT_PER_READ`` of each."""
        self._files.pop(module, None)
        before = self._module_reads(module)
        merged = dict(before.reads) if before is not None else {}
        for text, summary in reads.items():
            others = tuple(each for each in merged.get(text, ()) if each.table != summary.table)
            merged[text] = (summary, *others)[:_KEPT_PER_READ]
        if self._write(self.root / "modules" / f"{module}.pickle", _ModuleReads(merged)):
            self.tally.kept += len(reads)
        else:
            self.tally.unwritable += 1
        self._files.pop(module, None)

    def _write(self, path: Path, value: object) -> bool:
        """Write ``value`` atomically; False when it cannot be written (the answer is the same)."""
        try:
            path.parent.mkdir(parents=True, exist_ok=True)
            handle, temporary = tempfile.mkstemp(dir=path.parent, suffix=".tmp")
        except OSError:
            return False
        try:
            with os.fdopen(handle, "wb") as out:
                pickle.dump(value, out, protocol=pickle.HIGHEST_PROTOCOL)
            os.replace(temporary, path)
        except (OSError, pickle.PicklingError, TypeError, AttributeError, RecursionError):
            with contextlib.suppress(OSError):
                os.unlink(temporary)
            return False
        return True

    def _drop_old_tables(self, directory: Path) -> None:
        """Keep the ``_KEPT_TABLES`` tables used most recently."""
        try:
            tables = sorted(directory.glob("*.pickle"), key=lambda path: path.stat().st_mtime_ns, reverse=True)
        except OSError:
            return
        for path in tables[_KEPT_TABLES:]:
            with contextlib.suppress(OSError):
                path.unlink()

    # --- what is observed

    def _miss(self, reader: pe._Reader, key: pe._ReadKey, why: str) -> None:
        """A read that is read in full, and why."""
        kind = why.partition(":")[0]
        setattr(self.tally, kind, getattr(self.tally, kind) + 1)
        self._why[(reader, key)] = why

    def _note_probes(self, probes: frozenset[_Probe]) -> None:
        """The reads under way looked up these handlers too (through a read they took)."""
        if self._open and probes:
            self._open[-1].probes |= probes

    def _context(self, reading: Mapping[Any, Any]) -> frozenset[_Probe]:
        """The handlers being read, as probes (a summary that looked one up is not used)."""
        if not reading:
            return frozenset()
        known = self._contexts.get(id(reading))
        if known is not None and known[0] is reading and known[1] is not None:
            return known[1]
        probes = frozenset(probe for key in reading for probe in (_probe_of(key, None),) if probe is not None)
        self._contexts[id(reading)] = (reading, probes)
        return probes

    def _why_not_named(self, error: Exception) -> None:
        """Count what a read or its facts held that has no name (for the report)."""
        if self._reporting:
            text = str(error)
            self._mut_not_named = {**self._mut_not_named, text: self._mut_not_named.get(text, 0) + 1}

    def set_aside(self, error: Exception) -> None:
        """Note that the analysis read with this session was set aside (``error`` a ``Stale``) and is
        read again without it."""
        self.tally.stale += 1
        self._mut_set_aside = (*self._mut_set_aside, str(error))
        _LOG.info("read summaries set aside: %s", error)

    def _report(self) -> None:
        """Log the tally and append it (with the reads read in full and why) to the report file."""
        _LAST.append(self.tally)
        _LOG.info("read summaries: %s", dataclasses.asdict(self.tally))
        target = env_places.read_summary_report_setting()
        if not target:
            return
        line = json.dumps({"tally": dataclasses.asdict(self.tally), "set_aside": self._mut_set_aside, "not_named": self._mut_not_named, "again": self.again, "not_kept": self.not_kept}, ensure_ascii=False)
        with contextlib.suppress(OSError), open(target, "a", encoding="utf-8") as out:
            out.write(line + "\n")


@dataclass(frozen=True)
class _TableKept:
    """A table written for the summaries of one answer: its name and each module's bit."""

    name: str
    # module name → its bit: looked up for each module a summary depends on.
    index: Mapping[str, int]


def _text_of(function: types.FunctionType, bound: pe._Bound) -> str:
    """A read as the report names it (its portable name when it has one)."""
    try:
        return _portable_read(function, bound).text
    except _Unnamed:
        return f"{function.__module__}:{function.__qualname__} (unnamed bindings)"


def _probe_of(key: object, module: types.ModuleType | None) -> _Probe | None:
    """A handler key of ``handler_effects._READING`` as a probe (a function, a function with
    bindings, or a dispatcher written in a body); None when it has no place another process names."""
    if isinstance(key, tuple) and key:
        key = key[0]
    if isinstance(key, types.FunctionType):
        return _Probe(key.__module__, key.__qualname__, key.__code__.co_firstlineno)
    if isinstance(key, ast.AST):
        if module is None:
            found = _place_anywhere(key)
        else:
            found = pe._place_of(key, module)
        return None if found is None else _Probe(found.module, place=found)
    return None


def _place_anywhere(node: ast.AST) -> pe._Place | None:
    """The place of a node of some module read in this process (a dispatcher among the handlers
    being read, whose module the key does not name)."""
    for source in tuple(pe._MODULE_CACHE.values()):
        found = pe._definitions_place_of(source.definitions, node, source.module.__name__)
        if found is not None:
            return found
    return None


def _same_handler(intrinsic: object, key: object) -> bool:
    """Whether ``key`` is the handler whose clause a frame reads (``_Frame.intrinsic``)."""
    if intrinsic is None:
        return False
    first = intrinsic[0] if isinstance(intrinsic, tuple) and intrinsic else intrinsic
    other = key[0] if isinstance(key, tuple) and key else key
    return first is other


class _Closures:
    """The bits of the modules each module depends on, transitively, over a graph: the strongly
    connected parts are found once (Tarjan) and each part's bits are its own and its successors'
    (a part is done after every part it reaches), so the reads of an answer share them."""

    def __init__(self, edges: Mapping[str, frozenset[str]], index: Mapping[str, int]) -> None:
        self._edges = edges
        self._index = index
        self._bits: dict[str, int] = {}
        order: dict[str, int] = {}
        low: dict[str, int] = {}
        self._mut_stack: list[str] = []
        self._mut_held: set[str] = set()
        stack, held = self._mut_stack, self._mut_held
        for root in edges:
            if root in order:
                continue
            order[root] = low[root] = len(order)
            stack.append(root)
            held.add(root)
            work = [(root, iter(edges.get(root, ())))]
            while work:  # noqa: DOEFF012 - Tarjan's walk over the module graph, without recursion
                node, successors = work[-1]
                deeper = next((found for found in successors if found not in order or found in held), None)
                if deeper is not None:
                    if deeper in order:
                        low[node] = min(low[node], order[deeper])
                        continue
                    order[deeper] = low[deeper] = len(order)
                    stack.append(deeper)
                    held.add(deeper)
                    work.append((deeper, iter(edges.get(deeper, ()))))
                    continue
                work.pop()
                if work:
                    parent = work[-1][0]
                    low[parent] = min(low[parent], low[node])
                if low[node] == order[node]:
                    self._close(node)

    def _close(self, root: str) -> None:
        """Give the part rooted at ``root`` (the top of the stack down to it) its bits."""
        members: list[str] = []
        while True:  # noqa: DOEFF012 - popping one strongly connected part
            member = self._mut_stack.pop()
            self._mut_held.discard(member)
            members.append(member)
            if member == root:
                break
        part = frozenset(members)
        bits = 0
        for member in members:
            bits |= self._own(member)
            for found in self._edges.get(member, ()):
                if found not in part:
                    bits |= self._bits.get(found, self._own(found))
        for member in members:
            self._bits[member] = bits

    def _own(self, name: str) -> int:
        """The bit of one module (none for a module without a file in the table)."""
        at = self._index.get(name)
        return 0 if at is None else 1 << at

    def bits(self, seeds: frozenset[str]) -> int:
        """The bits of ``seeds`` and every module they reach."""
        bits = 0
        for seed in seeds:
            bits |= self._bits.get(seed, self._own(seed))
        return bits
