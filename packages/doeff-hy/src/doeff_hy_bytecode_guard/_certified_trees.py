"""Answer once per subtree what the macro expansion walks of :mod:`doeff_hy_bytecode_guard._tree_rebuild` and ``doeff_hy/_positions.hy`` ask
again at each enclosing macro (a workaround on the doeff side -- Hy itself is not changed, ADR-DOE-HY-008 R1, R2).

Inside one module's expansion the same subtree is asked the same two questions many times: whether it is a tree ``as_model`` would answer
unchanged (``_tree_rebuild._only_models`` -- each enclosing macro call asks it of its arguments and of its expansion) and whether every model
in it has a position (``_positions.hy``'s ``_locate-up`` and ``_inherit-down`` walk each macro output, which holds the arguments). Both answers
are facts about the subtree that later work does not undo:

- A sequence model is a tuple -- its children are fixed when it is built. A leaf's own fields are only positions, which are added, never
  removed (``Object.replace`` and ``_positions.hy`` fill missing ones only).
- So a subtree that was "only models" stays so as long as no node takes a field other than positions and the copied constructor fields
  (nothing in Hy 1.3.1 or doeff-hy sets one on a model after it is read -- the shadow check below compares the table with the full walk),
  and a subtree whose models all had a position keeps them.

The table (:data:`_table`) maps the id of a sequence node to the node itself and its answer (:data:`_MODELS` -- only models, or
:data:`_POSITIONED` -- only models, each with a position). It holds the node, so the id is not reused while the entry lives, and it is emptied
when the outermost compile returns (the end of one module's expansion -- :mod:`doeff_hy_bytecode_guard._atom_copy` calls :func:`clear`) and on
uninstall. Entries are added by the full walk (:func:`only_models` -- every sequence node it answered for) and by the one-walk copy
(:func:`settle_copy` -- a node it built whose children are leaves or entries). A lookup that misses walks as before, so an empty table answers
what the full walk answers.

:func:`fill_missing` is ``Object.replace(node, other)`` for a model ``other``: it fills node's missing positions from other's in the node's
dict directly (a model other than an ``Object`` goes to Hy's ``Object.replace``, which raises the same error).

The shadow check: with ``DOEFF_HY_CERTIFIED_TREES_CHECK=<file>`` every table answer is compared with the full walk, the copies of
``compile_atom`` are counted by way and type, and at each :func:`clear` one JSON line of the counts (hits, misses, mismatches) is appended to
the file. Without it no count is kept.

This module is loaded at startup with :mod:`doeff_hy_bytecode_guard._tree_rebuild`, so it imports only ``os`` (already loaded by ``site``).
"""

import os

TYPE_CHECKING = False  # do not load typing at startup -- type checkers read the branch on this name as true

if TYPE_CHECKING:
    from hy.models import Object, Sequence

    from doeff_hy_bytecode_guard._tree_rebuild import _Hy

#: The position fields of a model (``Object.properties``).
_POSITION_NAMES = ("_start_line", "_end_line", "_start_column", "_end_column")

#: The field ``_positions.hy``'s ``_positioned?`` reads (``hasattr model "_start_line"``).
_START = "_start_line"

#: Answers of the walk: not only models (0), only models (1), only models and each has a position (2).
_NOT = 0
_MODELS = 1
_POSITIONED = 2

#: id of a sequence node -> (the node, :data:`_MODELS` or :data:`_POSITIONED`) -- emptied by :func:`clear`.
_table: "dict[int, tuple[object, int]]" = {}

#: The file the shadow check appends its counts to (empty: no shadow check, no counts).
CHECK_FILE = os.environ.get("DOEFF_HY_CERTIFIED_TREES_CHECK", "")

#: The counts of the shadow check since the last :func:`clear` (only kept with :data:`CHECK_FILE`).
counts: dict[str, int] = {}


def count(name: str) -> None:
    """Add one to a count of the shadow check."""
    counts[name] = counts.get(name, 0) + 1


def clear() -> None:
    """Empty the table (the end of one module's expansion) -- with the shadow check, append the counts since the last clear first."""
    if counts:
        _write_counts()
    _table.clear()


def _write_counts() -> None:
    """Append one JSON line of :data:`counts` to :data:`CHECK_FILE` and reset them."""
    import json

    line = json.dumps({"pid": os.getpid(), "entries": len(_table), **counts}, sort_keys=True)
    counts.clear()
    with open(CHECK_FILE, "a", encoding="utf-8") as out:
        out.write(line + "\n")


def fill_missing(hy_models: "_Hy", node: "Object", other: object) -> "Object":
    """``Object.replace(node, other)``: node's missing positions taken from other's, node answered (a non-model other goes to Hy's, which raises)."""
    if not isinstance(other, hy_models.object_type):
        return hy_models.object_replace(node, other)
    own = vars(node)
    theirs = vars(other)
    for name in _POSITION_NAMES:
        if name not in own and name in theirs:
            own[name] = theirs[name]
    return node


