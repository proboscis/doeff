"""What the reader derives from a changed module is built by walks that take the shortest way.

A closure test of the screen job spent 23.5 of 48.1 s on building the derived values (the definition index, the
body nodes, the body facts and the dispatch reading) of the five modules a day's commits had changed, and most of
those seconds were walks: the same body walked for its nodes, for the defs nested in it, for its facts. Three
shortcuts took those walks apart — a body is walked from the fields of each node's class, the facts are read from
the nodes that can bind a name and no others, and the defs nested in a def are the ones among the nodes its body
already lists. Each one gives what the long way gave; these tests compare them with the long way on real sources
(the analyzer's own and the standard library's), where a def has every shape the reader meets."""

import argparse
import ast
import asyncio.tasks
import contextlib
import dataclasses
import inspect
import pickle
import sys
import types
import typing
from collections import deque
from collections.abc import Iterator
from pathlib import Path

import pytest
from doeff_effect_analyzer import _body_walk as body_walk
from doeff_effect_analyzer import _chunk_build as chunk_build
from doeff_effect_analyzer import _handler_effects as handler_effects
from doeff_effect_analyzer import _derived_cache as derived_cache
from doeff_effect_analyzer import _program_effects as pe

FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)

# A source with every shape of a body that binds a name or nests a def: unpacking, loops, imports in a body,
# a class in a def, a lambda in a default, a walrus, a typed local, a def in a branch.
SHAPES = """
import os

def outer(a, b=lambda: 1, *rest, key, **options):
    import json
    from collections import OrderedDict as Ordered
    x = 1
    x = 2
    y: int = 3
    first, second = a
    [left, right] = a
    (p, q) = (1, 2)
    for item in rest:
        z = item
    async def inner():
        async for value in rest:
            pass
        return value
    if (found := a):
        def in_branch():
            return lambda t: t
    class Local:
        attr = 1
        def method(self):
            return [c for c in self.attr]
    return inner, found, in_branch, Local

class Top:
    @staticmethod
    def one(): return lambda: 2
    class Nested:
        def two(self): pass

handlers = [lambda e: e, lambda e, k: (e, k)]

def ordered():
    if os:
        def deep(): pass
    def shallow(): pass
    return lambda: 1
"""


def corpus() -> Iterator[tuple[str, ast.Module]]:
    """The sources the equivalence is checked on: this analyzer's own modules and three of the standard library's."""
    analyzer = Path(str(pe.__file__)).parent
    standard = (ast, inspect, types, typing, dataclasses, argparse, asyncio.tasks)
    files = [*sorted(analyzer.glob("*.py")), *(Path(str(module.__file__)) for module in standard)]
    yield "shapes", ast.parse(SHAPES)
    for file in files:
        yield file.name, ast.parse(file.read_text(encoding="utf-8"), filename=str(file))


def functions_of(tree: ast.Module) -> list[ast.AST]:
    """Every def and lambda of ``tree``, whichever scope it is written in."""
    return [node for node in ast.walk(tree) if isinstance(node, FUNCTIONS)]


def every_node_class() -> frozenset[type]:
    """Every class of node ``ast`` defines — the gate of the facts opened for all of them."""
    return frozenset(
        value for value in vars(ast).values() if isinstance(value, type) and issubclass(value, ast.AST)
    )


def preorder_by_iter_child_nodes(function: ast.AST) -> list[ast.AST]:
    """The nodes of a body the way ``_body_nodes`` was first written: depth-first in source order through
    ``ast.iter_child_nodes``, not entering a def, a class or a lambda."""
    body = [function.body] if isinstance(function, ast.Lambda) else list(function.body)
    stack = list(reversed(body))
    listed = []
    while stack:
        node = stack.pop()
        listed.append(node)
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            continue
        stack.extend(reversed(list(ast.iter_child_nodes(node))))
    return listed


LEAVES = (ast.expr_context, ast.operator, ast.boolop, ast.unaryop, ast.cmpop)


def test_a_body_is_listed_in_the_order_ast_iter_child_nodes_gives() -> None:
    """The walk reads the fields of each node's class itself; the nodes, and their order, are those of the walk
    through ``ast.iter_child_nodes`` without the leaves nothing asks for (the contexts and the operators) — in every
    def and lambda of the corpus."""
    checked = 0
    for name, tree in corpus():
        for function in functions_of(tree):
            expected = [node for node in preorder_by_iter_child_nodes(function) if not isinstance(node, LEAVES)]
            found = body_walk._walk_body_nodes(function)
            assert len(found) == len(expected), name
            assert all(a is b for a, b in zip(found, expected, strict=True)), name
            checked += 1
    assert checked > 800  # the corpus has what to check (not a vacuous pass)


