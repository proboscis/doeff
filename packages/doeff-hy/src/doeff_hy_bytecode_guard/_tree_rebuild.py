"""Rebuild the tree after a macro expansion in one walk (a workaround on the doeff side -- Hy itself is not changed, ADR-DOE-HY-008 R1, R2).

After a macro returns, Hy 1.3.1's ``hy.macros.macroexpand`` calls ``replace_hy_obj(result, call)``, which runs
``Sequence.replace(call, recursive=True)``. That method rebuilds each child with ``replace_hy_obj``, that is ``as_model(child)``
(a full copy of the child's subtree) followed by ``child.replace(call)`` (which again rebuilds every grandchild the same way).
Each node is therefore copied once per level above it -- the work is the size of the tree times its depth. Upstream Hy's
main has the same code. In the cold preparation of a root (every Hy module compiled from an empty store) this rebuild took most of the expansion CPU.

:func:`install` replaces ``hy.models.Sequence.replace`` with :func:`one_walk_replace`, which makes the same copy in one walk:
every sequence node of the answer is a new node of the same type with the same extra fields, its positions are its own and,
where it has none, the call's (``Object.replace`` -- what ``_positions.hy``'s locate-synthesized relies on: only children
without a position take the call's), and leaf models are the same objects with the call's position filled in where missing.

What goes to Hy's own code (the answer is unchanged by definition there):

- ``recursive=False`` -- the original only fills positions (``Object.replace``); so does this one.
- A node whose type overrides ``replace`` (``FComponent``) -- its ``replace`` calls ``super().replace``, throws the copy away and
  returns itself, so the original ``Sequence.replace`` is called for it (its children come back here through ``replace_hy_obj``).
- Children that are not one of the sequence types Hy 1.3.1 copies with a same-type wrapper (raw Python values such as lists and
  ints, ``FComponent``, sequence subclasses defined outside Hy) -- ``as_model(child).replace(call)``, exactly as the original.

It also replaces two names in ``hy.macros`` that ``macroexpand`` calls around each macro (only the names in that module --
``hy.models.as_model`` itself, the reader and ``hy.as-model`` in user code keep Hy's own function):

- ``as_model`` on each argument of a macro call (:func:`macro_argument`): an argument that is already a model tree is copied by
  Hy before the macro sees it -- once per enclosing macro call, so a deep tree is copied once per level again.
- ``replace_hy_obj`` on the expansion (:func:`expansion_result`): Hy copies the answer with ``as_model`` and then once more with
  ``replace`` (the one walk above).

Both skip the ``as_model`` copy only when the tree is the copy itself (:func:`_only_models`): every sequence node is of a walked type
(not a subclass) with no instance field but its positions, every other node is a leaf model of those types, and no node is marked by an
``as_model`` in progress (such a tree cannot contain itself -- :func:`_only_models`). Then ``as_model`` would answer an equal tree with the same leaves, the same types and the
same positions -- the only difference is that the sequence nodes are new objects. Anything else (raw Python values, ``FComponent``,
subclasses defined outside Hy, a node carrying other fields, a node an ``as_model`` in progress has marked) goes to Hy's own function, so its answer and its errors
are unchanged.

It is only installed when the running Hy is the version this was checked against (:data:`VERIFIED_HY_VERSION` -- the
version of doeff's uv.lock and doeff-hy's upper bound on Hy; packages/doeff-hy/tests/test_tree_rebuild.py checks the three agree).
With another Hy it leaves Hy's code in place and says why once with a :class:`HyTreeRebuildWarning`.

The entry points are those of the bytecode guard (the startup .pth, ``import doeff_hy``, the pool children of the preparation
tool and every first read of Hy source -- :mod:`doeff_hy_bytecode_guard._loader_hooks`), so it is in place before the first
expansion whichever of them loads Hy. This module is loaded at startup, so it imports only ``sys``; Hy and warnings are read
when Hy is already loaded.
"""

import sys

TYPE_CHECKING = False  # do not load typing at startup -- type checkers read the branch on this name as true

if TYPE_CHECKING:
    from collections.abc import Callable
    from typing import Protocol

    from types import ModuleType

    from hy.models import Object, Sequence

    class Replace(Protocol):
        """The shape of ``Sequence.replace`` read from the class (the node is the first argument)."""

        def __call__(_, self: Sequence, other: Object, recursive: bool = True) -> Sequence: ...  # noqa: N805  # pyright: ignore[reportSelfClsParameterName] -- named as the method it stands for

#: The Hy version whose ``hy/models.py`` this one-walk copy was checked against (the one place this version is written here --
#: the check reads doeff's uv.lock and doeff-hy's upper bound and names this constant when Hy is raised).
VERIFIED_HY_VERSION = "1.3.1"

