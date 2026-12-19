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
or ``FComponent`` (not a subclass) with no instance field but its positions and the constructor fields Hy's wrapper carries over
(:data:`_COPIED_FIELDS` -- FString's brackets and is_tstring, FComponent's conversion, expression and is_tstring), every other node is a
leaf model of those types, and no node is marked by an ``as_model`` in progress (such a tree cannot contain itself -- :func:`_only_models`).
Then ``as_model`` would answer an equal tree with the same leaves, the same types, the same fields and the same positions -- the only
difference is that the sequence nodes are new objects. Anything else (raw Python values, subclasses defined outside Hy, a node carrying
other fields, a node an ``as_model`` in progress has marked -- and for the expansion, an ``FComponent`` at the top, whose ``replace``
answers itself, not a copy) goes to Hy's own function, so its answer and its errors are unchanged.

And it replaces ``hy.reader.hy_reader.HyReader.fill_pos`` (:func:`form_positions`): the reader sets the positions of each form it has
read and then calls ``model.replace(model)``, which copies the whole form -- once per enclosing form, so a deep form is copied once per
level again. The copy keeps each sequence node's positions, fills the missing positions of leaves in place (they are not copied), and
drops the ``reader`` field the reader put on each inner form it returned. When every inner sequence node already has all four
positions (:func:`_read_form`), the reader keeps the form itself: the leaves are filled in place as before and the ``reader`` field
is taken off the inner nodes, which leaves the same tree as the copy (:func:`_settle_read_form`). Anything else (a raw value or a
foreign type from a reader macro, an inner node without a position, other fields, an ``FString`` or ``FComponent`` form -- whose
``replace`` passes fields to its components) goes to Hy's own ``fill_pos``.

And it replaces ``hy.models.Symbol.__new__`` (:func:`symbol_from_text`): ``Symbol(text)`` checks the text by reading it again with the
reader's ``as_identifier`` -- on every call, and the compiler calls it for each symbol it compiles (``compile_atom``'s ``copy.copy`` builds
the copy through ``Symbol.__new__``, and ``compile_symbol`` builds ``Symbol("...")`` to compare). ``as_identifier`` reads only the text (no
reader is passed), and for a legal symbol it answers a new plain ``Symbol`` of the same text. A text it has answered so for once in this
process (:data:`_legal_symbol_texts`) builds that new ``Symbol`` directly; any other text, ``from_parser`` aside, and a subclass go to Hy's
own ``__new__``, so their answers and errors are unchanged.

And it replaces ``hy.compiler.HyASTCompiler.compile_atom`` (:func:`doeff_hy_bytecode_guard._atom_copy.compile_atom`): the atom is copied by the
two steps ``copy.copy`` takes for the walked and leaf types, without its generic lookup; other types keep ``copy.copy``.