@pytest.mark.skipif(sys.version_info < (3, 12), reason="PEP 695 type statement requires Python 3.12+")
def test_walk_and_children_include_type_alias_name() -> None:
    """``ast.TypeAlias.name`` is an ``ast.Name`` node (unlike ``ast.FunctionDef.name`` which is ``str``),
    so ``_walk_body_nodes`` and ``_children_of`` enumerate it in ``ast.iter_child_nodes`` order without
    skipping it."""
    source = """
def with_type_alias():
    type Plain = int
    type Generic[T] = list[T]
    return Plain, Generic
"""
    tree = ast.parse(source)
    (function,) = functions_of(tree)
    aliases = [node for node in ast.walk(function) if isinstance(node, ast.TypeAlias)]
    assert len(aliases) == 2

    expected_walk = [
        node for node in preorder_by_iter_child_nodes(function) if not isinstance(node, LEAVES)
    ]
    found_walk = body_walk._walk_body_nodes(function)
    assert len(found_walk) == len(expected_walk)
    assert all(a is b for a, b in zip(found_walk, expected_walk, strict=True))
    for alias in aliases:
        assert any(node is alias.name for node in found_walk)
        expected_children = [
            child for child in ast.iter_child_nodes(alias) if not isinstance(child, LEAVES)
        ]
        found_children = body_walk._children_of(alias)
        assert len(found_children) == len(expected_children)
        assert all(a is b for a, b in zip(found_children, expected_children, strict=True))
        assert found_children[0] is alias.name


def test_the_nodes_the_facts_are_read_from_are_every_node_that_binds() -> None:
    """``_BINDING_NODES`` is the gate in front of the helpers ``_read_body_facts`` asks of each node (a name that is
    read does not pass it either). A node of any other class gives nothing from any of them, in every node of the corpus — so a rule added to a helper for
    another class of node is found here, not by an entry that misses a fact."""
    asked = 0
    for name, tree in corpus():
        for node in ast.walk(tree):
            if type(node) in body_walk._BINDING_NODES and not (isinstance(node, ast.Name) and not isinstance(node.ctx, ast.Store)):
                continue
            asked += 1
            assert chunk_build._bound_names(node) == set(), (name, node)
            assert chunk_build._import_bindings(node) == {}, (name, node)
            assert chunk_build._assignments(node) == (), (name, node)
            assert chunk_build._unpacked_places(node) == (), (name, node)
            assert not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.For, ast.AsyncFor)), (name, node)
    assert asked > 50_000  # the corpus has what to ask (not a vacuous pass)


def test_a_stored_name_binds_itself_and_nothing_else() -> None:
    """``_read_body_facts`` takes a stored name without asking the helpers: each of them gives nothing for it but its
    own name, in every stored name of the corpus (a rule added to a helper for a name is found here)."""
    asked = 0
    for name, tree in corpus():
        for node in ast.walk(tree):
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
                asked += 1
                assert chunk_build._bound_names(node) == {node.id}, (name, node.id)
                assert chunk_build._import_bindings(node) == {}, (name, node.id)
                assert chunk_build._assignments(node) == (), (name, node.id)
                assert chunk_build._unpacked_places(node) == (), (name, node.id)
    assert asked > 1_000  # the corpus has what to ask (not a vacuous pass)


def forget_kinds() -> None:
    """Forget what the sort made of each class of node and of each body (the gate was changed)."""
    body_walk._ROLES.clear()
    body_walk._BODY_KINDS.clear()


@contextlib.contextmanager
def binding_gate(nodes: frozenset[type]) -> Iterator[None]:
    """``nodes`` as the gate of the facts, as the sort reads it, and the one before it again after."""
    saved = body_walk._BINDING_NODES
    body_walk._BINDING_NODES = nodes
    forget_kinds()
    try:
        yield
    finally:
        body_walk._BINDING_NODES = saved
        forget_kinds()


def test_a_class_of_node_left_out_of_the_gate_is_found() -> None:
    """The negative case of the check above: without ``ast.Assign`` in the gate, nodes of that class give
    something and the check says so."""
    with binding_gate(body_walk._BINDING_NODES - {ast.Assign}), pytest.raises(AssertionError):
        test_the_nodes_the_facts_are_read_from_are_every_node_that_binds()


