"""Copy each atom ``HyASTCompiler.compile_atom`` compiles without going through ``copy.copy``'s generic lookup (a workaround on the doeff side --
Hy itself is not changed, ADR-DOE-HY-008 R1, R2).

Hy 1.3.1's ``compile_atom`` copies every atom with ``copy.copy`` before compiling it (the compilers may change the copy). For a model of
the walked and leaf types of :mod:`doeff_hy_bytecode_guard._tree_rebuild` (13 types) ``copy.copy`` finds no ``__copy__`` and no
``copyreg.dispatch_table`` entry, calls the default ``object.__reduce_ex__(4)`` and rebuilds through ``copyreg.__newobj__``: it calls
``cls.__new__(cls, *x.__getnewargs__())`` (no arguments for a type without ``__getnewargs__`` -- ``Keyword``) and, when the instance
dict is not empty, ``new.__dict__.update(x.__dict__)``. :func:`compile_atom` does those two steps directly for a type checked to take that
path (:func:`_reason_not_direct` -- the check runs once for the 13 types, at the first compile after install), so the copy is the same object
of the same type with the same fields. Any other type, and a checked type that fails the check, goes to ``copy.copy`` -- a failing walked
or leaf type is named once with a :class:`~doeff_hy_bytecode_guard._tree_rebuild.HyTreeRebuildWarning` (the copy is right, only slower).

The copy itself stays: compiling may change the atom (Hy's comment on ``compile_atom``).

It also bounds :mod:`doeff_hy_bytecode_guard._certified_trees`'s table to one module: when the outermost ``compile_atom`` returns (the end of
``hy_compile``'s compile of one module -- a compile a macro starts inside it, such as ``hy.eval``, is not outermost), the table is emptied.

This module is loaded at startup with :mod:`doeff_hy_bytecode_guard._tree_rebuild`, so it imports nothing more there; ``copy``, ``copyreg``
and Hy are read at the first compile.
"""

from doeff_hy_bytecode_guard import _certified_trees as certified_trees

TYPE_CHECKING = False  # do not load typing at startup -- type checkers read the branch on this name as true

if TYPE_CHECKING:
    from collections.abc import Callable

#: The way to copy each atom type seen so far (:func:`_direct_copy`, :func:`_copied`, or ``copy.copy``).
_ways: "dict[type, Callable[[object], object]]" = {}

#: Hy's ``hy.compiler.Result`` and ``hy.compiler._model_compilers``, read at the first compile.
_compiler: "list[tuple[Callable[[], object], dict[type, Callable[..., object]]]]" = []

#: How many ``compile_atom`` calls are running (the table is emptied when the outermost returns).
_depth = [0]


def compile_atom(self: object, atom: object) -> object:
    """In place of ``hy.compiler.HyASTCompiler.compile_atom``: the atom copied as ``copy.copy`` copies it, then compiled as Hy does."""
    kind = type(atom)
    way = _ways.get(kind)
    if way is None:
        way = _way_for(kind)
    depth = _depth
    depth[0] += 1
    try:
        copied = way(atom)
        result, model_compilers = _compiler[0]
        return result() + model_compilers[type(copied)](self, copied)  # pyright: ignore[reportOperatorIssue] -- Hy's Result supports +
    finally:
        depth[0] -= 1
        if not depth[0]:
            certified_trees.clear()


def _direct_copy(atom: object) -> object:
    """What ``copy.copy`` answers for an atom of a checked type with ``__getnewargs__``: ``cls.__new__(cls, *args)``, then the instance dict."""
    kind = type(atom)
    new = kind.__new__(kind, *atom.__getnewargs__())  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType] -- checked to have it
    own = atom.__dict__
    if own:
        new.__dict__.update(own)
    return new


def _direct_copy_no_args(atom: object) -> object:
    """What ``copy.copy`` answers for an atom of a checked type without ``__getnewargs__`` (``Keyword``): ``cls.__new__(cls)``, then the dict."""
    kind = type(atom)
    new = kind.__new__(kind)
    own = atom.__dict__
    if own:
        new.__dict__.update(own)
    return new


def _counted(way: "Callable[[object], object]", name: str) -> "Callable[[object], object]":
    """way counting its calls under name (the shadow check of :mod:`doeff_hy_bytecode_guard._certified_trees`)."""

    def counted(atom: object) -> object:
        certified_trees.count(name)
        return way(atom)

    return counted


