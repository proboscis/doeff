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

It is only installed when the running Hy is the version this was checked against (:data:`VERIFIED_HY_VERSION` -- the
version of doeff's uv.lock and doeff-hy's upper bound on Hy; packages/doeff-hy/tests/test_tree_rebuild.py checks the three agree).
With another Hy it leaves Hy's code in place and says why once with a :class:`HyTreeRebuildWarning`.

The entry points are those of the bytecode guard (the startup .pth, ``import doeff_hy``, the pool children of the preparation
tool and every first read of Hy source -- :mod:`doeff_hy_bytecode_guard._loader_hooks`), so it is in place before the first
expansion whichever of them loads Hy. This module is loaded at startup, so it imports only ``sys``; Hy and warnings are read
when Hy is already loaded.
"""

import sys
from collections.abc import Mapping

TYPE_CHECKING = False  # do not load typing at startup -- type checkers read the branch on this name as true

if TYPE_CHECKING:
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

    #: Hy's own ``Sequence.replace`` while the one walk is installed (set by :func:`_put_in_place`, cleared by :func:`uninstall`).
    original: "Replace | None" = None

    def __init__(self, models: "ModuleType") -> None:
        """Read the types, the copy functions and the ``recwrap`` marks the walk uses from the loaded ``hy.models`` module."""
        names = vars(models)
        self.object_type = models.Object
        self.sequence_type = models.Sequence
        self.object_replace = models.Object.replace
        self.as_model = models.as_model
        self.wrapper_error = models.HyWrapperError
        self.seen: set[int] = names["_seen"]  # pyright: ignore[reportUnknownMemberType] -- the set of ids recwrap marks while converting
        self.walked = self._kinds(names, _WALKED_NAMES)
        self.leaves = self._kinds(names, _LEAF_NAMES)

    @staticmethod
    def _kinds(names: Mapping[str, object], wanted: tuple[str, ...]) -> frozenset[type]:
        """The model types of Hy's ``hy.models`` namespace called ``wanted``."""
        kinds = [names[name] for name in wanted]
        assert all(isinstance(kind, type) for kind in kinds)
        return frozenset(kind for kind in kinds if isinstance(kind, type))


#: ``_extra_kwargs`` per sequence type (the constructor keywords Hy passes on from the node being copied).
_extra_cache: dict[type, tuple[str, ...]] = {}

#: The automatic entry (:func:`install_if_hy_loaded`) has decided (installed, or left Hy's code with a warning) -- later calls return at once.
_settled: list[bool] = [False]

#: Set by the first :func:`install` with the verified Hy. ``original`` is Hy's ``Sequence.replace`` while the one walk is installed.
_hy: list[_Hy] = []


class HyTreeRebuildWarning(RuntimeWarning):
    """The one-walk rebuild was not installed (the running Hy is not the version it was checked against) -- expansion uses Hy's own, slower rebuild."""


def install_if_hy_loaded() -> None:
    """Install the one walk once Hy's models are loaded (called by every entry of the bytecode guard -- does nothing before Hy is loaded,
    and nothing after the first decision)."""
    if _settled[0] or "hy.models" not in sys.modules:
        return
    install()


def install() -> bool:
    """Replace ``hy.models.Sequence.replace`` with :func:`one_walk_replace` (only once however often it is called) -- True when it is in place.
    With a Hy other than :data:`VERIFIED_HY_VERSION`, Hy's code stays and a :class:`HyTreeRebuildWarning` names both versions."""
    _settled[0] = True
    return installed() or _put_in_place()


def _put_in_place() -> bool:
    """Put the one walk in place when the running Hy is the verified one; otherwise leave Hy's code and warn."""
    import hy.models

    running = hy.__version__  # set on the first line of hy/__init__.py (readable even while Hy is still loading its core)
    if running != VERIFIED_HY_VERSION:
        _warn_unverified(running)
        return False
    if not _hy:
        _hy.append(_Hy(hy.models))
    _hy[0].original = hy.models.Sequence.replace
    hy.models.Sequence.replace = one_walk_replace
    return True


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
    """Put Hy's ``Sequence.replace`` back (the automatic entry does not install it again in this process; :func:`install` does)."""
    if not installed():
        return
    import hy.models

    hy.models.Sequence.replace = original_replace()
    _hy[0].original = None


def installed() -> bool:
    """Whether the one walk is in place in this process."""
    models = sys.modules.get("hy.models")
    return models is not None and vars(vars(models)["Sequence"]).get("replace") is one_walk_replace


def original_replace() -> "Replace":
    """Hy's own ``Sequence.replace`` (the one in place when the one walk is not)."""
    held = _hy[0].original if _hy else None
    if held is not None:
        return held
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