def test_the_facts_read_from_the_gated_nodes_are_those_read_from_every_node() -> None:
    """The facts of every def and lambda of the corpus are the same whether the helpers are asked of the nodes of
    the gate only or of all of them (the facts hold the very nodes of the tree, so they compare by identity)."""
    trees = list(corpus())
    gated = [[chunk_build._read_body_facts(function) for function in functions_of(tree)] for _, tree in trees]
    with binding_gate(every_node_class()):
        everything = [[chunk_build._read_body_facts(function) for function in functions_of(tree)] for _, tree in trees]
    assert gated == everything
    assert sum(len(facts) for facts in gated) > 800


def test_the_kinds_the_walk_sorts_are_those_found_in_the_list_afterwards() -> None:
    """The scopes, the binding nodes, the if tests and the match subjects are the ones asking the whole list of the
    body finds, in the list's order — whether the walk sorted them as it listed, or they were sorted from a list
    a cache entry gave."""
    shapes = 0
    for name, tree in corpus():
        for function in functions_of(tree):
            nodes, walked = body_walk._walk_body(function)
            assert walked == body_walk._sort_kinds(nodes), name
            assert walked.scopes == tuple(n for n in nodes if isinstance(n, (*FUNCTIONS, ast.ClassDef))), name
            assert walked.tests == tuple(n.test for n in nodes if isinstance(n, (ast.If, ast.IfExp))), name
            assert walked.subjects == tuple(n.subject for n in nodes if isinstance(n, ast.Match)), name
            assert walked.bindings == tuple(
                n
                for n in nodes
                if type(n) in body_walk._BINDING_NODES and not (isinstance(n, ast.Name) and not isinstance(n.ctx, ast.Store))
            ), name
            shapes += bool(walked.scopes) + bool(walked.bindings) + bool(walked.tests) + bool(walked.subjects)
    assert shapes > 1_000  # all four kinds are in the corpus (not a vacuous pass)


def test_a_body_whose_list_came_from_an_entry_is_sorted_when_a_reader_asks() -> None:
    """A def whose nodes were placed in the memo from a chunk (``adopt``) has no kinds; the first reader that asks
    gets them sorted from the list, and the same answer as a def the walk listed."""
    for name, tree in corpus():
        for function in functions_of(tree):
            nodes, walked = body_walk._walk_body(function)
            body_walk._BODY_NODES[id(function)] = (function, nodes)
            body_walk._BODY_KINDS.pop(id(function), None)
            assert body_walk._body_kinds(function) == walked, name


def annotation_parts(annotation: object) -> set[object]:
    """The classes an ``_field_types`` annotation is made of: ``list[ast.cmpop]`` is ``{ast.cmpop}``, ``str | None``
    is ``{str, NoneType}``."""
    arguments = typing.get_args(annotation)
    if not arguments:
        return {annotation}
    return {part for argument in arguments for part in annotation_parts(argument)}


def test_the_fields_a_walk_leaves_out_hold_no_node_a_reader_asks_for() -> None:
    """``_LEAF_FIELDS`` hold only a context or an operator, and ``_PLAIN_FIELDS`` / ``_PLAIN_KIND_FIELDS``
    only a name, a number, a flag or a constant — in every class of node ``ast`` declares (its
    ``_field_types``) — so leaving them out leaves out no other node."""
    leaf_types = {ast.expr_context, ast.operator, ast.boolop, ast.unaryop, ast.cmpop}
    plain_types = {str, int, bool, type(None)}
    checked = 0
    for kind in sorted(every_node_class(), key=lambda cls: cls.__name__):
        if not kind._fields:
            assert not body_walk._PLAIN_KIND_FIELDS.get(kind, frozenset()), kind
            continue
        types_of = getattr(kind, "_field_types", None)
        if types_of is None:
            pytest.skip("this Python does not declare the field types of ast")
        for name in body_walk._LEAF_FIELDS & set(kind._fields):
            assert annotation_parts(types_of[name]) <= leaf_types, (kind, name)
            checked += 1
        for name in body_walk._PLAIN_FIELDS & set(kind._fields):
            assert annotation_parts(types_of[name]) <= plain_types, (kind, name)
            checked += 1
        for name in body_walk._PLAIN_KIND_FIELDS.get(kind, frozenset()):
            assert name in kind._fields, (kind, name)
            allowed = (
                plain_types | {object}
                if name == "value" and kind in (ast.Constant, ast.MatchSingleton)
                else plain_types
            )
            assert annotation_parts(types_of[name]) <= allowed, (kind, name)
            checked += 1
    assert checked > 40


