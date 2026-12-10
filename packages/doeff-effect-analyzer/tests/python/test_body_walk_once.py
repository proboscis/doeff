"""Building a chunk lists the body of each def once, and its readers do not list it again.

The chunk of a top-level definition (``_derive_chunk``) holds, for every def in it, the nodes of its body, the facts
read from them and the dispatch reading. The four readers that used to read the whole list again — the defs nested
in a def (``_members_of``, ``_nested_functions``), the nodes that bind (``_read_body_facts``) and the tests and
subjects a dispatch is read from (``_effect_param``) — take what they ask for from the sort made by the one walk
that listed the body (``_body_walk._body_kinds``). These tests count the walks and the lists asked for while chunks
are built, so a reader that lists a body again (or a def that is walked twice) is found.

They are written against what the reader had before that change too (the walk was ``_walk_body_nodes`` in
``_program_effects``), so the counts they make there are the ones the change removed.
"""

import argparse
import ast
import dataclasses
import inspect
import pickle
import sys
import types
import typing
from collections import Counter
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any

import pytest
from doeff_effect_analyzer import _chunk_build as chunk_build
from doeff_effect_analyzer import _handler_effects as handler_effects
from doeff_effect_analyzer import _program_effects as pe

FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)
LEAVES = (ast.expr_context, ast.operator, ast.boolop, ast.unaryop, ast.cmpop)

# The readers of a chunk's defs that used to read the whole list of a body again.
READERS = frozenset({"_members_of", "_read_body_facts", "_nested_functions", "_effect_param", "_effect_param_of"})
# Everything a count is put down to: the four readers, and the two that list a body for what they keep
# (the chunk's own list — a generator in ``_derive_chunk`` — and the branches of a dispatch).
ATTRIBUTED = READERS | {"_derive_chunk", "_dispatch_of"}

# A def nested three deep that dispatches on its parameter, inside defs that dispatch too: the dispatch walk asks
# each of them once for every def enclosing it (``_walk_clause_functions``), and ``read_dispatch`` once more.
NESTED = """
def outer(effect, k):
    if isinstance(effect, int):
        return k
    def middle(effect, k):
        if isinstance(effect, str):
            return k
        def inner(effect, k):
            if isinstance(effect, bytes):
                return k
            def innermost(effect, k):
                match effect:
                    case float():
                        return k
            return innermost
        return inner
    return middle
"""


def corpus() -> Iterator[tuple[str, ast.Module]]:
    """This analyzer's own modules, three of the standard library's and ``NESTED``."""
    analyzer = Path(str(pe.__file__)).parent
    standard = (ast, inspect, types, typing, dataclasses, argparse)
    files = [*sorted(analyzer.glob("*.py")), *(Path(str(module.__file__)) for module in standard)]
    yield "nested", ast.parse(NESTED)
    for file in files:
        yield file.name, ast.parse(file.read_text(encoding="utf-8"), filename=str(file))


def forget() -> None:
    """Forget every per-process memo of what was derived from a def, as a new process starts."""
    pe._BODY_NODES.clear()
    chunk_build._BODY_FACTS.clear()
    chunk_build._CLAUSE_FUNCTIONS.clear()
    chunk_build._DISPATCHES.clear()
    for memo in ("_EFFECT_PARAMS",):
        getattr(handler_effects, memo, {}).clear()
    body_walk = sys.modules.get("doeff_effect_analyzer._body_walk")
    if body_walk is not None:
        body_walk._BODY_KINDS.clear()


def reader_asking() -> str | None:
    """The nearest of the attributed functions on the stack of the caller's caller (None when none is)."""
    frame = sys._getframe(2)
    while frame is not None:
        name = frame.f_code.co_name
        if name in ATTRIBUTED:
            return name
        frame = frame.f_back
    return None


def counted(record: Counter[tuple[str | None, int]], real: Callable[[Any], Any]) -> Callable[[Any], Any]:
    def counting(function: Any) -> Any:
        record[(reader_asking(), id(function))] += 1
        return real(function)

    return counting


@dataclasses.dataclass
class Counts:
    walks: Counter[int]
    lists: Counter[tuple[str | None, int]]  # a body's whole list asked for, by the reader that asked
    sorts: Counter[tuple[str | None, int]]  # the sort of a body asked for, by the reader that asked


def counting(monkeypatch: pytest.MonkeyPatch) -> Counts:
    """Count the walks of a body, by def, and the lists and sorts of a body the readers ask for, by reader and def."""
    counts = Counts(Counter(), Counter(), Counter())
    body_walk = sys.modules.get("doeff_effect_analyzer._body_walk")
    walker, walk_name = (body_walk, "_walk_body") if body_walk is not None else (pe, "_walk_body_nodes")
    real_walk = getattr(walker, walk_name)

    def walking(function: Any) -> Any:
        counts.walks[id(function)] += 1
        return real_walk(function)

    monkeypatch.setattr(walker, walk_name, walking)
    for module in (pe, handler_effects, chunk_build):
        monkeypatch.setattr(module, "_body_nodes", counted(counts.lists, module._body_nodes))
        if hasattr(module, "_body_kinds"):
            monkeypatch.setattr(module, "_body_kinds", counted(counts.sorts, module._body_kinds))
    return counts