def _way_for(kind: type) -> "Callable[[object], object]":
    """The way to copy an atom of kind: at the first call, check the 13 model types and read Hy's compiler names; any type not checked direct
    copies with ``copy.copy``."""
    import copy

    if not _compiler:
        _check_model_types()
    way = _ways.get(kind)
    if way is None:
        way = _ways[kind] = _counted(copy.copy, "atom_copy.other") if certified_trees.CHECK_FILE else copy.copy
    return way


def _check_model_types() -> None:
    """Read Hy's compiler names and set the way of each walked and leaf type, warning once for the ones that fail the check."""
    from hy import compiler

    from doeff_hy_bytecode_guard import _tree_rebuild as tree_rebuild

    hy_models = tree_rebuild._hy[0]  # pyright: ignore[reportPrivateUsage] -- install read hy.models before compile_atom was put in place
    kinds = sorted(hy_models.walked | hy_models.leaves, key=lambda kind: kind.__name__)
    reasons = {kind: _reason_not_direct(kind) for kind in kinds}
    _ways.update({kind: _checked_way(kind, reason) for kind, reason in reasons.items()})
    _compiler[:] = [(compiler.Result, compiler._model_compilers)]  # pyright: ignore[reportPrivateUsage] -- what Hy's compile_atom reads
    failing = [f"{kind.__name__}: {reason}" for kind, reason in reasons.items() if reason]
    if failing:
        _warn_copy_kept(failing)


def _checked_way(kind: type, reason: str) -> "Callable[[object], object]":
    """The way of a walked or leaf type: the direct copy when the check found no reason against it, else ``copy.copy`` (counted under the
    shadow check)."""
    import copy

    if reason:
        way, name = copy.copy, "atom_copy.fallback"
    elif getattr(kind, "__getnewargs__", None) is not None:
        way, name = _direct_copy, "atom_copy.direct"
    else:
        way, name = _direct_copy_no_args, "atom_copy.direct"
    return _counted(way, name) if certified_trees.CHECK_FILE else way


def _builtin_getnewargs() -> frozenset[object]:
    """The ``__getnewargs__`` methods of tuple, str, bytes, int, float and complex (what the default reduce calls for a model built on them)."""
    return frozenset(base.__getnewargs__ for base in (tuple, str, bytes, int, float, complex))


def _reason_not_direct(kind: type) -> str:
    """Why ``copy.copy`` of an instance of kind would not take the default reduce path :func:`_direct_copy` repeats ('' when it would)."""
    import copy
    import copyreg

    if kind in getattr(copy, "_copy_atomic_types", ()) or kind in getattr(copy, "_copy_builtin_containers", ()) or issubclass(kind, type):
        return "copy.copy answers it by its type"
    if getattr(kind, "__copy__", None) is not None:
        return "it has __copy__"
    if kind in copyreg.dispatch_table:
        return "copyreg.dispatch_table has it"
    plain = (
        ("__reduce_ex__", object.__reduce_ex__),
        ("__reduce__", object.__reduce__),
        ("__getstate__", object.__getstate__),
    )
    for name, default in plain:
        if getattr(kind, name, None) is not default:
            return f"its {name} is not object's"
    if getattr(kind, "__setstate__", None) is not None:
        return "it has __setstate__"
    if getattr(kind, "__getnewargs_ex__", None) is not None:
        return "it has __getnewargs_ex__"
    getnewargs = getattr(kind, "__getnewargs__", None)
    if getnewargs is not None and getnewargs not in _builtin_getnewargs():
        return "its __getnewargs__ is not a builtin base's"
    if copyreg._slotnames(kind):  # pyright: ignore[reportPrivateUsage, reportAttributeAccessIssue] -- what the default reduce reads
        return "it has __slots__"
    if "__dict__" not in dir(kind):
        return "it has no instance dict"
    return ""


def _warn_copy_kept(failing: list[str]) -> None:
    """Say once which model types keep ``copy.copy`` in ``compile_atom`` and why."""
    import warnings

    from doeff_hy_bytecode_guard._tree_rebuild import HyTreeRebuildWarning

    warnings.warn(
        HyTreeRebuildWarning(
            "doeff-hy left copy.copy in place for some atoms compile_atom copies (slower): "
            + "; ".join(failing)
            + " (doeff_hy_bytecode_guard._atom_copy -- check the type against copy.copy's default reduce path)"
        ),
        stacklevel=3,
    )


def reset() -> None:
    """Forget the ways and Hy's compiler names (uninstall -- the next install checks the types again)."""
    _ways.clear()
    _compiler.clear()
    _depth[0] = 0