The walk of :func:`_only_models`, the positions the copy fills (``fill_missing`` -- ``Object.replace`` read from the node's dict) and the table of
subtrees already answered in this module's expansion are in :mod:`doeff_hy_bytecode_guard._certified_trees`.

It is only installed when the running Hy is the version this was checked against (:data:`VERIFIED_HY_VERSION` -- the
version of doeff's uv.lock and doeff-hy's upper bound on Hy; packages/doeff-hy/tests/test_tree_rebuild.py checks the three agree).
With another Hy it leaves Hy's code in place and says why once with a :class:`HyTreeRebuildWarning`.

The entry points are those of the bytecode guard (the startup .pth, ``import doeff_hy``, the pool children of the preparation
tool and every first read of Hy source -- :mod:`doeff_hy_bytecode_guard._loader_hooks`), so it is in place before the first
expansion whichever of them loads Hy. This module is loaded at startup, so it imports only ``sys`` (and the two modules above, which import only ``os``); Hy and warnings are read
when Hy is already loaded.
"""

import sys
from collections import namedtuple

from doeff_hy_bytecode_guard import _atom_copy as atom_copy
from doeff_hy_bytecode_guard import _certified_trees as certified_trees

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
        self.fcomponent: type = models.FComponent
        #: The instance fields as_model's copy of a node of each type carries over (positions and the wrapper's constructor fields).
        self.copied_fields = {
            kind: _POSITION_FIELDS | _COPIED_FIELDS.get(kind.__name__, frozenset()) for kind in (*self.walked, self.fcomponent)
        }
        #: The types of a read form the reader may keep instead of copying (FString and FComponent pass fields to their components).
        self.read_forms = frozenset(kind for kind in self.walked if kind.__name__ not in _COPIED_FIELDS)
        self.symbol_type: type = models.Symbol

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

#: The constructor fields Hy 1.3.1's ``as_model`` wrapper carries over to the copy, per type name (``FString``'s wrapper passes them, and
#: ``FComponent.replace(x, recursive=False)`` sets them back from the node being copied).
_COPIED_FIELDS = {
    "FString": frozenset(("brackets", "is_tstring")),
    "FComponent": frozenset(("conversion", "expression", "is_tstring")),
}

#: The field ``HyReader.parse_one_form`` puts on each form it returns (the copy of an enclosing form does not carry it).
_READER_FIELD = "reader"

#: The place of Hy's own ``Symbol.__new__`` (the key of :data:`_original_names`).
_SYMBOL_NEW = "hy.models.Symbol.__new__"

#: Texts Hy's ``Symbol.__new__`` has answered in this process with a new plain ``Symbol`` of the same text (no other text is added).
_legal_symbol_texts: set[str] = set()

#: At most this many texts are kept (a process compiles far fewer distinct symbols -- past it, texts go to Hy's own check).
_LEGAL_SYMBOL_TEXTS_LIMIT = 1 << 18

#: Hy's own functions as bound in their places while the skips are in place, by place name (set by :func:`_skip_copies`, emptied by
#: :func:`uninstall`).
_original_names: dict[str, object] = {}

#: Hy's own ``Sequence.replace`` while the one walk is installed (set by :func:`_put_in_place`, emptied by :func:`uninstall`).
_original: list["Replace"] = []


class HyTreeRebuildWarning(RuntimeWarning):
    """The one-walk rebuild was not installed (the running Hy is not the version it was checked against) -- expansion uses Hy's own, slower rebuild."""


class _Unsettled:
    """No install has decided yet -- the next automatic entry with Hy loaded installs the workaround."""

    __slots__ = ()


class _AwaitingCopySkips:
    """The one walk is in place but ``hy.macros`` or ``hy.reader.hy_reader`` was still running its imports, so the copy skips are not all in
    place yet -- the next automatic entry puts the rest."""

    __slots__ = ()


class _Settled:
    """Decided: the whole workaround is in place, Hy's code was kept with a warning, or :func:`uninstall` put Hy's code back -- the automatic
    entry returns at once."""

    __slots__ = ()


#: Where the automatic entry stands in installing the workaround (one closed sum -- :data:`_ON_HY_LOADED` dispatches on it).
_InstallState = _Unsettled | _AwaitingCopySkips | _Settled

_UNSETTLED = _Unsettled()
_AWAITING_COPY_SKIPS = _AwaitingCopySkips()
_SETTLED = _Settled()

#: The current install state (one cell, set from what :func:`_skip_copies` answers, on the warning and by :func:`uninstall`).
_state: list[_InstallState] = [_UNSETTLED]


def install_if_hy_loaded() -> None:
    """Move the install state one step once Hy's models are loaded (called by every entry of the bytecode guard): install the workaround if
    nothing has decided yet, put the copy skips the first install could not put (their module was still loading), else return."""
    if "hy.models" not in sys.modules:
        return
    step = _ON_HY_LOADED[type(_state[0])]
    step()


def install() -> bool:
    """Put the tree-rebuild workaround in place -- :func:`one_walk_replace` as ``hy.models.Sequence.replace`` and the copy skips
    (:func:`macro_argument`, :func:`expansion_result`, :func:`form_positions`, :func:`symbol_from_text`) -- only once however often it is called (True when the one
    walk is in place). With a Hy other than :data:`VERIFIED_HY_VERSION`, Hy's code stays and a :class:`HyTreeRebuildWarning` names both
    versions."""
    if installed():
        _state[0] = _skip_copies()  # an earlier install may have come while hy.macros or the reader was still loading its imports
        return True
    return _put_in_place()


def _put_the_awaited_skips() -> None:
    """The awaiting step: the copy skips the first install could not put are put while the one walk is still in place."""
    _state[0] = _skip_copies() if installed() else _SETTLED


def _stay_settled() -> None:
    """The settled step: nothing to do."""


#: The step of :func:`install_if_hy_loaded` for each install state.
_ON_HY_LOADED: "dict[type[_InstallState], Callable[[], None]]" = {
    _Unsettled: install,
    _AwaitingCopySkips: _put_the_awaited_skips,
    _Settled: _stay_settled,
}


def _put_in_place() -> bool:
    """Apply the tree-rebuild workaround -- the one walk as ``Sequence.replace`` and the copy skips (left to the next entry while their
    module is still loading) -- or, with a Hy other than the verified one, warn and answer False."""
    import hy.models

    running = hy.__version__  # set on the first line of hy/__init__.py (readable even while Hy is still loading its core)
    if running != VERIFIED_HY_VERSION:
        _warn_unverified(running)
        _state[0] = _SETTLED
        return False
    if not _hy:
        _hy.append(_Hy(hy.models))
    _original[:] = [hy.models.Sequence.replace]
    hy.models.Sequence.replace = one_walk_replace
    _state[0] = _skip_copies()
    return True


class _ModuleSkip(namedtuple("_ModuleSkipFields", ("module", "name", "replacement"))):
    """A copy skip for a name bound at module level, named by its module, its name and the replacement."""

    __slots__ = ()

    @property
    def key(self) -> str:
        """The dotted place, the key of :data:`_original_names`."""
        return f"{self.module}.{self.name}"

    def place(self) -> object:
        """The loaded module the name is bound in, or None while that module is still running its imports."""
        module = sys.modules.get(self.module)
        return module if module is not None and self.name in vars(module) else None


class _ClassSkip(namedtuple("_ClassSkipFields", ("module", "owner", "name", "replacement"))):
    """A copy skip for a name bound in a class, named by the class's module, the class, its name and the replacement."""

    __slots__ = ()

    @property
    def key(self) -> str:
        """The dotted place, the key of :data:`_original_names`."""
        return f"{self.module}.{self.owner}.{self.name}"

    def place(self) -> object:
        """The class the name is bound in, or None while its module is still running its imports."""
        module = sys.modules.get(self.module)
        holder = None if module is None else vars(module).get(self.owner)
        return holder if holder is not None and self.name in vars(holder) else None


#: One Hy function a copy skip stands in for (one closed sum: a name bound at module level or in a class).
_CopySkip = _ModuleSkip | _ClassSkip


def _skip_copies() -> _InstallState:
    """Put the copy skips in place of Hy's ``hy.macros.as_model``, ``hy.macros.replace_hy_obj``, ``HyReader.fill_pos`` and ``Symbol.__new__`` (their modules
    imported here, not left to the order hy/__init__ loads them in) -- answering the install state that leaves."""
    import hy.compiler  # noqa: F401 -- loads the module the compile_atom skip is bound in
    import hy.macros
    import hy.reader.hy_reader  # noqa: F401 -- loads the module the reader skip is bound in

    waiting = False
    for skip in _COPY_SKIPS:
        holder = skip.place()
        if holder is None:  # its module is still running its own imports (a first read from inside Hy's loading) -- the next entry puts it
            waiting = True
            continue
        current = vars(holder)[skip.name]
        if current is not skip.replacement:
            _original_names[skip.key] = current
            setattr(holder, skip.name, skip.replacement)
    return _AWAITING_COPY_SKIPS if waiting else _SETTLED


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
    """Take the whole tree-rebuild workaround out -- Hy's own ``Sequence.replace`` and the functions the copy skips stood in for go back --
    and settle (the automatic entry does not install it again in this process; :func:`install` does)."""
    if not installed():
        return
    _restore_replace()
    _restore_copy_skips()
    certified_trees.clear()
    atom_copy.reset()
    _state[0] = _SETTLED


def _restore_replace() -> None:
    """Put Hy's own ``Sequence.replace`` back on the class."""
    import hy.models

    hy.models.Sequence.replace = original_replace()
    _original.clear()


def _restore_copy_skips() -> None:
    """Put the functions :func:`_skip_copies` replaced back to Hy's own."""
    for skip in _COPY_SKIPS:
        original = _original_names.get(skip.key)
        holder = skip.place()
        if original is not None and holder is not None:
            setattr(holder, skip.name, original)
    _original_names.clear()


def copies_skipped() -> bool:
    """Whether all the copy skips (:func:`macro_argument`, :func:`expansion_result`, :func:`form_positions`, :func:`symbol_from_text`) are in place
    in this process."""
    for skip in _COPY_SKIPS:
        holder = skip.place()
        if holder is None or vars(holder)[skip.name] is not skip.replacement:
            return False
    return True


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
    return certified_trees.fill_missing(_hy[0], node, other)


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
    certified_trees.fill_missing(hy_models, new, node)
    return certified_trees.fill_missing(hy_models, new, other)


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
        return certified_trees.fill_missing(hy_models, child, other)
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
    cycle needs a mutable raw value (a list) on it, and a raw value sends the whole tree to Hy's ``as_model``, which reports the cycle. A node
    marked by an ``as_model`` in progress answers False (Hy's ``as_model`` reports it). Subtrees answered before in this module's expansion
    are not walked again (:mod:`doeff_hy_bytecode_guard._certified_trees`)."""
    return certified_trees.only_models(hy_models, node)


def macro_argument(x: object) -> "Object":
    """In place of ``hy.macros.as_model`` (each argument of a macro call): the argument itself when it is already the tree ``as_model``
    would build, else Hy's ``as_model``."""
    hy_models = _hy[0]
    if _only_models(hy_models, x):
        return x  # pyright: ignore[reportReturnType] -- _only_models answered True: x is a model
    return hy_models.as_model(x)


def expansion_result(obj: object, other: "Object") -> "Object":
    """In place of ``hy.macros.replace_hy_obj`` (the expansion of a macro): ``obj.replace(other)`` without the ``as_model`` copy first when
    obj is already the tree ``as_model`` would build (the replace is the one walk, which builds a new tree), else Hy's ``replace_hy_obj``.
    An ``FComponent`` at the top goes to Hy's (its ``replace`` answers itself, so only Hy's ``as_model`` makes the new node)."""
    hy_models = _hy[0]
    if type(obj) is not hy_models.fcomponent and _only_models(hy_models, obj):
        return obj.replace(other)  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType, reportUnknownVariableType] -- a model
    return _original_names["hy.macros.replace_hy_obj"](obj, other)  # pyright: ignore[reportCallIssue, reportUnknownVariableType]


def _read_form(hy_models: _Hy, form: "Sequence") -> bool:
    """Whether ``form.replace(form)`` inside the reader's ``fill_pos`` copies the form into the same tree that :func:`_settle_read_form`
    leaves in place (module docstring) -- walked once, building nothing. The form carries no field but those the copy carries over, and
    each child is read by :func:`_read_inner`."""
    fields = hy_models.copied_fields.get(type(form))
    if fields is None or not fields.issuperset(vars(form)) or id(form) in hy_models.seen:
        return False
    return all(_read_inner(hy_models, child) for child in form)


def _read_inner(hy_models: _Hy, node: object) -> bool:
    """Whether the copy in ``fill_pos`` rebuilds a node inside a read form as the node :func:`_settle_read_form` leaves in place.

    Leaves always are. A sequence node is when it has all four positions (the copy keeps them; the copy under an ``FComponent`` would not
    fill missing ones), carries no field but those the copy carries over or the reader's own, is not marked by an ``as_model`` in progress
    -- the same holding for every child."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None:
        return False
    own = vars(node)
    if not _POSITION_FIELDS.issubset(own) or not all(name in fields or name == _READER_FIELD for name in own):
        return False
    if id(node) in hy_models.seen:
        return False
    return all(_read_inner(hy_models, child) for child in node)  # pyright: ignore[reportGeneralTypeIssues] -- a walked type or FComponent is a Sequence (a tuple)


def _settle_read_form(hy_models: _Hy, node: "Sequence", form: "Object") -> None:
    """What the copy in ``fill_pos`` changes, done on the form itself: leaves take the form's positions where they have none (the copy
    does this in place too) and inner sequence nodes lose the ``reader`` field (the copy does not carry it)."""
    for child in node:
        if type(child) in hy_models.leaves:
            certified_trees.fill_missing(hy_models, child, form)
        else:
            vars(child).pop(_READER_FIELD, None)
            _settle_read_form(hy_models, child, form)  # pyright: ignore[reportArgumentType] -- _read_form answered True: a sequence


def form_positions(reader: object, model: "Object", start: tuple[int, int]) -> "Object":
    """In place of ``hy.reader.hy_reader.HyReader.fill_pos`` (each form the reader has read): set the form's positions as Hy does and keep
    the form itself when the copy ``model.replace(model)`` would only rebuild it (:func:`_read_form`), else Hy's ``fill_pos``."""
    hy_models = _hy[0]
    if type(model) in hy_models.read_forms and _read_form(hy_models, model):  # pyright: ignore[reportArgumentType] -- a read_forms type is a Sequence
        model.start_line, model.start_column = start
        model.end_line, model.end_column = reader.pos  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType] -- a HyReader
        _settle_read_form(hy_models, model, model)  # pyright: ignore[reportArgumentType] -- a read_forms type is a Sequence
        return model
    return _original_names["hy.reader.hy_reader.HyReader.fill_pos"](reader, model, start)  # pyright: ignore[reportCallIssue, reportUnknownVariableType]


