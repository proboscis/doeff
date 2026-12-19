"""Answer once per subtree what :mod:`doeff_hy_bytecode_guard._tree_rebuild` asks again at each enclosing macro, and fill missing positions
from the dicts (a workaround on the doeff side -- Hy itself is not changed, ADR-DOE-HY-008 R1, R2).

Inside one module's expansion the same argument subtree is asked many times whether it is a tree ``as_model`` would answer unchanged
(``_tree_rebuild._only_models`` -- each enclosing macro call asks it of its arguments and of its expansion, and nested macros get the same
subtrees again). The answer is a fact about the subtree that later work does not undo: a sequence model is a tuple, its children are fixed
when it is built, and nothing in Hy 1.3.1 or doeff-hy sets a field other than positions on a model after it is read (the shadow check below
compares the table with the full walk on the whole closure of a root).

The table (:data:`_table`) maps the id of a sequence node the walk answered True for to the node itself. It holds the node, so the id is
not reused while the entry lives, and it is emptied when the outermost compile returns (the end of one module's expansion --
:mod:`doeff_hy_bytecode_guard._atom_copy` calls :func:`clear`) and on uninstall. The walk (:func:`only_models`) stops at an entry after
checking the entry's own fields and the ``as_model`` marks; a lookup that misses walks as before, so an empty table answers what the full
walk answers.

What was measured and left out: entering the one-walk copies into the table as they are built (the copy checked its children once more for
each node, which cost more CPU than the walks it saved), and letting ``_positions.hy`` skip subtrees whose models all have a position (0.3%
of its questions hit -- doeff-hy's macros rebuild the expressions they return, so the argument subtrees rarely reach it unchanged).

:func:`fill_missing` is ``Object.replace(node, other)`` for a model ``other``: it fills node's missing positions from other's in the node's
dict directly (a model other than an ``Object`` goes to Hy's ``Object.replace``, which raises the same error).

The shadow check: with ``DOEFF_HY_CERTIFIED_TREES_CHECK=<file>`` every table answer is compared with the full walk, the copies of
``compile_atom`` are counted by way, and at each :func:`clear` one JSON line of the counts is appended to the file. Without it no count is
kept.

This module is loaded at startup with :mod:`doeff_hy_bytecode_guard._tree_rebuild`, so it imports only ``os`` (already loaded by ``site``).
"""

import os

TYPE_CHECKING = False  # do not load typing at startup -- type checkers read the branch on this name as true

if TYPE_CHECKING:
    from hy.models import Object

    from doeff_hy_bytecode_guard._tree_rebuild import _Hy

#: The position fields of a model (``Object.properties``).
_POSITION_NAMES = ("_start_line", "_end_line", "_start_column", "_end_column")

#: The same names as a set (a node that has all of them needs nothing).
_ALL_POSITIONS = frozenset(_POSITION_NAMES)

#: id of a sequence node the walk answered True for -> the node -- emptied by :func:`clear`.
_table: "dict[int, object]" = {}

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
    if _ALL_POSITIONS <= own.keys():
        return node
    theirs = vars(other)
    for name in _POSITION_NAMES:
        if name not in own and name in theirs:
            own[name] = theirs[name]
    return node


def _walk(hy_models: "_Hy", node: object) -> bool:
    """The walk of ``_tree_rebuild._only_models``, stopping at table entries and putting each sequence node it answered True for into the table."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None or not fields.issuperset(vars(node)) or id(node) in hy_models.seen:
        return False
    if id(node) in _table:
        return True
    for child in node:  # pyright: ignore[reportGeneralTypeIssues] -- a walked type or FComponent is a Sequence (a tuple)
        if not _walk(hy_models, child):
            return False
    _table[id(node)] = node
    return True


def full_walk(hy_models: "_Hy", node: object) -> bool:
    """Whether ``as_model(node)`` would answer a tree equal to node itself, walked to the leaves without the table (the walk before the table)."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None or not fields.issuperset(vars(node)) or id(node) in hy_models.seen:
        return False
    return all(full_walk(hy_models, child) for child in node)  # pyright: ignore[reportGeneralTypeIssues] -- a Sequence


def _walk_counted(hy_models: "_Hy", node: object) -> bool:
    """:func:`_walk` counting the sequence nodes it walks and the table entries it stops at (the shadow check)."""
    kind = type(node)
    if kind in hy_models.leaves:
        return True
    fields = hy_models.copied_fields.get(kind)
    if fields is None or not fields.issuperset(vars(node)) or id(node) in hy_models.seen:
        return False
    if id(node) in _table:
        count("only_models.hit")
        return True
    count("only_models.walked")
    for child in node:  # pyright: ignore[reportGeneralTypeIssues] -- a Sequence
        if not _walk_counted(hy_models, child):
            return False
    _table[id(node)] = node
    return True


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
    """:func:`_walk` compared with the full walk (the shadow check): counts the calls, the sequence nodes each walks, the table entries the
    table walk stops at, and the answers that differ."""
    count("only_models.calls")
    answer = _walk_counted(hy_models, node)
    if answer != _full_walk_counted(hy_models, node):
        count("only_models.mismatch")
    return answer


#: The answer the tree-rebuild walk calls (the shadow check's when :data:`CHECK_FILE` is set).
only_models = _only_models_checked if CHECK_FILE else _walk