def without_leaves(value: object) -> object:
    """``value`` as plain data, a node as what ``ast.dump`` says of it, and the leaves not listed (the contexts and
    the operators) left out of every list the answers hold — the nodes of a body, and the regions of a dispatch's
    branches, which are cut from that list. A node's own fields are as they were: ``node.ctx`` and ``node.op`` stay."""
    if isinstance(value, ast.AST):
        return ast.dump(value)
    if isinstance(value, (list, tuple)):
        return [without_leaves(item) for item in value if not isinstance(item, LEAVES)]
    if isinstance(value, (set, frozenset)):
        return sorted(repr(without_leaves(item)) for item in value)
    if isinstance(value, dict):
        return {key: without_leaves(item) for key, item in value.items()}
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return (type(value).__name__, [without_leaves(getattr(value, f.name)) for f in dataclasses.fields(value)])
    return repr(value)


def test_no_reader_changes_its_answer_when_the_leaves_are_listed(monkeypatch: pytest.MonkeyPatch) -> None:
    """The facts and the dispatch reading of every def of the corpus, and the chunks built from them, are the same
    when the walk lists the contexts and the operators too, except that the lists hold those leaves — no reader of
    the lists asks for them. (The corpus is parsed again by each ``corpus()``, so the answers hold different node
    objects: they are compared by what they are, not by identity.)"""

    def read() -> list[object]:
        return [
            without_leaves((name, chunk.paths, chunk.body_facts, chunk.dispatch, chunk.body_nodes))
            for name, tree in corpus()
            for chunk in chunks_of(tree)
        ]

    def forget_walks() -> None:
        body_walk._NODE_FIELDS.clear()
        body_walk._REVERSED_FIELDS.clear()
        body_walk._BODY_NODES.clear()
        chunk_build._BODY_FACTS.clear()
        chunk_build._CLAUSE_FUNCTIONS.clear()
        chunk_build._DISPATCHES.clear()
        chunk_build._EFFECT_PARAMS.clear()
        forget_kinds()

    lean = read()
    monkeypatch.setattr(body_walk, "_LEAF_FIELDS", frozenset())
    monkeypatch.setattr(body_walk, "_LEFT_OUT_FIELDS", body_walk._PLAIN_FIELDS)
    forget_walks()
    try:
        full = read()
    finally:
        monkeypatch.undo()
        forget_walks()
    assert lean == full
    assert len(lean) > 100


def chunks_of(tree: ast.Module) -> list[chunk_build._Chunk]:
    """The chunk of every top-level definition of ``tree``, in the order they are numbered."""
    return [chunk_build._derive_chunk(root) for root in pe._TREE_READING.roots(tree)]


def test_the_defs_nested_in_a_def_are_those_the_walk_of_the_chunk_finds() -> None:
    """A chunk finds the defs nested in a def among the nodes its body lists, where it walked the chunk again
    for them (``_direct_definitions``). Over the whole corpus, the paths of the chunks are the index built over
    the whole tree (``_definitions_by_path``): the same paths, the same defs in the same order, each at the
    place the chunk says."""
    for name, tree in corpus():
        index: dict[tuple[str, ...], list[tuple[chunk_build._Chunk, chunk_build._Definition]]] = {}
        for chunk in chunks_of(tree):
            for path, entry in chunk.paths:
                index.setdefault(path, []).append((chunk, entry))
        by_path = pe._definitions_by_path(tree)
        assert set(index) == set(by_path), name
        for path, entries in index.items():
            expected = by_path[path]
            assert len(entries) == len(expected), (name, path)
            for (chunk, entry), node in zip(entries, expected, strict=True):
                found = chunk.definitions[entry.position]
                assert found is node, (name, path)
                assert entry.is_class == isinstance(node, ast.ClassDef)
                if not entry.is_class:
                    assert entry.lines == chunk_build._definition_lines(node)
                    assert entry.params == chunk_build._definition_params(node)