def test_a_chunk_walks_each_def_once_and_no_reader_lists_its_body_again(monkeypatch: pytest.MonkeyPatch) -> None:
    """Building the chunks of the corpus walks the body of every def once, and none of the four readers asks for
    the whole list of a body: ``_derive_chunk`` takes the list once for the chunk, and the branches of a def that
    dispatches (``_dispatch_of``) once more — nothing else does."""
    forget()
    counts = counting(monkeypatch)
    defs = 0
    for _, tree in corpus():
        for root in pe._TREE_READING.roots(tree):
            chunk = chunk_build._derive_chunk(root)
            defs += len(chunk.body_nodes)
    forget()
    assert defs > 1_000  # the corpus has what to count (not a vacuous pass)
    assert set(counts.walks.values()) == {1}, Counter(counts.walks.values())
    rescans = Counter(reader for (reader, _), times in counts.lists.items() if reader in READERS for _ in range(times))
    assert rescans == Counter(), rescans
    per_def = Counter(id_ for (_, id_), times in counts.lists.items() for _ in range(times))
    assert max(per_def.values()) <= 2, max(per_def.values())


def test_a_nested_def_is_asked_its_dispatch_parameter_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """``innermost`` is enclosed by three defs; the dispatch walk of each of them and ``read_dispatch`` ask it
    for the parameter it dispatches on, and its body is sorted for that once — not once per def enclosing it."""
    forget()
    counts = counting(monkeypatch)
    tree = ast.parse(NESTED)
    (root,) = pe._TREE_READING.roots(tree)
    chunk = chunk_build._derive_chunk(root)
    forget()
    named = {node.name: node for node in ast.walk(tree) if isinstance(node, ast.FunctionDef)}
    assert [function.name for function, _ in chunk.dispatch.dispatches] == ["outer", "middle", "inner", "innermost"]
    for name, node in named.items():
        asked = sum(
            times
            for (reader, id_), times in (*counts.lists.items(), *counts.sorts.items())
            if id_ == id(node) and reader in {"_effect_param", "_effect_param_of"}
        )
        assert asked == 1, (name, asked)


def test_a_body_lists_no_context_and_no_operator() -> None:
    """The context of a name and the operator of an operation are leaves no reader asks the list for (they are read
    from the node holding them): the list a walk makes, and the list a chunk keeps, hold none of them."""
    forget()
    listed = 0
    for name, tree in corpus():
        for root in pe._TREE_READING.roots(tree):
            chunk = chunk_build._derive_chunk(root)
            for function, nodes in chunk.body_nodes:
                assert not [node for node in nodes if isinstance(node, LEAVES)], (name, getattr(function, "name", "<lambda>"))
                assert not [node for node in pe._body_nodes(function) if isinstance(node, LEAVES)], name
                listed += len(nodes)
    forget()
    assert listed > 50_000


def test_a_def_read_from_a_chunk_is_sorted_once_and_not_walked(monkeypatch: pytest.MonkeyPatch) -> None:
    """A def whose list a chunk gave (``adopt`` — the warm read) has no sort: the first reader that asks sorts the
    list once, the others take that sort, and no reader walks the body again. The four readers answer as they do
    on the def the walk listed."""
    from doeff_effect_analyzer import _body_walk as body_walk

    def answers(chunk: chunk_build._Chunk) -> list[object]:
        found = []
        for function, _ in chunk.body_nodes:
            facts = chunk_build._read_body_facts(function)
            found.append(
                (
                    [ast.dump(node) for node in chunk_build._members_of(function)],
                    sorted(facts.names),
                    sorted(facts.imports),
                    [ast.dump(node) for node in chunk_build._nested_functions(function)],
                    chunk_build._effect_param(function),
                )
            )
        return found

    forget()
    built = [chunk_build._derive_chunk(root) for _, tree in corpus() for root in pe._TREE_READING.roots(tree)]
    fresh = [answers(chunk) for chunk in built]
    read = [pickle.loads(pickle.dumps(chunk, protocol=pickle.HIGHEST_PROTOCOL)) for chunk in built]
    forget()
    for chunk in read:
        pe._TREE_READING.adopt(chunk)
    walks: Counter[int] = Counter()
    sorts: Counter[int] = Counter()
    real_walk, real_sort = body_walk._walk_body, body_walk._sort_kinds
    monkeypatch.setattr(body_walk, "_walk_body", lambda f: walks.update([id(f)]) or real_walk(f))
    monkeypatch.setattr(body_walk, "_sort_kinds", lambda nodes: sorts.update([id(nodes)]) or real_sort(nodes))
    warm = [answers(chunk) for chunk in read]
    again = [answers(chunk) for chunk in read]
    forget()
    assert warm == fresh == again
    assert walks == Counter(), sum(walks.values())
    defs = sum(len(chunk.body_nodes) for chunk in read)
    assert len(sorts) == defs and set(sorts.values()) == {1}, Counter(sorts.values())