#: Names of the Hy 1.3.1 sequence types whose ``as_model`` wrapper builds a node of the same type from ``as_model`` of each child
#: and keeps the extra fields (``recwrap(T)`` -- and FString's wrapper, which passes brackets and is_tstring), and which inherit
#: ``Sequence.replace``. For a child of these types the original's ``as_model(child).replace(call)`` is the same copy as the one walk.
_WALKED_NAMES = ("Expression", "List", "Set", "Tuple", "Dict", "FString")

#: Names of the Hy 1.3.1 leaf models that ``as_model`` returns as is (no wrapper is keyed by their type) and whose ``replace`` is
#: ``Object.replace`` -- for them ``as_model(child).replace(call)`` is ``Object.replace(child, call)``.
_LEAF_NAMES = ("Symbol", "Keyword", "String", "Bytes", "Integer", "Float", "Complex")


class _Hy:
    """What the walk reads from hy.models, taken once at install (so the walk does no module lookups per node)."""

    def __init__(self, models: "ModuleType") -> None:
        """Read the types, the copy functions and the ``recwrap`` marks the walk uses from the loaded ``hy.models`` module."""
        self.object_type = models.Object
        self.sequence_type = models.Sequence
        self.object_replace = models.Object.replace
        self.as_model = models.as_model
        self.wrapper_error = models.HyWrapperError
        self.seen: set[int] = vars(models)["_seen"]  # pyright: ignore[reportUnknownMemberType] -- the set of ids recwrap marks while converting
        self.walked = self._kinds(models, _WALKED_NAMES)
        self.leaves = self._kinds(models, _LEAF_NAMES)

    @staticmethod
    def _kinds(models: "ModuleType", wanted: tuple[str, ...]) -> frozenset[type]:
        """The model types of Hy's ``hy.models`` namespace called ``wanted``."""
        kinds = [vars(models)[name] for name in wanted]
        assert all(isinstance(kind, type) for kind in kinds)
        return frozenset(kind for kind in kinds if isinstance(kind, type))


#: ``_extra_kwargs`` per sequence type (the constructor keywords Hy passes on from the node being copied).
_extra_cache: dict[type, tuple[str, ...]] = {}

#: Set by the first :func:`install` with the verified Hy.
_hy: list[_Hy] = []

#: The instance fields ``as_model`` copies onto a new sequence node (``Object.properties`` -- the positions).
_POSITION_FIELDS = frozenset(("_start_line", "_end_line", "_start_column", "_end_column"))

#: Hy's own ``as_model`` and ``replace_hy_obj`` as bound in ``hy.macros`` while the skips are in place (set by :func:`_put_in_place`, emptied by :func:`uninstall`).
_original_macro_names: dict[str, object] = {}

#: Hy's own ``Sequence.replace`` while the one walk is installed (set by :func:`_put_in_place`, emptied by :func:`uninstall`).
_original: list["Replace"] = []


class HyTreeRebuildWarning(RuntimeWarning):
    """The one-walk rebuild was not installed (the running Hy is not the version it was checked against) -- expansion uses Hy's own, slower rebuild."""


class _Unsettled:
    """No install has decided yet -- the next automatic entry with Hy loaded installs the workaround."""

    __slots__ = ()


class _AwaitingMacroSkips:
    """The one walk is in place but ``hy.macros`` was still running its imports, so its two names are not replaced yet -- the next automatic
    entry replaces them."""

    __slots__ = ()


class _Settled:
    """Decided: the whole workaround is in place, Hy's code was kept with a warning, or :func:`uninstall` put Hy's code back -- the automatic
    entry returns at once."""

    __slots__ = ()


#: Where the automatic entry stands in installing the workaround (one closed sum -- :data:`_ON_HY_LOADED` dispatches on it).
_InstallState = _Unsettled | _AwaitingMacroSkips | _Settled

_UNSETTLED = _Unsettled()
_AWAITING_MACRO_SKIPS = _AwaitingMacroSkips()
_SETTLED = _Settled()

#: The current install state (one cell, set only by :func:`install`, the awaiting step and :func:`uninstall`).
_state: list[_InstallState] = [_UNSETTLED]


def install_if_hy_loaded() -> None:
    """Move the install state one step once Hy's models are loaded (called by every entry of the bytecode guard): install the workaround if
    nothing has decided yet, replace the ``hy.macros`` names if the first install came while that module was still loading, else return."""
    if "hy.models" not in sys.modules:
        return
    _ON_HY_LOADED[type(_state[0])]()


def install() -> bool:
    """Put the tree-rebuild workaround in place -- :func:`one_walk_replace` as ``hy.models.Sequence.replace`` and the ``hy.macros`` copy skips
    (:func:`macro_argument`, :func:`expansion_result`) -- only once however often it is called; True when the one walk is in place.
    With a Hy other than :data:`VERIFIED_HY_VERSION`, Hy's code stays and a :class:`HyTreeRebuildWarning` names both versions."""
    if installed():
        _skip_macro_copies()  # an earlier install may have come while hy.macros was still loading its imports
        in_place = True
    else:
        in_place = _put_in_place()
    _state[0] = _state_after_install()
    return in_place