def settle_copy(hy_models: "_Hy", new: "Sequence", node: "Sequence", other: object) -> "Sequence":
    """The end of the one-walk copy of node: new takes node's positions and, where node has none, other's -- and goes into the table when it is
    a walked type with only the copied fields and each child is a leaf or an entry."""
    fill_missing(hy_models, new, node)
    fill_missing(hy_models, new, other)
    fields = hy_models.copied_fields.get(type(new))
    own = vars(new)
    if fields is None or not fields.issuperset(own):
        return new
    answer = _POSITIONED if _START in own else _MODELS
    leaves = hy_models.leaves
    for child in new:
        if type(child) in leaves:
            if _START not in vars(child):
                answer = _MODELS
            continue
        entry = _table.get(id(child))
        if entry is None:
            return new
        if entry[1] != _POSITIONED:
            answer = _MODELS
    _table[id(new)] = (new, answer)
    return new


def _answer(hy_models: "_Hy", node: object) -> int:
    """The walk of ``_tree_rebuild._only_models`` that also says whether each model has a position, stopping at table entries and putting each
    sequence node it answered for into the table."""
    kind = type(node)
    if kind in hy_models.leaves:
        return _POSITIONED if _START in vars(node) else _MODELS
    fields = hy_models.copied_fields.get(kind)
    if fields is None:
        return _NOT
    own = vars(node)
    if not fields.issuperset(own) or id(node) in hy_models.seen:
        return _NOT
    entry = _table.get(id(node))
    if entry is not None:
        return entry[1]
    answer = _POSITIONED if _START in own else _MODELS
    for child in node:  # pyright: ignore[reportGeneralTypeIssues] -- a walked type or FComponent is a Sequence (a tuple)
        found = _answer(hy_models, child)
        if found == _NOT:
            return _NOT
        if found == _MODELS:
            answer = _MODELS
    _table[id(node)] = (node, answer)
    return answer


def full_walk(hy_models: "_Hy", node: object) -> bool:
    """Whether ``as_model(node)`` would answer a tree equal to node itself, walked to the leaves without the table (the walk before the table,
    kept for the shadow check)."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None or not fields.issuperset(vars(node)):
        return False
    if id(node) in hy_models.seen:
        return False
    return all(full_walk(hy_models, child) for child in node)  # pyright: ignore[reportGeneralTypeIssues] -- a Sequence


def _only_models(hy_models: "_Hy", node: object) -> bool:
    """Whether ``as_model(node)`` would answer a tree equal to node itself (``_tree_rebuild._only_models``) -- subtrees in the table are not walked again."""
    return _answer(hy_models, node) != _NOT


def _answer_counted(hy_models: "_Hy", node: object) -> int:
    """:func:`_answer` counting the sequence nodes it walks and the table entries it stops at (the shadow check)."""
    kind = type(node)
    if kind in hy_models.leaves:
        return _POSITIONED if _START in vars(node) else _MODELS
    fields = hy_models.copied_fields.get(kind)
    if fields is None:
        return _NOT
    own = vars(node)
    if not fields.issuperset(own) or id(node) in hy_models.seen:
        return _NOT
    entry = _table.get(id(node))
    if entry is not None:
        count("only_models.hit")
        return entry[1]
    count("only_models.walked")
    answer = _POSITIONED if _START in own else _MODELS
    for child in node:  # pyright: ignore[reportGeneralTypeIssues] -- a walked type or FComponent is a Sequence (a tuple)
        found = _answer_counted(hy_models, child)
        if found == _NOT:
            return _NOT
        if found == _MODELS:
            answer = _MODELS
    _table[id(node)] = (node, answer)
    return answer


def _full_walk_counted(hy_models: "_Hy", node: object) -> bool:
    """:func:`full_walk` counting the sequence nodes it walks (the shadow check)."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None or not fields.issuperset(vars(node)) or id(node) in hy_models.seen:
        return False
    count("only_models.full_walk")
    return all(_full_walk_counted(hy_models, child) for child in node)  # pyright: ignore[reportGeneralTypeIssues] -- a Sequence


def _only_models_checked(hy_models: "_Hy", node: object) -> bool:
    """:func:`_only_models` compared with the full walk (the shadow check): counts the calls, the sequence nodes each walks, the table entries
    the table walk stops at, and the answers that differ."""
    count("only_models.calls")
    answer = _answer_counted(hy_models, node) != _NOT
    if answer != _full_walk_counted(hy_models, node):
        count("only_models.mismatch")
    return answer


def _all_positioned(node: object) -> bool:
    """Whether node is a table entry whose models each have a position -- then ``_positions.hy`` has nothing to set in it (False: walk it)."""
    entry = _table.get(id(node))
    return entry is not None and entry[1] == _POSITIONED


def _positioned_walk(node: object) -> bool:
    """Whether every model in node has a position, walked to the leaves (the shadow check of :func:`all_positioned`)."""
    if _START not in getattr(node, "__dict__", ()):
        return False
    if isinstance(node, tuple):
        return all(_positioned_walk(child) for child in node)
    return True


def _all_positioned_checked(node: object) -> bool:
    """:func:`_all_positioned` compared with the full walk (the shadow check), counting the hits and the mismatches."""
    answer = _all_positioned(node)
    count("positions.hit" if answer else "positions.miss")
    if answer and not _positioned_walk(node):
        count("positions.mismatch")
    return answer


#: The answers the tree-rebuild walk and ``_positions.hy`` call (the shadow check's when :data:`CHECK_FILE` is set).
only_models = _only_models_checked if CHECK_FILE else _only_models
all_positioned = _all_positioned_checked if CHECK_FILE else _all_positioned