def symbol_from_text(cls: type, s: object, *positional: bool, **named: bool) -> "Object":
    """In place of ``hy.models.Symbol.__new__`` (``Symbol(text)`` and the reader's ``Symbol(text, from_parser=True)``): the way to build it is picked once, by whether the reader builds it."""
    return _SYMBOL_WAYS[any(positional) or any(named.values())](cls, str(s), *positional, **named)


def _reader_symbol(cls: type, text: str, *positional: bool, **named: bool) -> "Object":
    """A ``Symbol`` the reader builds, which Hy's ``__new__`` does not check, made directly."""
    return str.__new__(cls, text)  # pyright: ignore[reportArgumentType, reportReturnType] -- what Hy's __new__ builds (Object has no __new__)


def _checked_symbol(cls: type, text: str, *positional: bool, **named: bool) -> "Object":
    """A ``Symbol`` for a text checked by Hy's own ``__new__`` the first time and made directly after (module docstring)."""
    symbol_type = _hy[0].symbol_type
    if cls is symbol_type and text in _legal_symbol_texts:
        return str.__new__(cls, text)  # pyright: ignore[reportArgumentType, reportReturnType] -- what Hy's __new__ builds (Object has no __new__)
    symbol = _original_names[_SYMBOL_NEW](cls, text, *positional, **named)  # pyright: ignore[reportCallIssue, reportUnknownVariableType] -- Hy's staticmethod
    if (
        cls is symbol_type
        and type(symbol) is symbol_type  # pyright: ignore[reportUnknownArgumentType]
        and str(symbol) == text  # pyright: ignore[reportUnknownArgumentType]
        and not vars(symbol)  # pyright: ignore[reportUnknownArgumentType]
        and len(_legal_symbol_texts) < _LEGAL_SYMBOL_TEXTS_LIMIT
    ):
        _legal_symbol_texts.add(text)
    return symbol  # pyright: ignore[reportUnknownVariableType]


_SYMBOL_WAYS = {True: _reader_symbol, False: _checked_symbol}


#: The Hy functions the copy skips stand in for (put by :func:`_skip_copies`, put back by :func:`uninstall`). ``__new__`` is bound as a
#: staticmethod, as Hy's own is.
_COPY_SKIPS: "tuple[_CopySkip, ...]" = (
    _ModuleSkip("hy.macros", "as_model", macro_argument),
    _ModuleSkip("hy.macros", "replace_hy_obj", expansion_result),
    _ClassSkip("hy.reader.hy_reader", "HyReader", "fill_pos", form_positions),
    _ClassSkip("hy.models", "Symbol", "__new__", staticmethod(symbol_from_text)),
    _ClassSkip("hy.compiler", "HyASTCompiler", "compile_atom", atom_copy.compile_atom),
)