def test_a_chunk_holds_the_facts_and_the_body_nodes_of_every_def_the_index_names() -> None:
    """What an entry is for: a process that reads the chunk finds the nodes and the facts of each def the index
    names without walking it — every def and lambda of the chunk's definitions has both."""
    for name, tree in corpus():
        for number, chunk in enumerate(chunks_of(tree)):
            read = pickle.loads(pickle.dumps(chunk, protocol=pickle.HIGHEST_PROTOCOL))
            assert len(read.definitions) == len(chunk.definitions) == len(read.paths), (name, number)
            named = {id(function) for function, _ in read.body_nodes}
            with_facts = {id(function) for function, _ in read.body_facts}
            wanted = {id(node) for node in read.definitions if isinstance(node, FUNCTIONS)}
            assert wanted <= named, (name, number)
            assert wanted <= with_facts, (name, number)


def test_a_miss_reads_the_chunks_it_has_just_built(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The process that builds an entry reads the module from what it built: its defs are found from the index
    it has, without a second index over the whole tree (``_definitions_by_path``), and without reading
    the chunks it wrote."""
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(tmp_path / "trees"))
    source = "(require doeff-hy.macros [defk])\n(defn plain [x] (+ x 1))\n(defn other [y] y)\n"
    read = pe._compile_hy(source, "/src/built.hy", "built")
    assert isinstance(read, derived_cache._ChunkedTree)
    assert isinstance(read.tree, ast.Module)

    def refused(*_: object) -> None:
        raise AssertionError("an index over the whole tree was built")

    monkeypatch.setattr(pe, "_definitions_by_path", refused)
    node = next(n for n in ast.walk(read.tree) if isinstance(n, ast.FunctionDef) and n.name == "plain")
    function = types.SimpleNamespace(
        __qualname__="plain",
        __code__=types.SimpleNamespace(co_firstlineno=node.lineno, co_varnames=("x",), co_argcount=1),
    )
    assert read.find(function) is node


def nested_functions_breadth_first(parent: ast.AST) -> list[ast.AST]:
    """The defs and lambdas written directly in ``parent``'s body, the way ``_nested_functions`` found them
    before it took them from the body's node list: breadth-first from the body, stopping at every def, class and
    lambda."""
    queue: deque[ast.AST] = deque([parent.body] if isinstance(parent, ast.Lambda) else parent.body)
    found = []
    while queue:
        node = queue.popleft()
        if isinstance(node, FUNCTIONS):
            found.append(node)
        elif not isinstance(node, ast.ClassDef):
            queue.extend(ast.iter_child_nodes(node))
    return found


def test_the_defs_nested_in_a_def_come_in_the_breadth_first_order() -> None:
    """The nested defs are taken from the body's node list when that gives the breadth-first order, and walked
    breadth-first otherwise; in every def and lambda of the corpus the answer is the breadth-first one — with the
    layouts of ``SHAPES`` in it, a def inside a branch next to one that is a statement among them."""
    several = 0
    for name, tree in corpus():
        for function in functions_of(tree):
            expected = nested_functions_breadth_first(function)
            found = list(chunk_build._nested_functions(function))
            assert len(found) == len(expected), name
            assert all(a is b for a, b in zip(found, expected, strict=True)), name
            several += len(expected) > 1
    assert several >= 5  # defs with more than one nested def are in the corpus (not a vacuous pass)


def effect_param_one_parameter_at_a_time(node: ast.AST) -> str | None:
    """``_effect_param`` as it was first written: each parameter asks the whole body again."""
    positional = [arg.arg for arg in (*node.args.posonlyargs, *node.args.args)]
    if len(positional) < 2:
        return None
    for param in positional:
        tests = (c.test for c in pe._body_nodes(node) if isinstance(c, (ast.If, ast.IfExp)))
        if any(chunk_build._isinstance_target(test, param) is not None for test in tests):
            return param
        if any(isinstance(c, ast.Match) and chunk_build._is_name(c.subject, param) for c in pe._body_nodes(node)):
            return param
    return None


def test_the_parameter_a_def_dispatches_on_is_the_one_each_parameter_asking_finds() -> None:
    """``_effect_param`` lists the body's tests and match subjects once and asks them of each parameter in turn;
    the parameter it names is the one found by asking the whole body for each, in every def of the corpus —
    which has defs that dispatch on a parameter (the analyzer's own handlers)."""
    dispatching = 0
    for name, tree in corpus():
        for function in functions_of(tree):
            found = chunk_build._effect_param(function)
            assert found == effect_param_one_parameter_at_a_time(function), name
            dispatching += found is not None
    assert dispatching > 5