def _replace_the_awaited_macro_names() -> None:
    """The awaiting step: replace the ``hy.macros`` names the first install could not (while the one walk is still in place), then settle
    once they are in place."""
    if installed():
        _skip_macro_copies()
    _state[0] = _state_after_install()


def _stay_settled() -> None:
    """The settled step: nothing to do."""


#: The step of :func:`install_if_hy_loaded` for each install state.
_ON_HY_LOADED: "dict[type[_InstallState], Callable[[], None]]" = {
    _Unsettled: install,
    _AwaitingMacroSkips: _replace_the_awaited_macro_names,
    _Settled: _stay_settled,
}


def _state_after_install() -> _InstallState:
    """Awaiting while the one walk is in place without the ``hy.macros`` skips, else settled."""
    return _AWAITING_MACRO_SKIPS if installed() and not macro_copies_skipped() else _SETTLED


def _put_in_place() -> bool:
    """Apply the tree-rebuild workaround -- the one walk as ``Sequence.replace`` and the ``hy.macros`` copy skips (left to the next entry
    while ``hy.macros`` is still loading) -- or, with a Hy other than the verified one, warn and answer False."""
    import hy.models

    running = hy.__version__  # set on the first line of hy/__init__.py (readable even while Hy is still loading its core)
    if running != VERIFIED_HY_VERSION:
        _warn_unverified(running)
        return False
    if not _hy:
        _hy.append(_Hy(hy.models))
    _original[:] = [hy.models.Sequence.replace]
    hy.models.Sequence.replace = one_walk_replace
    _skip_macro_copies()
    return True


def _skip_macro_copies() -> None:
    """Put :func:`macro_argument` and :func:`expansion_result` in place of ``hy.macros``' ``as_model`` and ``replace_hy_obj``
    (imported here, not left to the order hy/__init__ loads its modules in)."""
    import hy.macros

    names = vars(hy.macros)
    if "replace_hy_obj" not in names:  # hy.macros is still running its own imports (a first read from inside Hy's loading) -- the next entry puts them
        return
    for name, replacement in _MACRO_NAMES.items():
        current = names[name]
        if current is not replacement:
            _original_macro_names[name] = current
            setattr(hy.macros, name, replacement)


def _warn_unverified(running: str) -> None:
    """Say once that Hy's own rebuild stays, naming the running and the verified Hy."""
    import warnings

    warnings.warn(
        HyTreeRebuildWarning(
            f"doeff-hy left Hy's own tree rebuild after macro expansion in place (slower): the running Hy is {running}, "
            f"and the one-walk rebuild was checked against Hy {VERIFIED_HY_VERSION} "
            "(doeff_hy_bytecode_guard._tree_rebuild.VERIFIED_HY_VERSION -- check it against the new hy/models.py and raise it with uv.lock)"
        ),
        stacklevel=3,
    )


def uninstall() -> None:
    """Take the whole tree-rebuild workaround out -- Hy's own ``Sequence.replace`` and the ``hy.macros`` names :func:`install` replaced
    go back -- and settle (the automatic entry does not install it again in this process; :func:`install` does)."""
    if not installed():
        return
    _restore_replace()
    _restore_macro_copies()
    _state[0] = _SETTLED


def _restore_replace() -> None:
    """Put Hy's own ``Sequence.replace`` back on the class."""
    import hy.models

    hy.models.Sequence.replace = original_replace()
    _original.clear()


def _restore_macro_copies() -> None:
    """Put the ``hy.macros`` names :func:`_skip_macro_copies` replaced back to Hy's own."""
    macros = sys.modules.get("hy.macros")
    if macros is not None:
        for name, original in _original_macro_names.items():
            setattr(macros, name, original)
    _original_macro_names.clear()


def macro_copies_skipped() -> bool:
    """Whether ``hy.macros``' ``as_model`` and ``replace_hy_obj`` are :func:`macro_argument` and :func:`expansion_result` in this process."""
    macros = sys.modules.get("hy.macros")
    return macros is not None and all(vars(macros).get(name) is replacement for name, replacement in _MACRO_NAMES.items())


def installed() -> bool:
    """Whether the one walk is in place in this process."""
    models = sys.modules.get("hy.models")
    return models is not None and vars(vars(models)["Sequence"]).get("replace") is one_walk_replace


def original_replace() -> "Replace":
    """Hy's own ``Sequence.replace`` (the one in place when the one walk is not)."""
    if _original:
        return _original[0]
    import hy.models

    return hy.models.Sequence.replace


