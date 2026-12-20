"""Test that storing an expanded tree (``_expansion_trees.stored_form``, called by ``add_import_tree`` for every Hy module the compile hook bakes) visits each node a bounded number of times.

Real case (2026-12-20): the cold prepare of agora-controllers (3,521 modules, 8 workers) spent 7.4% of the pool's CPU under the compile hook's ``source_to_code``, and 75.6% of that
in ``add_import_tree``: ``ast.walk`` counted 11.4 million nodes only to put a node count in the table of each part, and the roots of the prelude were cut twice (``top_level_definitions`` of the prelude,
then of the whole body). The count and the cut are the same results as before, in one loop over the fields: this file keeps the old computation as the reference and checks that the stored table and parts are
byte-identical to it, then bounds the visits.
"""

from __future__ import annotations

import ast
import pickle
import zlib
from collections.abc import Iterator
from pathlib import Path

import pytest
from doeff_hy_bytecode_guard import _definition_split as definition_split
from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees
from doeff_hy_bytecode_guard._definition_split import definition_name, is_definition_statement

FIXED_MODULE = '''
import os
from typing import Any

CALLBACK = lambda value: (lambda inner: inner + value)
TABLE = {name: (lambda: name) for name in ("a", "b")}


def plain(argument: int, *rest: Any, key: str = "k", **extra: Any) -> int:
    def nested(value):
        return lambda: value + argument
    return nested(argument)()


class Holder:
    attribute = lambda self: self
    other: int = 3

    def method(self, value):
        try:
            return [item for item in value if item]
        except (ValueError, TypeError) as error:
            raise RuntimeError("bad") from error
        finally:
            pass


if os.environ:
    def conditional():
        return lambda: 1
else:
    value = [i for i in range(3)]

async def waiting(source):
    async for item in source:
        yield item
'''


def reference_nodes(node: ast.AST) -> int:
    """The count the table kept before this change."""
    return sum(1 for _ in ast.walk(node))


def reference_top_level_definitions(statements: list[ast.stmt]) -> Iterator[ast.AST]:
    """The cut before this change (``ast.iter_child_nodes`` under the stack)."""
    stack: list[ast.AST] = list(reversed(list(statements)))
    while stack:
        node = stack.pop()
        if isinstance(node, (*definition_split.DEFINITION_STATEMENTS, ast.Lambda)):
            yield node
            continue
        stack.extend(reversed(list(ast.iter_child_nodes(node))))


def reference_stored_form(tree: ast.Module) -> expansion_trees.StoredForm:
    """``stored_form`` as it was before this change: the prelude's roots cut apart from the body's, and every part's nodes counted with ``ast.walk``."""
    prelude: list[ast.stmt] = []
    fragments: list[ast.stmt] = []
    body: list[int] = []
    for statement in tree.body:
        if is_definition_statement(statement):
            body.append(len(fragments))
            fragments.append(statement)
        else:
            body.append(-1 - len(prelude))
            prelude.append(statement)
    in_prelude = {id(root): at for at, root in enumerate(reference_top_level_definitions(prelude))}
    numbers = {id(statement): at for at, statement in enumerate(fragments)}
    roots = tuple(reference_top_level_definitions(tree.body))
    places = tuple(numbers[id(root)] if id(root) in numbers else -1 - in_prelude[id(root)] for root in roots)
    parts: list[bytes] = []
    spans: list[tuple[int, int, int]] = []
    at = 0
    for value, nodes in [
        ((prelude, list(tree.type_ignores)), sum(reference_nodes(statement) for statement in prelude) + len(tree.type_ignores)),
        *((statement, reference_nodes(statement)) for statement in fragments),
    ]:
        part = zlib.compress(pickle.dumps(value, protocol=pickle.HIGHEST_PROTOCOL), expansion_trees.COMPRESSION_LEVEL)
        parts.append(part)
        spans.append((at, len(part), nodes))
        at += len(part)
    table = expansion_trees.TreeTable(
        names=tuple(definition_name(root) for root in roots), roots=places, prelude=spans[0], fragments=tuple(spans[1:]), body=tuple(body)
    )
    return expansion_trees.StoredForm(table=table, data=b"".join(parts))


def corpus() -> list[tuple[str, ast.Module]]:
    """The fixed module and every module of the bytecode guard package itself (real trees: decorators, comprehensions, match statements, lambdas in defaults)."""
    trees = [("fixed module", ast.parse(FIXED_MODULE))]
    package = Path(definition_split.__file__).parent
    for path in sorted(package.glob("*.py")):
        trees.append((path.name, ast.parse(path.read_text(encoding="utf-8"))))
    return trees


@pytest.mark.parametrize(("label", "tree"), corpus(), ids=[label for label, _ in corpus()])
def test_stored_form_is_byte_identical_to_the_one_made_with_ast_walk(label: str, tree: ast.Module) -> None:
    """The table (names, roots' places, node counts per part, spans, body) and the compressed parts are the same bytes as the reference makes."""
    new = expansion_trees.stored_form(tree)
    old = reference_stored_form(tree)
    assert new.table == old.table, label
    assert new.data == old.data, label


@pytest.mark.parametrize(("label", "tree"), corpus(), ids=[label for label, _ in corpus()])
def test_the_count_and_the_cut_are_what_the_ast_helpers_give(label: str, tree: ast.Module) -> None:
    """``_nodes`` counts what ``ast.walk`` yields (any node, so a part's or the whole tree's) and ``top_level_definitions`` yields the same roots in the same order."""
    assert expansion_trees._nodes(tree) == reference_nodes(tree), label
    assert [id(root) for root in definition_split.top_level_definitions(tree.body)] == [id(root) for root in reference_top_level_definitions(tree.body)], label


def test_storing_a_tree_visits_each_node_at_most_once(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    """Baking one fixed module (``add_import_tree``): the nodes ``ast.walk`` and ``ast.iter_child_nodes`` yield, plus the ``generic_visit`` calls, are at most the node count of the module's tree
    (before: ``ast.walk`` alone yielded the whole tree once and the prelude's roots were cut twice — more than the node count)."""
    tree = ast.parse(FIXED_MODULE)
    total = reference_nodes(tree)
    visits = {"count": 0}
    real_walk, real_children, real_generic = ast.walk, ast.iter_child_nodes, ast.NodeVisitor.generic_visit

    def walk(node: ast.AST) -> Iterator[ast.AST]:
        for item in real_walk(node):
            visits["count"] += 1
            yield item

    def children(node: ast.AST) -> Iterator[ast.AST]:
        for item in real_children(node):
            visits["count"] += 1
            yield item

    def generic_visit(self: ast.NodeVisitor, node: ast.AST) -> object:
        visits["count"] += 1
        return real_generic(self, node)

    monkeypatch.setattr(ast, "walk", walk)
    monkeypatch.setattr(ast, "iter_child_nodes", children)
    monkeypatch.setattr(ast.NodeVisitor, "generic_visit", generic_visit)
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(tmp_path / "code-store"))
    from doeff_hy_bytecode_guard._records import MacroRecord

    record = MacroRecord(hy_version="probe", macros=(), absent=(), providers=(), values=(), files=())
    expansion_trees.add_import_tree("pkg.fixed", "(setv answer 42)\n", record, tree)
    assert 0 < len(list(tmp_path.rglob("*.tree"))), "the tree was not stored, so nothing was measured"
    assert visits["count"] <= total, f"{visits['count']} node visits for a tree of {total} nodes"