def one_walk_replace(self: "Sequence", other: "Object", recursive: bool = True) -> "Sequence":
    """In place of ``hy.models.Sequence.replace`` -- the same answer, made in one walk (module docstring)."""
    return _BY_RECURSIVE[bool(recursive)](self, other)


def _fill_positions(node: "Sequence", other: "Object") -> "Sequence":
    """``recursive=False``: only fill node's missing positions from other (in place) and answer node."""
    _hy[0].object_replace(node, other)
    return node


def _walk(node: "Sequence", other: "Object") -> "Sequence":
    """``recursive=True``: the copy of node made in one walk."""
    if type(node).replace is not one_walk_replace:
        # A type that overrides replace (FComponent) reaches here through super() -- Hy's code (it throws the copy away).
        return original_replace()(node, other, True)
    return _copy(_hy[0], node, other)


_BY_RECURSIVE = {False: _fill_positions, True: _walk}


def _copy(hy_models: _Hy, node: "Sequence", other: "Object") -> "Sequence":
    """A new node of node's type and extra fields whose children are walked once, with node's positions and, where node has none, other's."""
    kind = type(node)
    extra_names = _extra_cache.get(kind)
    if extra_names is None:
        extra_names = _extra_cache[kind] = _extra_names(kind)
    new = kind(
        [_child(hy_models, child, other) for child in node],
        **{name: getattr(node, name) for name in extra_names},
    )
    hy_models.object_replace(new, node)
    hy_models.object_replace(new, other)
    return new


def _extra_names(kind: type) -> tuple[str, ...]:
    """The ``_extra_kwargs`` a sequence type inherits (the constructor keywords Hy passes from the node being copied)."""
    for base in kind.__mro__:
        names: object = vars(base).get("_extra_kwargs")
        if isinstance(names, tuple):
            return tuple(str(name) for name in names)  # pyright: ignore[reportUnknownVariableType, reportUnknownArgumentType] -- Hy's tuple of names
    return ()


def _child(hy_models: _Hy, child: object, other: "Object") -> object:
    """What Hy's ``replace_hy_obj(child, other)`` answers for a child of a sequence being copied."""
    kind = type(child)
    if kind in hy_models.leaves and isinstance(child, hy_models.object_type):
        return hy_models.object_replace(child, other)
    if kind in hy_models.walked and isinstance(child, hy_models.sequence_type):
        # as_model would copy this node, marking it while it converts (so a raw list inside that contains it is reported the same way).
        if id(child) in hy_models.seen:
            raise hy_models.wrapper_error(f"Self-referential structure detected in {child!r}")
        hy_models.seen.add(id(child))
        try:
            return _copy(hy_models, child, other)
        finally:
            hy_models.seen.remove(id(child))
    return hy_models.as_model(child).replace(other)


def _only_models(hy_models: _Hy, node: object) -> bool:
    """Whether ``as_model(node)`` would answer a tree equal to node itself (module docstring) -- walked once, building nothing.

    A tree of walked sequences and leaves cannot contain itself: a sequence is a tuple, built from children that exist before it, so a
    cycle needs a mutable raw value (a list) on it, and a raw value sends the whole tree to Hy's ``as_model``, which reports the cycle."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    if kind not in hy_models.walked or not _POSITION_FIELDS.issuperset(vars(node)):
        return False
    if id(node) in hy_models.seen:
        return False  # an as_model in progress is converting it (it is inside a raw value being converted) -- Hy's as_model reports it
    for child in node:  # pyright: ignore[reportGeneralTypeIssues] -- a walked type is a Sequence (a tuple)
        if not _only_models(hy_models, child):
            return False
    return True


def macro_argument(x: object) -> "Object":
    """In place of ``hy.macros.as_model`` (each argument of a macro call): the argument itself when it is already the tree ``as_model``
    would build, else Hy's ``as_model``."""
    hy_models = _hy[0]
    if _only_models(hy_models, x):
        return x  # pyright: ignore[reportReturnType] -- _only_models answered True: x is a model
    return hy_models.as_model(x)


def expansion_result(obj: object, other: "Object") -> "Object":
    """In place of ``hy.macros.replace_hy_obj`` (the expansion of a macro): ``obj.replace(other)`` without the ``as_model`` copy first when
    obj is already the tree ``as_model`` would build (the replace is the one walk, which builds a new tree), else Hy's ``replace_hy_obj``."""
    hy_models = _hy[0]
    if _only_models(hy_models, obj):
        return obj.replace(other)  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType, reportUnknownVariableType] -- a model
    return _original_macro_names["replace_hy_obj"](obj, other)  # pyright: ignore[reportCallIssue, reportUnknownVariableType]


_MACRO_NAMES = {"as_model": macro_argument, "replace_hy_obj": expansion_result}
