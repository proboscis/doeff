"""The macro-expanded tree of a Hy module is cached on disk under its exact inputs.

Expansion is most of an analysis' time and every process used to redo it for each
Hy module it read. The tree is kept under the source's content (never its path), the
module name, every macro the expansion used, the Hy / Python versions and the code of
the expansion (``hy_expansion``); what the reader derives from it is kept apart under
the same key and the reader's own source — so a changed source, macro or expansion is
expanded again, a changed reader only builds what it derives again,
the same source in another checkout is not expanded again, and an unreadable cache
file only costs one expansion.
"""

import ast
import contextlib
import importlib
import inspect
import pickle
import re
import shutil
import typing
import sys
import types
import uuid
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass, replace
from pathlib import Path
from types import ModuleType, SimpleNamespace
from unittest import mock

import pytest

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

from doeff_effect_analyzer import _body_walk as body_walk  # noqa: E402
from doeff_effect_analyzer import _chunk_build as chunk_build  # noqa: E402
from doeff_effect_analyzer import _handler_effects as handler_effects, _hy_expansion as hy_expansion  # noqa: E402
from doeff_effect_analyzer import _derived_cache as derived_cache  # noqa: E402
from doeff_effect_analyzer import _program_effects as pe  # noqa: E402
from doeff_effect_analyzer import _read_summaries as rs  # noqa: E402

SOURCE = """
(require doeff-hy.macros [defk <-])
(setv answer 42)
"""


@pytest.fixture
def cache_dir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "trees"
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(directory))
    return directory


@pytest.fixture(autouse=True)
def import_leaves_no_tree(request: pytest.FixtureRequest, monkeypatch: pytest.MonkeyPatch) -> None:
    """These tests count the analyzer's own expansions and entries, so a module they import must not also leave
    its tree for the analysis (``doeff_hy_bytecode_guard._expansion_trees``); the tests that ask for
    ``real_import_trees`` (or ``import_trees_on``, which builds on it) are the ones about that."""
    if "real_import_trees" not in request.fixturenames:
        from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees

        monkeypatch.setattr(expansion_trees, "add_import_tree", lambda *args, **kwargs: None)
        # nor have the import side write one when the analysis finds none (a store the environment names is not these tests')
        monkeypatch.setattr(expansion_trees, "tree_store", lambda: None)


@pytest.fixture
def real_import_trees() -> None:
    """Asked for by a test about the trees an import leaves: the import's compile writes them as it does outside
    these tests (see ``import_leaves_no_tree``)."""


@pytest.fixture
def import_trees_on(real_import_trees: None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """``real_import_trees`` with a bytecode store named, as the shared one of a worker's jobs is. The trees lie in
    the store the compiling process names (``DOEFF_HY_CODE_STORE``), so this names one and returns
    it; the analyzer's own variable is not what decides where an import leaves a tree."""
    store = tmp_path / "code-store"
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(store))
    return store


def expansions(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Count how often the real expansion runs (the cache must spare the second one)."""
    seen: list[str] = []
    real = hy_expansion._expand_hy

    def counting(source: str, filename: str, module_name: str) -> hy_expansion._Expanded:
        seen.append(module_name)
        return real(source, filename, module_name)

    monkeypatch.setattr(hy_expansion, "_expand_hy", counting)
    return seen


def entries(cache_dir: Path) -> list[Path]:
    """Every entry of what the reader derives: one directory per source and reader, one entry in it
    per set of macros used — a directory of its index and its chunks (once the files this process left to
    the writing thread are written)."""
    derived_cache.written()
    return sorted(index.parent for index in cache_dir.glob("*/*/index.pickle"))


def chunk_files(entry: Path) -> list[str]:
    """The names of the chunk files of an entry (``<number>.pickle``), in their order (once the files this
    process left to the writing thread are written)."""
    derived_cache.written()
    return sorted((path.name for path in entry.glob("*.pickle") if path.name != "index.pickle"), key=lambda name: int(name.split(".")[0]))


def expansion_entries(cache_dir: Path) -> list[Path]:
    """Every entry of the expanded trees: one directory per source, one entry in it per set of macros used."""
    return sorted((cache_dir / "expansions").glob("*/*.pickle"))


def test_the_second_read_of_the_same_source_comes_from_the_cache(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = expansions(monkeypatch)
    first = pe._compile_hy(SOURCE, "/src/m.hy", "m")
    second = pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert seen == ["m"]
    assert ast.dump(first.tree) == ast.dump(second.tree)
    assert len(entries(cache_dir)) == 1


def test_a_changed_source_is_expanded_again(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    pe._compile_hy(SOURCE.replace("42", "43"), "/src/m.hy", "m")
    assert seen == ["m", "m"]


@dataclass(frozen=True)
class TwoCheckouts:
    """One module file written into two directories — the same file in two checkouts of one repo."""

    first: Path
    second: Path


def written_file(directory: Path, name: str, text: str) -> Path:
    """``directory/name`` holding ``text`` (the directory is made here)."""
    directory.mkdir()
    (directory / name).write_text(text, encoding="utf-8")
    return directory / name


def two_checkouts(tmp_path: Path, name: str, first: str, second: str) -> TwoCheckouts:
    """Write ``first`` as ``checkout_a/<name>`` and ``second`` as ``checkout_b/<name>``."""
    return TwoCheckouts(
        first=written_file(tmp_path / "checkout_a", name, first),
        second=written_file(tmp_path / "checkout_b", name, second),
    )


def compile_file(path: Path) -> "pe._WholeTree | derived_cache._ChunkedTree":
    """Expand the file as the reader does (``_module_source`` reads the text and passes its path)."""
    return pe._compile_hy(path.read_text(encoding="utf-8"), str(path), "m")


def test_the_same_source_in_another_directory_is_read_from_the_cache(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The key named the file's absolute path, so every new worktree expanded
    every Hy module again although its source was the same (a closure test of the screen job: 120.7 s
    cold, 5.9 s warm, 71 % of the cold samples in ``_expand_hy``). The tree depends on the source,
    not on where it lies: the same source in another directory is read from the cache."""
    seen = expansions(monkeypatch)
    files = two_checkouts(tmp_path, "m.hy", SOURCE, SOURCE)
    compile_file(files.first)
    a_new_process()
    read = compile_file(files.second)
    assert seen == ["m"]
    assert isinstance(read.tree, ast.Module)
    assert len(entries(cache_dir)) == 1


def test_one_changed_character_in_another_directory_is_expanded_again(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = expansions(monkeypatch)
    files = two_checkouts(tmp_path, "m.hy", SOURCE, SOURCE.replace("42", "43"))
    compile_file(files.first)
    a_new_process()
    compile_file(files.second)
    assert seen == ["m", "m"]
    assert len(entries(cache_dir)) == 2


ASKING = """
(require doeff-hy.macros [defk <-])
(import doeff_core_effects._effects [Ask])

(defk asks [conv]
  {:pre [(: conv str)] :post [(: % str)]}
  (<- who str (Ask "worker"))
  (+ conv who))
"""


def analyzed_from(file: Path, monkeypatch: pytest.MonkeyPatch) -> pe.ProgramEffects:
    """Import the module of ``file`` from its directory, as a process of that checkout does, and
    analyze its ``asks`` in a new process's memory (only the disk cache is shared)."""
    name = file.stem
    monkeypatch.syspath_prepend(str(file.parent))
    importlib.invalidate_caches()
    try:
        module = importlib.import_module(name)
        assert module.__file__ == str(file)
        a_new_process()
        return pe.analyze_program(f"{name}:asks")
    finally:
        sys.modules.pop(name, None)
        sys.path.remove(str(file.parent))


def test_a_tree_read_from_the_cache_reports_the_path_it_was_read_for(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A tree expanded for one checkout and read for another reports the other checkout's path: the
    cached tree and its body facts hold no path, and the report takes the path of the module it
    reads (``_ModuleSource.filename``)."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")  # each checkout compiles its own module
    seen = expansions(monkeypatch)
    name = f"tree_cache_{uuid.uuid4().hex[:8]}"
    files = two_checkouts(tmp_path, f"{name}.hy", ASKING, ASKING)
    first = analyzed_from(files.first, monkeypatch)
    second = analyzed_from(files.second, monkeypatch)
    assert seen == [name]
    assert [use.effect.__name__ for use in first.effects] == ["Ask"]
    assert [use.effect.__name__ for use in second.effects] == ["Ask"]
    assert {use.location.file for use in first.effects} == {str(files.first)}
    assert {use.location.file for use in second.effects} == {str(files.second)}
    assert str(files.first.parent) not in repr(second)


TWICE = "(defmacro twice [x] `(* 2 ~x))\n"
ANSWER = "(require {pkg}.b [twice])\n(defmacro answer [] (twice 21))\n"
USES_ANSWER = "(require {pkg}.a [answer])\n(setv value (answer))\n"


def macro_package(root: Path, package: str, twice: str) -> Path:
    """A package in ``root``: ``m`` requires ``a``'s macro, which is written with ``b``'s macro."""
    directory = root / package
    directory.mkdir(parents=True)
    (directory / "__init__.py").write_text("", encoding="utf-8")
    (directory / "b.hy").write_text(twice, encoding="utf-8")
    (directory / "a.hy").write_text(ANSWER.replace("{pkg}", package), encoding="utf-8")
    (directory / "m.hy").write_text(USES_ANSWER.replace("{pkg}", package), encoding="utf-8")
    return root


def expanded_value(root: Path, package: str, monkeypatch: pytest.MonkeyPatch) -> object:
    """Import ``m`` from ``root`` (and so its macro modules), expand it in a new process's memory,
    and return the value ``value`` is set to in its tree."""
    monkeypatch.syspath_prepend(str(root))
    importlib.invalidate_caches()
    try:
        module = importlib.import_module(f"{package}.m")
        path = Path(str(module.__file__))
        a_new_process()
        tree = pe._compile_hy(path.read_text(encoding="utf-8"), str(path), module.__name__).tree
        return next(
            node.value.value
            for node in ast.walk(tree)
            if isinstance(node, ast.Assign) and isinstance(node.value, ast.Constant)
        )
    finally:
        for name in [name for name in sys.modules if name == package or name.startswith(f"{package}.")]:
            sys.modules.pop(name)
        sys.path.remove(str(root))


def test_a_changed_macro_module_that_a_required_macro_module_requires_is_expanded_again(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Without the path in the key, checkouts of different doeff versions share
    entries, so the key must name every macro file the expansion used — not only the modules the
    source requires itself. ``m`` requires ``a``; ``a``'s macro is written with ``b``'s; the two
    checkouts differ only in one character of ``b``, and ``m`` is expanded again with it."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")  # each checkout compiles its own modules
    seen = expansions(monkeypatch)
    package = f"tree_macros_{uuid.uuid4().hex[:8]}"
    first = macro_package(tmp_path / "checkout_a", package, TWICE)
    second = macro_package(tmp_path / "checkout_b", package, TWICE.replace("2", "3"))
    values = [expanded_value(root, package, monkeypatch) for root in (first, second)]
    assert seen == [f"{package}.m", f"{package}.m"]
    assert values == [42, 63]


USED_AND_UNUSED = "(defmacro used [] 42)\n(defmacro unused [] 100)\n"
USES_USED = "(require {pkg}.a [used])\n(setv value (used))\n"


def used_and_unused(root: Path, package: str) -> Path:
    """A package in ``root``: ``a`` has two macros, ``used`` and ``unused``; ``m`` requires only ``used``."""
    directory = root / package
    directory.mkdir(parents=True)
    (directory / "__init__.py").write_text("", encoding="utf-8")
    (directory / "a.hy").write_text(USED_AND_UNUSED, encoding="utf-8")
    (directory / "m.hy").write_text(USES_USED.replace("{pkg}", package), encoding="utf-8")
    return root


def edited(path: Path, old: str, new: str) -> None:
    """Replace ``old`` by ``new`` in ``path`` (a change of size, so a remembered digest is not reused)."""
    text = path.read_text(encoding="utf-8")
    assert old in text and len(old) != len(new)
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def test_a_changed_body_of_the_used_macro_is_expanded_again(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The record names the macros an expansion used: a change of the body of one of them misses."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    seen = expansions(monkeypatch)
    package = f"tree_used_{uuid.uuid4().hex[:8]}"
    root = used_and_unused(tmp_path / "checkout", package)
    assert expanded_value(root, package, monkeypatch) == 42
    edited(root / package / "a.hy", "(defmacro used [] 42)", "(defmacro used [] 4242)")
    assert expanded_value(root, package, monkeypatch) == 4242
    assert seen == [f"{package}.m", f"{package}.m"]


def test_a_changed_unused_macro_is_read_from_the_cache(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A change of a macro the expansion did not use keeps the entry (red before the record named
    the macros used: it named the file of ``a``, so any line of it missed)."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    seen = expansions(monkeypatch)
    package = f"tree_unused_{uuid.uuid4().hex[:8]}"
    root = used_and_unused(tmp_path / "checkout", package)
    assert expanded_value(root, package, monkeypatch) == 42
    edited(root / package / "a.hy", "(defmacro unused [] 100)", "(defmacro unused [] 1000)")
    assert expanded_value(root, package, monkeypatch) == 42
    assert seen == [f"{package}.m"], "a change of an unused macro expanded the module again"


def test_an_expansion_records_the_macros_it_used_by_their_digest() -> None:
    """The source requires ``defk`` and ``<-`` of ``doeff-hy.macros`` and uses neither: the record an
    entry is named by and read under (the record the import side keeps) names no macro, and no whole
    require (the names are chosen, so a macro added to the provider never enters the table). A
    source that calls ``defk``
    names it with the digest of its code's closure."""
    record = hy_expansion._expand_hy(SOURCE, "/src/m.hy", "m").macros
    assert record.macros == ()
    assert record.providers == ()  # names chosen in the require: only a whole require is kept
    used = hy_expansion._expand_hy(DEFS, "/src/m.hy", "m").macros
    assert [(row.module, row.name) for row in used.macros] == [("doeff_hy.macros", "defk")]
    assert len(used.macros[0].digest) == 64


def test_off_turns_the_cache_off(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", "off")
    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert seen == ["m", "m"]


def test_an_unreadable_cache_file_is_expanded_again_and_rewritten(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    (cached,) = entries(cache_dir)
    (stored,) = expansion_entries(cache_dir)
    (cached / "index.pickle").write_bytes(b"not a pickle")
    stored.write_bytes(b"not a pickle")
    tree = pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert seen == ["m", "m"]
    assert isinstance(tree.tree, ast.Module)
    derived_cache.written()
    assert derived_cache._read_index(cached) is not None
    assert hy_expansion._read_expansion(stored) is not None


def test_an_unreadable_derived_entry_is_built_again_from_the_stored_tree(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    (cached,) = entries(cache_dir)
    (cached / "index.pickle").write_bytes(b"not a pickle")
    tree = pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert seen == ["m"]
    assert isinstance(tree.tree, ast.Module)
    derived_cache.written()
    assert derived_cache._read_index(cached) is not None


def test_an_observer_sees_only_the_expansions_that_missed_the_cache(cache_dir: Path) -> None:
    import contextlib

    entered: list[str] = []

    @contextlib.contextmanager
    def watching():
        entered.append("expansion")
        yield

    stop = pe.observe_expansions(watching)
    try:
        pe._compile_hy(SOURCE, "/src/m.hy", "m")
        pe._compile_hy(SOURCE, "/src/m.hy", "m")
    finally:
        stop()
    pe._compile_hy(SOURCE.replace("42", "44"), "/src/m.hy", "m")
    assert entered == ["expansion"]


DEFS = """
(require doeff-hy.macros [defk <-])
(import os.path [join])
(defk outer [x] {:pre [(: x int)] :post [(: % int)]}
  (setv y (+ x 1))
  (defk inner [z] {:pre [(: z int)] :post [(: % int)]} (+ z y))
  y)
"""


FUNCTIONS = (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)


def function_at(qualname: str, *, line: int, params: tuple[str, ...]) -> SimpleNamespace:
    """A stand-in for the function a def compiles to — ``find`` reads its qualname, its first
    line and its positional parameter names, nothing else."""
    return SimpleNamespace(
        __qualname__=qualname,
        __code__=SimpleNamespace(co_firstlineno=line, co_varnames=params, co_argcount=len(params)),
    )


def functions_named(tree: ast.Module) -> list[tuple[str, ast.AST]]:
    """Every def and lambda of ``tree`` with the qualname its function would carry."""
    return [
        (".".join(path), node)
        for path, nodes in pe._definitions_by_path(tree).items()
        for node in nodes
        if isinstance(node, FUNCTIONS)
    ]


def nested_in(qualnames: Iterable[str], outer: str, inner: str) -> str:
    """The qualname of the def ``inner`` written in the body of ``outer``. doeff-hy writes a
    definition in a function body inside a function it calls at once,
    so the qualname has that function's name between the two."""
    [qualname] = [q for q in qualnames if q.startswith(f"{outer}.") and q.endswith(f".{inner}")]
    return qualname


def a_new_process() -> None:
    """Forget everything derived in memory, as a new process starts (after the files the earlier one left to
    the writing thread are written, as they are when it exits)."""
    derived_cache.written()
    pe._MODULE_CACHE.clear()
    pe._DEFINITION_INDEX.clear()
    chunk_build._BODY_FACTS.clear()
    pe._BODY_NODES.clear()
    body_walk._BODY_KINDS.clear()
    chunk_build._NAMES_READ.clear()
    chunk_build._CLAUSE_FUNCTIONS.clear()
    chunk_build._DISPATCHES.clear()
    chunk_build._EFFECT_PARAMS.clear()


def test_a_cached_tree_finds_the_same_def_with_its_body_facts_without_walking(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The definition index and the body nodes and facts
    of every def are stored with the tree, so a process that reads the cached tree does not
    walk the module and every def again — and chooses the same def, with the same facts, as
    ``_find_function`` does on the whole tree (nested defs included; the line and the
    parameters decide between candidates)."""
    first = pe._compile_hy(DEFS, "/src/defs.hy", "defs")
    written = first.tree
    named = functions_named(written)
    qualnames = {qualname for qualname, _ in named}
    assert "outer" in qualnames and nested_in(qualnames, "outer", "inner")
    asked = []
    for qualname, node in named:
        for line in (node.lineno, node.lineno + 1):
            for params in (chunk_build._definition_params(node), ("other",)):
                function = function_at(qualname, line=line, params=params)
                expected = pe._find_function(written, function)
                assert expected is not None and first.find(function) is expected
                facts = chunk_build._body_facts(expected)
                asked.append((function, ast.dump(expected), sorted(facts.names), sorted(facts.imports)))
    a_new_process()
    walked: list[str] = []
    monkeypatch.setattr(chunk_build, "_read_body_facts", lambda f: walked.append("facts") or (_ for _ in ()).throw(AssertionError("rebuilt")))
    for module in (pe, chunk_build):  # the reader's index of the tree, and the chunk's of a def
        monkeypatch.setattr(module, "_direct_definitions", lambda m: walked.append("index") or iter(()))
    read = pe._compile_hy(DEFS, "/src/defs.hy", "defs")
    for function, node, names, imports in asked:
        found = read.find(function)
        assert found is not None and ast.dump(found) == node
        facts = chunk_build._body_facts(found)
        assert (sorted(facts.names), sorted(facts.imports)) == (names, imports)
    assert walked == [], walked
    assert ast.dump(read.tree) == ast.dump(written)


TWO = """
(require doeff-hy.macros [defk <-])
(defk first-one [x] {:pre [(: x int)] :post [(: % int)]} (+ x 1))
(setv unrelated 1)
(defk second-one [y] {:pre [(: y int)] :post [(: % int)]}
  (defk inside [z] {:pre [(: z int)] :post [(: % int)]} (+ z y))
  y)
"""


def test_a_cached_tree_builds_only_the_definition_it_is_asked_for(cache_dir: Path) -> None:
    """Building the whole cached tree was most of what was left of an
    analysis (0.41–0.45 s of 1.17 s for one closure test), although the reader follows a few
    defs of each module. Finding a def builds only its top-level definition (a nested def
    comes with it, as the same nodes); the whole tree is built only when asked for."""
    first = pe._compile_hy(TWO, "/src/two.hy", "two")
    written = first.tree
    named = dict(functions_named(written))
    inside_name = nested_in(named, "second_one", "inside")
    inside, outer = named[inside_name], named["second_one"]
    assert first.find(function_at(inside_name, line=inside.lineno, params=chunk_build._definition_params(inside))) is inside
    (entry,) = entries(cache_dir)
    assert chunk_files(entry) == ["1.pickle"]  # the first process wrote only the chunk it asked for
    a_new_process()
    read = pe._compile_hy(TWO, "/src/two.hy", "two")
    found_inside = read.find(function_at(inside_name, line=inside.lineno, params=chunk_build._definition_params(inside)))
    assert found_inside is not None and ast.dump(found_inside) == ast.dump(inside)
    assert set(read._loaded) == {1}
    found_outer = read.find(function_at("second_one", line=outer.lineno, params=chunk_build._definition_params(outer)))
    assert found_outer is not None and any(node is found_inside for node in ast.walk(found_outer))
    assert set(read._loaded) == {1} and read._definitions is None



DISPATCHER = """
(defn dispatch [effect k]
  (if (isinstance effect int) (yield effect) (yield k))
  (defn inner [other more] (if (isinstance other str) other more)))
(defn plain [x] x)
"""


def test_a_cached_tree_brings_what_the_handler_reader_finds_in_a_def(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Reading a handler's dispatchers and branches walked its body in every process,
    although they are a function of its nodes. They are stored with the chunk, and a process that reads
    the chunk finds them where the handler reader looks — the same dispatchers and branches it would
    find by walking, without walking."""
    first = pe._compile_hy(DISPATCHER, "/src/d.hy", "d")
    written = first.tree
    named = dict(functions_named(written))
    dispatch = named["dispatch"]
    asked = function_at("dispatch", line=dispatch.lineno, params=chunk_build._definition_params(dispatch))
    expected_clauses = [
        (ast.dump(clause), tuple(ast.dump(outer) for outer in enclosing))
        for clause, enclosing in chunk_build._clause_functions(dispatch)
    ]
    assert len(expected_clauses) == 2, expected_clauses
    expected_branches = [(ast.dump(branch.at), ast.dump(branch.classes)) for branch in chunk_build._dispatch_of(dispatch).branches]
    assert expected_branches
    assert first.find(asked) is dispatch  # its chunk is written
    a_new_process()
    read = pe._compile_hy(DISPATCHER, "/src/d.hy", "d")
    found = read.find(asked)
    assert found is not None

    def walked(*_: object) -> None:
        raise AssertionError("walked the def again")

    monkeypatch.setattr(chunk_build, "_walk_clause_functions", walked)
    monkeypatch.setattr(chunk_build, "_branches", walked)
    assert [
        (ast.dump(clause), tuple(ast.dump(outer) for outer in enclosing))
        for clause, enclosing in chunk_build._clause_functions(found)
    ] == expected_clauses
    assert [(ast.dump(branch.at), ast.dump(branch.classes)) for branch in chunk_build._dispatch_of(found).branches] == expected_branches


def test_the_whole_tree_of_a_cached_entry_comes_from_the_expansions_store(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The entry kept the whole tree beside the chunks, so reading an entry read it twice
    over; ``module_ast`` is the only one who asks for it, and the expansion's store holds it. The entry
    holds no tree — its index names the chunks of each top-level name, and each chunk is a file of its
    own — and asking for the tree reads the store (not expanding again)."""
    seen = expansions(monkeypatch)
    first = pe._compile_hy(TWO, "/src/two.hy", "two")
    written = first.tree
    for qualname, node in functions_named(written):
        assert first.find(function_at(qualname, line=node.lineno, params=chunk_build._definition_params(node))) is node
    (entry,) = entries(cache_dir)
    with (entry / "index.pickle").open("rb") as handle:
        pickle.load(handle)  # the record of the macros
        index = pickle.load(handle)
        assert handle.read() == b""
    assert isinstance(index, derived_cache._TopLevelIndex)
    assert (index.names["first_one"], index.names["second_one"]) == ((0,), (1,))
    assert index.count == len(pe._TREE_READING.roots(written))
    assert chunk_files(entry) == ["0.pickle", "1.pickle"]
    a_new_process()
    read = pe._compile_hy(TWO, "/src/two.hy", "two")
    assert isinstance(read, derived_cache._ChunkedTree) and read._definitions is None
    assert ast.dump(read.tree) == ast.dump(written)
    assert seen == ["two"]


def derivations(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """Count the chunks this process builds, by the name of their top-level definition."""
    built: list[str] = []
    real = chunk_build._derive_chunk

    def counting(root: ast.AST) -> chunk_build._Chunk:
        built.append(pe._TREE_READING.name_of(root))
        return real(root)

    monkeypatch.setattr(pe, "_derive_chunk", counting)
    return built


def asked_of(tree: ast.Module) -> dict[str, SimpleNamespace]:
    """The stand-in function of every def and lambda of ``tree``, by its qualname."""
    return {
        qualname: function_at(qualname, line=node.lineno, params=chunk_build._definition_params(node))
        for qualname, node in functions_named(tree)
    }


def test_a_chunk_file_cut_short_is_built_again_on_its_own(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A chunk file cut short (a write cut short, a disk error) is unreadable: that chunk is built again from
    the stored tree and written again, and no other chunk is built."""
    seen = expansions(monkeypatch)
    first = pe._compile_hy(TWO, "/src/two.hy", "two")
    asked = asked_of(first.tree)
    for function in asked.values():
        assert first.find(function) is not None
    (entry,) = entries(cache_dir)
    broken = entry / "1.pickle"
    broken.write_bytes(broken.read_bytes()[:-10])
    a_new_process()
    assert derived_cache._read_chunk(broken, chunk_build._Chunk) is None
    built = derivations(monkeypatch)
    read = pe._compile_hy(TWO, "/src/two.hy", "two")
    assert read.find(asked["first_one"]) is not None
    assert read.find(asked["second_one"]) is not None
    assert built == ["second_one"]
    assert seen == ["two"]
    derived_cache.written()
    assert derived_cache._read_chunk(broken, chunk_build._Chunk) is not None


def test_an_index_cut_short_starts_the_entry_again_without_building_a_chunk(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An index cut short is the miss of the entry: the tree is read from the store and a new index is
    written, but no chunk is built for it — a chunk is built when it is asked for, and one whose file the
    entry already holds is read from it."""
    seen = expansions(monkeypatch)
    first = pe._compile_hy(TWO, "/src/two.hy", "two")
    asked = asked_of(first.tree)
    assert first.find(asked["second_one"]) is not None
    (entry,) = entries(cache_dir)
    index = entry / "index.pickle"
    index.write_bytes(index.read_bytes()[:-5])
    a_new_process()
    built = derivations(monkeypatch)
    read = pe._compile_hy(TWO, "/src/two.hy", "two")
    derived_cache.written()
    assert derived_cache._read_index(entry) is not None
    assert built == []
    assert read.find(asked["second_one"]) is not None
    assert built == []  # read from the file the entry holds
    assert read.find(asked["first_one"]) is not None
    assert built == ["first_one"]
    assert seen == ["two"]
    assert chunk_files(entry) == ["0.pickle", "1.pickle"]


def test_the_entry_written_last_is_tried_first(tmp_path: Path) -> None:
    """The other entries of a place are of macros that changed since; reading one only to find that costs
    a file read. An entry is a directory whose index is written last; one without an index is not an entry yet."""
    import os

    place = tmp_path / "place"
    place.mkdir()
    for age, name in enumerate(("c", "a", "b")):
        (place / name).mkdir()
        index = place / name / "index.pickle"
        index.write_bytes(b"")
        os.utime(index, ns=(10**18 - age * 10**9, 10**18 - age * 10**9))
    (place / "no-index-yet").mkdir()
    (place / "left-over.tmp").write_bytes(b"")
    assert [entry.name for entry in derived_cache._entries_newest_first(place)] == ["c", "a", "b"]
    assert derived_cache._entries_newest_first(tmp_path / "absent") == []


def test_the_names_a_value_reads_are_those_of_a_walk() -> None:
    value = ast.parse("f(a.b, [c for c in d], lambda e: g)", mode="eval").body
    assert chunk_build._names_read(value) == {node.id for node in ast.walk(value) if isinstance(node, ast.Name)}
    assert chunk_build._reads_itself(value, "g") and not chunk_build._reads_itself(value, "h")
    assert chunk_build._names_read(value) is chunk_build._names_read(value)


REWRAPPED = """
(defn clause [effect wrap]
  (setv prog effect.program)
  (setv prog (wrap prog))
  prog)
"""


def as_the_older_reader_wrote(raw: bytes) -> bytes:
    """A pickled chunk with the body facts in the shape the reader before #2973 stored them:
    ``rewraps`` maps a local to its one first value (now a tuple of first values)."""
    chunk = pickle.loads(raw)
    older_facts = tuple(
        (function, replace(facts, rewraps={name: seeds[0] for name, seeds in facts.rewraps.items()}))
        for function, facts in chunk.body_facts
    )
    return pickle.dumps(replace(chunk, body_facts=older_facts), protocol=pickle.HIGHEST_PROTOCOL)


def test_an_entry_written_by_another_reader_is_not_read(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The body facts stored with a tree are built by the reader's code.
    #2973 changed ``_BodyFacts.rewraps`` from one first value per local to a tuple of them and
    kept the key, so the newer reader read the older reader's entries and raised
    ``TypeError: 'Attribute' object is not iterable`` on ``prog = effect.program`` … ``prog =
    wrap(prog)``. The key of what the reader derives names the source of the code chunks are built
    with (``_chunk_digest``), so an entry the older builder wrote (the older shape, stored under its own digest) is not read: the tree is read
    from the expansion's store (not expanded again) and its facts are this
    reader's."""
    seen = expansions(monkeypatch)
    builder = derived_cache._chunk_digest
    monkeypatch.setattr(derived_cache, "_chunk_digest", lambda: "chunks=an older builder")
    older = pe._compile_hy(REWRAPPED, "/src/r.hy", "r")
    asked = asked_of(older.tree)["clause"]
    assert older.find(asked) is not None
    (entry,) = entries(cache_dir)
    for name in chunk_files(entry):
        (entry / name).write_bytes(as_the_older_reader_wrote((entry / name).read_bytes()))
    a_new_process()
    monkeypatch.setattr(derived_cache, "_chunk_digest", builder)
    read = pe._compile_hy(REWRAPPED, "/src/r.hy", "r")
    assert read.find(asked) is not None
    assert seen == ["r"]
    place = derived_cache._hy_cache_place(REWRAPPED, "r")
    assert place is not None
    assert place != entry.parent
    (path,) = [found for found in entries(cache_dir) if found.parent == place]
    rewraps = [
        facts.rewraps
        for name in chunk_files(path)
        for _, facts in pickle.loads((path / name).read_bytes()).body_facts
    ]
    assert rewraps == [{"prog": rewraps[0]["prog"]}], rewraps
    assert isinstance(rewraps[0]["prog"], tuple), rewraps


def test_building_the_cache_entry_is_inside_the_observed_miss(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Building what is cached with the tree (a chunk when it is first asked for) is part of the miss the budget
    subtracts — outside it, a cold cache would count against the test. Its files are written on the writing
    thread, so they take none of the reading thread's time (and waiting for them is observed: ``cached_result``)."""
    import contextlib
    import threading

    built: list[bool] = []
    writes: list[bool] = []
    state = {"observing": False}

    @contextlib.contextmanager
    def watching():
        state["observing"] = True
        try:
            yield
        finally:
            state["observing"] = False

    real_derive, real_write = chunk_build._derive_chunk, derived_cache._write_file
    monkeypatch.setattr(pe, "_derive_chunk", lambda root: built.append(state["observing"]) or real_derive(root))
    monkeypatch.setattr(
        derived_cache,
        "_write_file",
        lambda *args: writes.append(threading.current_thread() is threading.main_thread()) or real_write(*args),
    )
    stop = pe.observe_expansions(watching)
    try:
        read = pe._compile_hy(TWO, "/src/w.hy", "w")
        assert read.find(asked_of(read.tree)["first_one"]) is not None
    finally:
        stop()
    derived_cache.written()
    assert built == [True]
    assert writes == [False, False]  # the index and the chunk, both on the writing thread


def test_a_cold_read_writes_no_cache_file_on_the_reading_thread(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The files a cold read leaves (each chunk it builds and the index of each entry it starts) are written on
    the writing thread: the reading thread writes none of them (it wrote every one — 5256 chunks and 591 indexes,
    4.1 s of a closure test's 19.8 s cold overhead), and they are all on disk once
    ``written`` returns."""
    import threading

    on_reader: list[str] = []
    real_write = derived_cache._write_file

    def counted(entry: Path, name: str, write: Callable[[object], None]) -> None:
        if threading.current_thread() is threading.main_thread():
            on_reader.append(name)
        real_write(entry, name, write)

    monkeypatch.setattr(derived_cache, "_write_file", counted)
    read = pe._compile_hy(TWO, "/src/r.hy", "r")
    asked = asked_of(read.tree)
    for name in ("first_one", "second_one"):
        assert read.find(asked[name]) is not None
    assert on_reader == []
    derived_cache.written()
    [entry] = entries(cache_dir)
    assert len(chunk_files(entry)) == 2


class ChangeFile(typing.Protocol):
    """What the ``changed_file`` fixture hands a test: make ``module`` read a copy of its package with one file edited."""

    def __call__(self, module: ModuleType, changed: str | None = "") -> None: ...


@pytest.fixture
def changed_file(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[ChangeFile]:
    """Make the analyzer read as the next commit would have it, for the digests of its own files a
    cache key names (``_chunk_digest`` — the chunk builder's closure, ``_analyzer_digest`` — every file
    of the package, for the read summaries, ``_expander_digest`` — the expansion's file): the package's files are copied, ``changed`` (by default ``module``'s file; None
    = none) gets one more line, and ``module`` reads the copy as its file. Nothing else changes."""

    def change(module: ModuleType, changed: str | None = "") -> None:
        source = Path(str(module.__file__))
        copy = tmp_path / "changed"
        shutil.copytree(source.parent, copy, ignore=shutil.ignore_patterns("__pycache__"))
        if changed is not None:
            edited_file = copy / (changed or source.name)
            edited_file.write_text(edited_file.read_text(encoding="utf-8") + "# one more line\n", encoding="utf-8")
        monkeypatch.setattr(module, "__file__", str(copy / source.name))
        forget_digests()

    yield change
    forget_digests()  # the next call reads the module's own file again (monkeypatch restores it after)


def forget_digests() -> None:
    """Forget the digests of the analyzer's own files, so the next key reads them again."""
    derived_cache._chunk_digest.cache_clear()
    rs._analyzer_digest.cache_clear()
    hy_expansion._expander_digest.cache_clear()


def the_answer(report: pe.ProgramEffects) -> str:
    """The answer of an analysis, without the addresses of the objects it names."""
    return re.sub(r"0x[0-9a-f]+", "0x", repr(report))


def test_a_changed_reader_expands_nothing_again_and_answers_the_same(
    cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """The tree was kept only with what the reader derives from it, under a key
    naming the reader's source, so any change of program_effects.py expanded every Hy module again —
    the screen job's closure test took 257.3 s in the daily run after one (212 s of 244 s expansion
    when measured by hand). The tree does not depend on the reader: after a change of
    the chunk builder (chunk_build.py) alone, the first analysis expands nothing, builds what this
    reader derives, and answers as before."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    seen = expansions(monkeypatch)
    name = f"tree_reader_{uuid.uuid4().hex[:8]}"
    file = written_file(tmp_path / "checkout", f"{name}.hy", ASKING)
    before = analyzed_from(file, monkeypatch)
    changed_file(derived_cache, "_chunk_build.py")
    after = analyzed_from(file, monkeypatch)
    assert seen == [name], "a change of the reader expanded the module again"
    assert the_answer(after) == the_answer(before)
    assert [use.effect.__name__ for use in after.effects] == ["Ask"]
    assert len(entries(cache_dir)) == 2  # one entry of what is derived per reader
    assert len(expansion_entries(cache_dir)) == 1


def test_building_what_a_changed_reader_derives_is_inside_the_observed_miss(
    cache_dir: Path, changed_file: ChangeFile
) -> None:
    """The tree read from the expansion's store and the derived values built for the changed reader
    are paid once per change, like an expansion: the budget subtracts them."""
    watching = mock.Mock(side_effect=contextlib.nullcontext)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    changed_file(derived_cache, "_chunk_build.py")
    a_new_process()
    stop = pe.observe_expansions(watching)
    try:
        pe._compile_hy(SOURCE, "/src/m.hy", "m")
        pe._compile_hy(SOURCE, "/src/m.hy", "m")
    finally:
        stop()
    assert watching.call_count == 1


def test_a_changed_expansion_is_expanded_again(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """How a module is expanded is the code of ``hy_expansion``: its source is in the key, so a tree
    another version of it made is not read, and the reader's entries name it too."""
    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    changed_file(hy_expansion)
    a_new_process()
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert seen == ["m", "m"]
    assert len(expansion_entries(cache_dir)) == 2


@pytest.mark.parametrize("changed", ["_chunk_build.py", "_body_walk.py"])
def test_a_changed_module_of_the_chunk_builder_builds_what_is_derived_again(
    changed: str, cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """The reader's digest named
    program_effects.py alone, so a helper of the body facts split into a module of its own and
    changed there read the facts the older rule had built (``rewraps`` empty where the new rule finds
    ``prog``). The chunks' key names the chunk builder and every module it imports (``_body_walk``):
    a change of either builds what is derived again — and still expands nothing."""
    seen = expansions(monkeypatch)
    built = derivations(monkeypatch)
    read = pe._compile_hy(TWO, "/src/w.hy", "w")
    assert read.find(asked_of(read.tree)["first_one"]) is not None
    changed_file(derived_cache, changed)
    a_new_process()
    built.clear()
    read = pe._compile_hy(TWO, "/src/w.hy", "w")
    assert read.find(asked_of(read.tree)["first_one"]) is not None
    assert seen == ["w"]
    assert built == ["first_one"], built
    assert len(entries(cache_dir)) == 2


@pytest.mark.parametrize(
    "changed", ["_program_effects.py", "_handler_effects.py", "_read_summaries.py", "_result_cache.py", "_cli.py"]
)
def test_a_changed_module_outside_the_chunk_builder_reads_the_chunks_built_before(
    changed: str, cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """Every file of the package was the key of the chunks (``_reader_digest``), so each of the 10 commits
    of the analyzer from 11-24 missed all 586 entries (5,780 chunks) of the daily run, while 9 of them did
    not change how a chunk is built. A change of a module outside the builder's closure keeps the entry:
    the chunk built before is read, nothing is built or expanded again."""
    seen = expansions(monkeypatch)
    built = derivations(monkeypatch)
    read = pe._compile_hy(TWO, "/src/w.hy", "w")
    assert read.find(asked_of(read.tree)["first_one"]) is not None
    assert built == ["first_one"]
    changed_file(derived_cache, changed)
    a_new_process()
    built.clear()
    read = pe._compile_hy(TWO, "/src/w.hy", "w")
    assert isinstance(read, derived_cache._ChunkedTree)
    assert read.find(asked_of(read.tree)["first_one"]) is not None
    assert seen == ["w"]
    assert built == [], built
    assert len(entries(cache_dir)) == 1


@pytest.mark.parametrize("changed", ["_read_summaries.py", "_result_cache.py", "_program_effects.py"])
def test_a_changed_module_of_the_analyzer_names_another_store_of_read_summaries(
    changed: str, cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """The read summaries are what the whole analysis answered, so their store is named by every file of the
    package (``_analyzer_digest``) — narrowing the chunks' key leaves it as it was: a change of the summaries'
    own module, of the result cache or of a reader names another store, while the chunks' place stays."""
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_READ_SUMMARIES", raising=False)
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", raising=False)
    before = rs.open_session()
    chunks_before = derived_cache._hy_cache_place(SOURCE, "m")
    assert before is not None
    changed_file(rs, changed)
    after = rs.open_session()
    assert after is not None
    assert after.root != before.root
    assert after.root.parent == before.root.parent
    assert derived_cache._hy_cache_place(SOURCE, "m") == chunks_before


def builder_package(root: Path, files: dict[str, str]) -> Path:
    """A package directory named like this one under ``root`` holding ``files`` (name → source)."""
    directory = root / PACKAGE
    directory.mkdir(parents=True)
    for name, text in files.items():
        (directory / name).write_text(text, encoding="utf-8")
    return directory


def closure_names(directory: Path) -> list[str]:
    return [file.name for file in derived_cache._builder_closure(directory, PACKAGE, "_chunk_build")]


def test_the_chunk_builder_closure_is_the_builder_its_walk_and_the_one_outside_module() -> None:
    """The closure the chunks' key names, found from the imports of the real package: the builder, the
    body walk it imports, and the record of the released binds it reads inside a function
    (``_is_release`` — a local import of a module outside the package, named by its source)."""
    assert closure_names(PACKAGE_DIR) == [
        "_body_walk.py",
        "_chunk_build.py",
        "doeff_hy_bytecode_guard._records@outside",
    ]


def test_local_and_relative_imports_are_followed(tmp_path: Path) -> None:
    """An import inside a function and a relative import are in the closure (not silently left out — the
    walk of ``reached`` misses a local import), and the module reached through them is followed in turn."""
    directory = builder_package(
        tmp_path,
        {
            "__init__.py": "",
            "_chunk_build.py": "def build():\n    from . import _a\n    from ._b import x\n    return _a, x\n",
            "_a.py": f"def f():\n    from {PACKAGE} import _c\n    return _c\n",
            "_b.py": "x = 1\n",
            "_c.py": "import json\n",
            "_unrelated.py": "y = 2\n",
        },
    )
    assert closure_names(directory) == ["_a.py", "_b.py", "_c.py", "_chunk_build.py"]
    before = derived_cache._builder_closure(directory, PACKAGE, "_chunk_build")
    (directory / "_unrelated.py").write_text("y = 3\n", encoding="utf-8")
    assert derived_cache._builder_closure(directory, PACKAGE, "_chunk_build") == before
    (directory / "_c.py").write_text("import json  # changed\n", encoding="utf-8")
    assert derived_cache._builder_closure(directory, PACKAGE, "_chunk_build") != before


@pytest.mark.parametrize(
    ("how", "files", "message"),
    [
        ("unreadable", {"_chunk_build.py": "def f():\n    from ._missing_module_file import x\n"}, "cannot read"),
        ("unparsable", {"_chunk_build.py": "from . import _a\n", "_a.py": "def (:\n"}, "cannot parse"),
        ("dynamic", {"_chunk_build.py": "import importlib\nm = importlib.import_module('x')\n"}, "dynamic import"),
        ("dunder", {"_chunk_build.py": "m = __import__('x')\n"}, "dynamic import"),
        ("out-of-package", {"_chunk_build.py": "from .. import other\n"}, "out of the package"),
        ("no-source", {"_chunk_build.py": "import no_such_module_anywhere_8c1f\n"}, "cannot be found|no source"),
    ],
)
def test_a_closure_that_cannot_be_found_raises_and_does_not_fall_back(
    how: str, files: dict[str, str], message: str, tmp_path: Path
) -> None:
    """When the closure cannot be found the digest raises (``ChunkDigestError``) — it does not fall back to
    every file of the package nor to a narrower set, either of which would key the chunks on code other
    than what builds them."""
    directory = builder_package(tmp_path, {"__init__.py": "", **files})
    with pytest.raises(derived_cache.ChunkDigestError, match=message):
        derived_cache._builder_closure(directory, PACKAGE, "_chunk_build")


def test_a_failing_closure_stops_the_cache_rather_than_keying_it_otherwise(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """The place of a source is asked of the digest each time, so a closure that cannot be found stops the
    reading with its error — no entry is written under another key."""
    changed_file(derived_cache, None)
    (Path(str(derived_cache.__file__)).parent / "_body_walk.py").unlink()
    with pytest.raises(derived_cache.ChunkDigestError, match="cannot read"):
        derived_cache._hy_cache_place(SOURCE, "m")
    assert entries(cache_dir) == []


def test_the_same_files_of_the_reader_elsewhere_read_the_same_entry(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch, changed_file: ChangeFile
) -> None:
    """The reader's digest is made of the files' names and contents, not of where they lie: another
    checkout of the same version reads what this one derived."""
    pe._compile_hy(SOURCE, "/src/m.hy", "m")
    changed_file(derived_cache, None)
    a_new_process()
    read = pe._compile_hy(SOURCE, "/src/m.hy", "m")
    assert isinstance(read, derived_cache._ChunkedTree)
    assert len(entries(cache_dir)) == 1


PACKAGE = pe.__name__.split(".")[0]
PACKAGE_DIR = Path(str(pe.__file__)).parent


def code_names(code: types.CodeType) -> frozenset[str]:
    """The global names a code object and the code nested in it read."""
    nested = (const for const in code.co_consts if isinstance(const, types.CodeType))
    return frozenset(code.co_names).union(*(code_names(inner) for inner in nested))


def module_of(value: object) -> str | None:
    """The module a function, class or module value is defined in (None for plain data)."""
    if isinstance(value, types.ModuleType):
        return value.__name__
    if isinstance(value, (types.FunctionType, types.BuiltinFunctionType, type)) or callable(getattr(value, "__wrapped__", None)):
        return getattr(value, "__module__", None)
    return None


def from_package(value: object) -> bool:
    return (module_of(value) or "").split(".")[0] == PACKAGE


def uses_of(value: object) -> tuple[tuple[str, object], ...]:
    """What ``value`` reaches in one step, each with the name it is reached by: the globals the code
    of a function of this package reads, and the functions of a class of this package."""
    function = inspect.unwrap(value) if isinstance(value, types.FunctionType) or hasattr(value, "__wrapped__") else value
    if isinstance(function, types.FunctionType) and from_package(function):
        return tuple(
            (f"{function.__module__}.{name}", function.__globals__[name])
            for name in sorted(code_names(function.__code__))
            if name in function.__globals__
        )
    if isinstance(value, type) and from_package(value):
        return tuple(
            (f"{value.__module__}.{value.__qualname__}.{name}", member)
            for name, member in vars(value).items()
            if isinstance(member, types.FunctionType)
        )
    return ()


def reached(root: object) -> tuple[tuple[str, object], ...]:
    """Everything reached from ``root`` by the global names the code of this package reads."""
    found: tuple[tuple[str, object], ...] = ()
    seen: frozenset[int] = frozenset()
    frontier = uses_of(root)
    while frontier:
        new = tuple({id(value): (name, value) for name, value in frontier if id(value) not in seen}.values())
        seen = seen | {id(value) for _, value in new}
        found = found + new
        frontier = tuple(use for _, value in new for use in uses_of(value))
    return found


def imported_from_outside() -> frozenset[str]:
    """``module.name`` for every name a module of this package binds by importing it from outside
    the package and the standard library (data such a module holds has no module of its own)."""
    package_dir = Path(str(pe.__file__)).parent
    return frozenset(
        f"{PACKAGE}.{file.stem}.{alias.asname or alias.name.split('.')[0]}"
        for file in sorted(package_dir.glob("*.py"))
        for node in ast.parse(file.read_text(encoding="utf-8")).body
        if isinstance(node, (ast.Import, ast.ImportFrom))
        for alias in node.names
        if not outside_allowed(node.module if isinstance(node, ast.ImportFrom) else alias.name)
    )


def outside_allowed(module: str | None) -> bool:
    top = (module or "").split(".")[0]
    return top in (PACKAGE, "builtins") or top in sys.stdlib_module_names


def foreign_uses(root: object) -> list[str]:
    """The names through which what ``root`` builds depends on code outside this package and the
    standard library — code the reader's digest does not name."""
    outside = imported_from_outside()
    return sorted(
        f"{name} → {module_of(value) or type(value).__name__}"
        for name, value in reached(root)
        if name in outside or (module_of(value) is not None and not outside_allowed(module_of(value)))
    )


def test_what_is_derived_is_built_by_code_of_this_package() -> None:
    """Blind A: the derived values are keyed on the chunk builder's closure (``_chunk_digest``), so the code
    that builds them (``_derive_chunk`` and all it reaches) may lie in a module of that closure but nowhere
    else; a helper outside it could change and leave the entries as they were."""
    assert len(reached(chunk_build._derive_chunk)) > 20  # the walk reaches the builder's code (not a vacuous pass)
    assert foreign_uses(chunk_build._derive_chunk) == []
    closure = {file.name for file in derived_cache._builder_closure(PACKAGE_DIR, PACKAGE, "_chunk_build")}
    outside_closure = sorted(
        f"{name} → {module_of(value)}"
        for name, value in reached(chunk_build._derive_chunk)
        if from_package(value) and f"{str(module_of(value)).rpartition('.')[2]}.py" not in closure
    )
    assert outside_closure == []


def a_helper_outside_the_package(node: ast.AST) -> tuple[int, ...]:
    return (getattr(node, "lineno", 0),)


def test_a_helper_outside_the_package_is_named(monkeypatch: pytest.MonkeyPatch) -> None:
    """The negative case of the walk above: a helper of ``_derived`` from another module is named."""
    monkeypatch.setattr(chunk_build, "_definition_lines", a_helper_outside_the_package)
    assert foreign_uses(chunk_build._derive_chunk) == [f"{chunk_build.__name__}._definition_lines → {__name__}"]


def test_a_reader_helper_reached_by_the_builder_is_named(monkeypatch: pytest.MonkeyPatch) -> None:
    """The negative case of the closure check: a helper of a reader module (outside the builder's closure)
    reached from ``_derive_chunk`` is named, as it would change without the chunks' key changing."""
    monkeypatch.setattr(chunk_build, "_definition_lines", pe._qualname_path)
    closure = {file.name for file in derived_cache._builder_closure(PACKAGE_DIR, PACKAGE, "_chunk_build")}
    assert "_program_effects.py" not in closure
    named = [
        name
        for name, value in reached(chunk_build._derive_chunk)
        if from_package(value) and f"{str(module_of(value)).rpartition('.')[2]}.py" not in closure
    ]
    assert f"{chunk_build.__name__}._definition_lines" in named


EXPANSION_STORE = frozenset({"_store_expansion", "_stored_expansion", "_read_expansion"})


def names_used(source: str) -> frozenset[str]:
    """Every name a source reads, assigns, imports or reaches as an attribute."""
    return frozenset(
        name
        for node in ast.walk(ast.parse(source))
        for name in (
            (node.id,) if isinstance(node, ast.Name)
            else (node.attr,) if isinstance(node, ast.Attribute)
            else tuple(alias.name for alias in node.names) if isinstance(node, (ast.Import, ast.ImportFrom))
            else ()
        )
    )


def analyzer_sources() -> dict[str, str]:
    package_dir = Path(str(hy_expansion.__file__)).parent
    return {file.name: file.read_text(encoding="utf-8") for file in sorted(package_dir.glob("*.py"))}


def test_only_the_expansion_module_reads_or_writes_its_store() -> None:
    """The reader called the store's writer, so a
    reader that reshaped a tree (renumbered its gensyms) could store it under a key without the
    reader, and every later reader — a reverted one too — read that shape. A caller asks for a tree
    (``_expansion``); no module but ``hy_expansion`` names the store."""
    used = {name: names_used(text) & EXPANSION_STORE for name, text in analyzer_sources().items() if name != "_hy_expansion.py"}
    assert {name: names for name, names in used.items() if names} == {}
    assert names_used(
        "from doeff_effect_analyzer._hy_expansion import _store_expansion\n"
        "def _expanded(place, expanded):\n    _store_expansion(place, _canonical_gensyms(expanded))\n"
    ) & EXPANSION_STORE == {"_store_expansion"}  # the negative case: blind B's reader is named


def analyzer_imports(source: str) -> frozenset[str]:
    """The modules of the analyzer a source imports, at its top or inside a function."""
    return frozenset(
        module
        for node in ast.walk(ast.parse(source))
        for module in (
            (node.module or "",) if isinstance(node, ast.ImportFrom) else tuple(alias.name for alias in node.names) if isinstance(node, ast.Import) else ()
        )
        if module.split(".")[0] == PACKAGE
    )


def test_the_expansion_module_imports_no_other_module_of_the_analyzer() -> None:
    """The tree is keyed on ``hy_expansion``'s own file: code it took from the reader would decide
    trees without being in their key."""
    assert analyzer_imports(analyzer_sources()["_hy_expansion.py"]) == frozenset()
    assert analyzer_imports(
        "def _expand_hy(source):\n    from doeff_effect_analyzer._program_effects import _canonical_gensyms\n"
    ) == {"doeff_effect_analyzer._program_effects"}  # the negative case


def test_a_type_check_expansion_is_neither_read_from_nor_written_to_a_store(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Blind A, another candidate: inside ``doeff_hy._static_view`` doeff-hy's macros write another
    tree (for type checking). The import side keeps no record of such code; the analyzer neither
    stores such a tree under a plain key nor gives a stored plain tree to such an expansion."""
    from doeff_hy_bytecode_guard._expansion import TYPE_CHECK_EXPANSION

    seen = expansions(monkeypatch)
    pe._compile_hy(SOURCE, "/src/m.hy", "m")  # the positive case: a plain expansion is stored
    assert (len(entries(cache_dir)), len(expansion_entries(cache_dir))) == (1, 1)
    token = TYPE_CHECK_EXPANSION.set(True)
    try:
        a_new_process()
        pe._compile_hy(SOURCE, "/src/m.hy", "m")
        pe._compile_hy(SOURCE.replace("42", "43"), "/src/m.hy", "m")
    finally:
        TYPE_CHECK_EXPANSION.reset(token)
    assert seen == ["m", "m", "m"]
    assert (len(entries(cache_dir)), len(expansion_entries(cache_dir))) == (1, 1)


def import_compiling(root: Path, package: str, files: dict[str, str], monkeypatch: pytest.MonkeyPatch) -> Path:
    """Write ``files`` (name -> text) as the package ``package`` in ``root`` and import its ``m`` — the import's
    compile expands it (a fresh package: no bytecode, no stored code); returns ``m``'s file."""
    directory = root / package
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "__init__.py").write_text("", encoding="utf-8")
    for name, text in files.items():
        (directory / name).write_text(text, encoding="utf-8")
    monkeypatch.syspath_prepend(str(root))
    importlib.invalidate_caches()
    try:
        importlib.import_module(f"{package}.m")
    finally:
        for name in [name for name in sys.modules if name == package or name.startswith(f"{package}.")]:
            sys.modules.pop(name)
    return directory / "m.hy"


def test_a_module_the_import_compiled_is_not_expanded_again(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A changed module was expanded by the session's import and again by the analysis
    (58 % of the closure tests' seconds in the daily run). The import's compile leaves its tree and the macros
    it used; the analysis reads that tree instead of expanding the same source again."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    a_new_process()
    read = pe._compile_hy(SOURCE, str(path), f"{package}.m")
    assert seen == []
    assert ast.dump(read.tree) == ast.dump(hy_expansion._expand_hy(SOURCE, str(path), f"{package}.m").tree)


def test_a_changed_macro_after_the_import_expands_the_module_again(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The tree the import left is read only while the macros it used are this environment's: after the macro changed it
    is not read — the import side's compile writes the tree of the current macros beside it, and that is what is read."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    uses = f"(require {package}.a [answer])\n(setv value (answer))\n"
    path = import_compiling(
        tmp_path, package, {"a.hy": "(defmacro answer [] 1)\n", "m.hy": uses}, monkeypatch
    )
    (path.parent / "a.hy").write_text("(defmacro answer [] 2)\n", encoding="utf-8")
    importlib.invalidate_caches()
    a_new_process()
    read = pe._compile_hy(uses, str(path), f"{package}.m")
    assert seen == []
    assert "value = 2" in ast.unparse(read.tree)
    by_directory: dict[Path, int] = {}
    for tree in import_trees_on.rglob("*.tree"):
        by_directory[tree.parent] = by_directory.get(tree.parent, 0) + 1
    # m's directory: the tree of the old macro and of the new; a's: of its old and its new source (the compile required it)
    assert sorted(by_directory.values()) == [1, 1, 2]


def test_a_module_compiled_by_a_process_without_the_analyzers_variable_is_not_expanded_again(
    import_trees_on: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A job that shares the bytecode store compiles a changed module without
    ``DOEFF_EFFECT_ANALYZER_CACHE`` (the worker does not pass it on), and the daily run then hits that bytecode,
    compiles nothing, and its analysis expanded the same source again. The tree lies in the bytecode store the
    compiling process names, whatever the analyzer's variable was there, and the analysis — with a place of its
    own — reads it from there."""
    seen = expansions(monkeypatch)
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_CACHE", raising=False)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    assert len(list(import_trees_on.rglob("*.tree"))) == 1
    a_new_process()
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(tmp_path / "analyzer"))
    read = pe._compile_hy(SOURCE, str(path), f"{package}.m")
    assert seen == []
    assert ast.dump(read.tree) == ast.dump(hy_expansion._expand_hy(SOURCE, str(path), f"{package}.m").tree)


def test_an_analysis_with_its_cache_off_expands_the_module_itself(
    import_trees_on: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """``DOEFF_EFFECT_ANALYZER_CACHE=off`` keeps each analysis expanding for itself — the trees an import left are
    not read."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    a_new_process()
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", "off")
    pe._compile_hy(SOURCE, str(path), f"{package}.m")
    assert seen == [f"{package}.m"]


@pytest.mark.parametrize("store", ["off", None])
def test_an_import_leaves_no_tree_when_no_bytecode_store_is_named(
    real_import_trees: None, store: str | None, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A store that is off or not named (the user's default cache) gets no tree, and the analyzer's own place
    (``cache_dir`` names it) does not take the store's place."""
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    if store is None:
        monkeypatch.delenv("DOEFF_HY_CODE_STORE", raising=False)
    else:
        monkeypatch.setenv("DOEFF_HY_CODE_STORE", store)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    assert not list(tmp_path.rglob("*.tree"))
    assert not list(tmp_path.rglob("import-trees"))


def test_a_patch_version_update_keeps_the_place_of_the_trees(monkeypatch: pytest.MonkeyPatch) -> None:
    """The place is keyed by Python's minor version, not the patch: 3.14.3 -> 3.14.7 reads the same trees,
    3.14 -> 3.15 and a free-threaded build do not."""

    def place(version: tuple[int, int, int], flags: str) -> Path:
        monkeypatch.setattr(sys, "version_info", SimpleNamespace(major=version[0], minor=version[1], micro=version[2]))
        monkeypatch.setattr(sys, "abiflags", flags, raising=False)
        return hy_expansion._expansion_key("(print 1)", "m").place(Path("/x"))

    assert place((3, 14, 3), "t") == place((3, 14, 7), "t")
    assert place((3, 14, 3), "t") != place((3, 15, 0), "t")
    assert place((3, 14, 3), "t") != place((3, 14, 3), "")


def trees_in(store: Path, module_name: str, source: str = SOURCE) -> list[Path]:
    """The import trees of ``source`` as ``module_name`` in a bytecode store — those in the directory of its code (an import
    may compile other modules too, such as the macros it requires when they were not loaded yet)."""
    from doeff_hy_bytecode_guard import _code_store as code_store
    from doeff_hy_bytecode_guard._loader_hooks import hy_store_key

    directory = Path(code_store.entry_path(str(store), hy_store_key(module_name, source.encode("utf-8")), ""))
    return sorted(directory.glob("*.tree"))


@dataclass(frozen=True)
class FellOut:
    """A module whose tree fell out of the store: its name and the directory it is imported from."""

    name: str
    path: Path


def a_module_whose_tree_fell_out(store: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> FellOut:
    """A module the import compiled with the store named (its code and its tree are there), whose tree then fell out of
    the store while its code stayed — the shape of the copy of the store a borrowed machine starts from."""
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    [tree] = trees_in(store, f"{package}.m")
    assert list(tree.parent.glob("*.code")), "the tree lies next to the code of the same source"
    tree.unlink()
    a_new_process()
    return FellOut(name=f"{package}.m", path=path)


def test_a_tree_that_fell_out_of_the_store_is_written_by_the_import_side_and_read(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """A code hit at import compiles nothing, so nothing wrote the tree again, and every cold analysis expanded the module
    (19 modules of a closure test). Now the analysis has the import side's compile entry write it into the code's directory
    and reads it from there — no expansion here, and a later analysis with another cache of its own reads the same tree."""
    seen = expansions(monkeypatch)
    fell_out = a_module_whose_tree_fell_out(import_trees_on, tmp_path, monkeypatch)
    name, path = fell_out.name, fell_out.path
    read = pe._compile_hy(SOURCE, str(path), name)
    assert seen == []
    [tree] = trees_in(import_trees_on, name)
    assert list(tree.parent.glob("*.code"))
    assert expansion_entries(cache_dir) == [], "the analyzer keeps no copy of the import's tree"
    assert ast.dump(read.tree) == ast.dump(hy_expansion._expand_hy(SOURCE, str(path), name).tree)
    a_new_process()
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(tmp_path / "another-cache"))
    pe._compile_hy(SOURCE, str(path), name)
    assert seen == [name]  # only the comparison above expanded
    assert "no import tree" not in capsys.readouterr().err


def test_the_analyzer_never_writes_the_import_tree_itself(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """When the import side cannot leave the tree (the store does not take it), the analysis names the module, its file and the
    reason on stderr and expands by itself — keeping that tree in its own place, never in the import side's."""
    from doeff_hy_bytecode_guard import _code_store as code_store

    seen = expansions(monkeypatch)
    fell_out = a_module_whose_tree_fell_out(import_trees_on, tmp_path, monkeypatch)
    name, path = fell_out.name, fell_out.path
    monkeypatch.setattr(code_store, "add_tree", lambda *_: "cannot place it: read-only")
    pe._compile_hy(SOURCE, str(path), name)
    assert seen == [name]
    assert trees_in(import_trees_on, name) == []
    assert len(expansion_entries(cache_dir)) == 1
    [line] = [line for line in capsys.readouterr().err.splitlines() if "no import tree" in line]
    assert name in line
    assert str(path) in line
    assert "left no readable tree" in line


def test_a_broken_tree_is_named_and_written_again(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """A broken tree is named and removed, and the import side writes it again — the analysis does not expand."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": SOURCE}, monkeypatch)
    [tree] = trees_in(import_trees_on, f"{package}.m")
    tree.write_bytes(tree.read_bytes()[:-7])
    a_new_process()
    pe._compile_hy(SOURCE, str(path), f"{package}.m")
    assert seen == []
    assert "broken" in capsys.readouterr().err
    assert len(trees_in(import_trees_on, f"{package}.m")) == 1


# --------------------------------------------------------------------------- a cold analysis decodes the definitions it follows

# A module of one small def the analysis follows and others it does not; ``big`` holds most of the nodes.
FOLLOWED = (
    "(setv LIMIT 3)\n"
    "(defn small [x] (+ x LIMIT))\n"
    "(defn big [items]\n"
    + "".join(f"  (setv v{n} (+ (len items) {n} (* {n} LIMIT) (max {n} 1 2 3)))\n" for n in range(60))
    + "  v0)\n"
    "(defn other [y] (- y 1))\n"
    "(setv handler (fn [effect k] (+ effect k)))\n"
)


def _nodes_in(value: object) -> int:
    """The syntax nodes in an unpickled value (a tree, a statement, or a list or tuple of them)."""
    if isinstance(value, ast.AST):
        return sum(1 for _ in ast.walk(value))
    if isinstance(value, (list, tuple)):
        return sum(_nodes_in(item) for item in value)
    return 0


def nodes_unpickled(monkeypatch: pytest.MonkeyPatch) -> list[int]:
    """Count the syntax nodes the import side's reader unpickles (whatever the format: the whole tree, or a part of it)."""
    from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees

    counted: list[int] = []
    real = expansion_trees.pickle

    def load(handle: typing.Any) -> object:
        value = real.load(handle)
        counted.append(_nodes_in(value))
        return value

    def loads(data: typing.Any) -> object:
        value = real.loads(data)
        counted.append(_nodes_in(value))
        return value

    monkeypatch.setattr(expansion_trees, "pickle", SimpleNamespace(**{**vars(real), "load": load, "loads": loads}))
    return counted


def test_a_cold_analysis_decodes_the_definitions_it_follows_and_not_the_rest_of_the_module(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Reading the import trees was the largest part of a cold closure test (591 modules, about 4 million nodes unpickled
    whole: 9.2 to 16.2 s of the patrol closure test), while about a quarter of the nodes lie in definitions the analysis never
    follows. With an empty analyzer cache, finding one def decodes at most that definition and the module's prelude — not ``big``."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": FOLLOWED}, monkeypatch)
    whole = hy_expansion._expand_hy(FOLLOWED, str(path), f"{package}.m").tree
    seen.clear()
    small = next(statement for statement in whole.body if isinstance(statement, ast.FunctionDef) and statement.name == "small")
    prelude = [statement for statement in whole.body if not isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))]
    bound = _nodes_in(small) + _nodes_in(prelude)
    total = _nodes_in(whole.body)
    a_new_process()
    counted = nodes_unpickled(monkeypatch)
    read = pe._compile_hy(FOLLOWED, str(path), f"{package}.m")
    found = read.find(function_at("small", line=small.lineno, params=chunk_build._definition_params(small)))
    assert found is not None and ast.dump(found) == ast.dump(small)
    assert seen == []
    print(f"nodes unpickled: {sum(counted)} (bound {bound}: small {_nodes_in(small)} + prelude {_nodes_in(prelude)}; whole {total})")
    assert sum(counted) <= bound < total // 2


def test_a_cold_analysis_decodes_each_part_of_a_tree_once(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Following several definitions of one module, one found inside the prelude, and then asking for the whole tree
    (``module_ast``), reads the module's table once and decodes each part at most once — the prelude is not decoded again
    for each definition, and the whole tree is put together from the parts already decoded."""
    from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees

    package = f"imported_{uuid.uuid4().hex[:8]}"
    path = import_compiling(tmp_path, package, {"m.hy": FOLLOWED}, monkeypatch)
    whole = hy_expansion._expand_hy(FOLLOWED, str(path), f"{package}.m").tree
    a_new_process()
    reads = expansion_trees.read_statistics()
    modules, before = reads.modules, dict(reads.decoded)
    read = pe._compile_hy(FOLLOWED, str(path), f"{package}.m")
    for qualname, node in functions_named(whole):
        if qualname in ("small", "other", "<lambda>"):
            assert read.find(function_at(qualname, line=node.lineno, params=chunk_build._definition_params(node))) is not None
    assert ast.dump(read.tree) == ast.dump(whole)
    decoded = {part: count - before.get(part, 0) for part, count in reads.decoded.items() if count != before.get(part, 0)}
    print(f"tables read {reads.modules - modules}, parts decoded {sum(decoded.values())}, distinct {len(decoded)}: {sorted(map(str, (p for _, p in decoded)))}")
    assert reads.modules - modules == 1
    assert sum(decoded.values()) / len(decoded) == 1.00
    assert {part for _, part in decoded} == {"prelude", 0, 1, 2}


def test_a_tree_of_the_previous_format_is_read_whole_named_and_not_expanded(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """While a machine holds only the trees an older import side wrote (tree tag 3 — the whole tree in one pickle), the
    analysis neither expands the module nor has the import side compile it: the tree is read whole, one line names the
    module, and the import side writes it again in the current format, which the next cold analysis decodes by definition."""
    from doeff_hy_bytecode_guard import _code_store as code_store
    from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees

    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    name = f"{package}.m"
    path = import_compiling(tmp_path, package, {"m.hy": FOLLOWED}, monkeypatch)
    [current] = trees_in(import_trees_on, name, FOLLOWED)
    with current.open("rb") as handle:
        macros = pickle.load(handle)
    whole = expansion_trees.read_import_tree(name, FOLLOWED)
    assert whole is not None
    previous = current.with_name(current.name.replace(expansion_trees._format_mark(), expansion_trees._previous_format_mark()))
    previous.write_bytes(pickle.dumps(macros) + __import__("zlib").compress(pickle.dumps(whole.tree)))
    current.unlink()
    compiled = mock.patch.object(expansion_trees, "import_tree_by_compiling", side_effect=AssertionError("compiled again"))
    a_new_process()
    capsys.readouterr()
    with compiled:
        read = pe._compile_hy(FOLLOWED, str(path), name)
        assert ast.dump(read.tree) == ast.dump(whole.tree)
    assert seen == []
    [line] = [line for line in capsys.readouterr().err.splitlines() if "previous format" in line]
    assert name in line
    assert len([tree for tree in trees_in(import_trees_on, name, FOLLOWED) if tree.name.endswith(expansion_trees._format_mark() + code_store.TREE_SUFFIX)]) == 1
    a_new_process()
    shutil.rmtree(cache_dir)
    again = pe._compile_hy(FOLLOWED, str(path), name)
    small = next(node for qualname, node in functions_named(whole.tree) if qualname == "small")
    assert again.find(function_at("small", line=small.lineno, params=chunk_build._definition_params(small))) is not None
    assert "previous format" not in capsys.readouterr().err


def test_a_part_found_broken_while_a_chunk_is_built_is_named_and_read_again(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """A part is decoded when its definition is first followed, after the entry was read: one found broken then is named and
    removed, the import side writes the tree again, and the analysis goes on with it — it neither expands nor reads a wrong tree."""
    from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees

    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    name = f"{package}.m"
    path = import_compiling(tmp_path, package, {"m.hy": FOLLOWED}, monkeypatch)
    whole = hy_expansion._expand_hy(FOLLOWED, str(path), name).tree
    seen.clear()
    [entry] = trees_in(import_trees_on, name, FOLLOWED)
    with entry.open("rb") as handle:
        pickle.load(handle)
        table = pickle.load(handle)
        head = handle.tell()
    raw = bytearray(entry.read_bytes())
    start, length, _ = table.fragments[0]
    raw[head + start + length // 2] ^= 0xFF
    entry.write_bytes(bytes(raw))
    a_new_process()
    capsys.readouterr()
    read = pe._compile_hy(FOLLOWED, str(path), name)
    small = next(node for qualname, node in functions_named(whole) if qualname == "small")
    found = read.find(function_at("small", line=small.lineno, params=chunk_build._definition_params(small)))
    assert found is not None and ast.dump(found) == ast.dump(small)
    assert seen == []
    err = capsys.readouterr().err
    assert "broken" in err and str(entry) in err
    assert isinstance(expansion_trees.read_import_tree(name, FOLLOWED), expansion_trees.ImportTree)


def test_a_loaded_module_is_left_as_it_was_when_its_tree_is_written(
    import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The analyzer reads the loaded module's values; the import side's compile for the tree runs in a scratch module, so the loaded
    module's macro table and functions are the same objects after it."""
    seen = expansions(monkeypatch)
    package = f"imported_{uuid.uuid4().hex[:8]}"
    directory = tmp_path / package
    directory.mkdir()
    (directory / "__init__.py").write_text("", encoding="utf-8")
    text = "(defmacro twice [x] `(+ ~x ~x))\n(defn answer [] (twice 21))\n"
    (directory / "m.hy").write_text(text, encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    importlib.invalidate_caches()
    loaded = importlib.import_module(f"{package}.m")
    for name in [name for name in sys.modules if name == package or name.startswith(f"{package}.")]:
        monkeypatch.setitem(sys.modules, name, sys.modules[name])  # removed again at the end of the test
    for tree in trees_in(import_trees_on, f"{package}.m", text):
        tree.unlink()
    table, table_items, function = vars(loaded)["_hy_macros"], dict(vars(loaded)["_hy_macros"]), loaded.answer
    a_new_process()
    pe._compile_hy(text, str(directory / "m.hy"), f"{package}.m")
    assert seen == []
    assert vars(loaded)["_hy_macros"] is table
    assert vars(loaded)["_hy_macros"] == table_items
    assert loaded.answer is function
    assert loaded.answer() == 42
    assert sys.modules[f"{package}.m"] is loaded


@pytest.mark.parametrize("why", ["store-unset", "store-empty", "store-off", "cache-off", "type-check"])
def test_where_no_tree_is_asked_for_the_analysis_expands_and_writes_no_tree(
    why: str, import_trees_on: Path, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """The analysis expands by itself, as before, and neither the import side nor it writes a tree (nor into the default
    cache) — with no bytecode store named, with the analyzer's cache off, and for a type-checking expansion."""
    from doeff_hy_bytecode_guard._expansion import TYPE_CHECK_EXPANSION

    seen = expansions(monkeypatch)
    fell_out = a_module_whose_tree_fell_out(import_trees_on, tmp_path, monkeypatch)
    name, path = fell_out.name, fell_out.path
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    if why == "store-unset":
        monkeypatch.delenv("DOEFF_HY_CODE_STORE")
    elif why in ("store-empty", "store-off"):
        monkeypatch.setenv("DOEFF_HY_CODE_STORE", "" if why == "store-empty" else "off")
    elif why == "cache-off":
        monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", "off")
    token = TYPE_CHECK_EXPANSION.set(why == "type-check")
    try:
        pe._compile_hy(SOURCE, str(path), name)
    finally:
        TYPE_CHECK_EXPANSION.reset(token)
    assert seen == [name]
    assert trees_in(import_trees_on, name) == []
    assert list((tmp_path / "xdg").rglob("*.tree")) == []
    assert "no import tree" not in capsys.readouterr().err


# --------------------------------------------------------------------------- chunks built when asked for

MANY = """
(defn alpha [x] (+ x 1))
(defn beta [y]
  (defn inner [z] z)
  (inner y))
(defn gamma [w] w)
"""


def node_name(node: ast.AST) -> str:
    return "<lambda>" if isinstance(node, ast.Lambda) else typing.cast(typing.Any, node).name


@dataclass(frozen=True)
class Reads:
    """The defs whose body facts this process builds, and the defs of each dispatch reading it builds."""

    facts: list[str]
    dispatched: list[list[str]]


def facts_and_dispatch_read(monkeypatch: pytest.MonkeyPatch) -> Reads:
    """The defs whose body facts and dispatch reading this process builds (by name)."""
    facts: list[str] = []
    dispatched: list[list[str]] = []
    real_facts, real_dispatch = chunk_build._body_facts, chunk_build.read_dispatch

    def counting_facts(function: ast.AST) -> object:
        facts.append(node_name(function))
        return real_facts(function)

    def counting_dispatch(functions: Iterable[ast.AST]) -> object:
        functions = list(functions)
        dispatched.append([node_name(function) for function in functions])
        return real_dispatch(functions)

    for module in (pe, chunk_build):  # the facts a chunk is built with, and those the reader asks for
        monkeypatch.setattr(module, "_body_facts", counting_facts)
    monkeypatch.setattr(chunk_build, "read_dispatch", counting_dispatch)
    return Reads(facts=facts, dispatched=dispatched)


def test_a_cold_entry_builds_and_writes_only_the_chunk_of_the_definition_asked_for(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A cold entry built what is derived from every top-level definition of every module reached — 46.0 s and
    83.6 s of the two closure tests' cold runs, while the analysis followed half of the chunks. Reaching the
    module builds nothing; finding ``beta`` builds the facts and the dispatch reading of ``beta`` and the def
    nested in it, and writes its chunk alone — ``alpha`` and ``gamma`` are neither built nor written."""
    reads = facts_and_dispatch_read(monkeypatch)
    facts, dispatched = reads.facts, reads.dispatched
    read = pe._compile_hy(MANY, "/src/many.hy", "many")
    assert (facts, dispatched) == ([], [])
    beta = dict(functions_named(read.tree))["beta"]
    assert read.find(function_at("beta", line=beta.lineno, params=("y",))) is beta
    assert "beta" in facts and set(facts) <= {"beta", "inner"}, facts
    assert dispatched == [["beta", "inner"]], dispatched
    (entry,) = entries(cache_dir)
    assert chunk_files(entry) == ["1.pickle"]


def test_with_the_variable_unset_the_entry_lies_in_the_user_cache_and_holds_only_the_chunk_asked_for(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Without ``DOEFF_EFFECT_ANALYZER_CACHE`` the entries lie under the XDG cache base, built the same lazy way:
    finding ``beta`` writes its chunk alone."""
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_CACHE", raising=False)
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    read = pe._compile_hy(MANY, "/src/many.hy", "many")
    beta = dict(functions_named(read.tree))["beta"]
    assert read.find(function_at("beta", line=beta.lineno, params=("y",))) is beta
    (entry,) = entries(tmp_path / "xdg" / "doeff-effect-analyzer" / "hy-trees")
    assert chunk_files(entry) == ["1.pickle"]


DUPLICATES = """
(defn twice [x] x)
(defn other [y]
  (defn twice [z] z)
  (twice y))
(defn twice [x y]
  (defn helper [a] a)
  (helper x))
(defn twice [x]
  (defn helper [b] b)
  (defn helper [c d] c)
  (helper x))
(setv twice-lambda (fn [p] p))
(defclass Holder []
  (defn twice [self] self))
"""


def placed(node: ast.AST | None) -> str | None:
    """A def with its place in the source (a def read from a chunk file is another node than the tree's)."""
    return None if node is None else ast.dump(node, include_attributes=True)


def test_the_def_found_among_the_chunks_is_the_one_the_whole_tree_finds(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The index of an entry names the chunks of each top-level name, and a def is chosen among the chunks of
    its name: with a name defined at the top level three times, defined again inside another def and in a
    class, with nested defs of one name and a top-level lambda, every def is found — cold (the chunks built
    as they are asked for) and warm (read from their files) — as ``_find_function`` finds it in the whole tree,
    for its own line and parameters and for others."""
    first = pe._compile_hy(DUPLICATES, "/src/dups.hy", "dups")
    whole = first.tree
    named = functions_named(whole)
    assert sum(1 for qualname, _ in named if qualname == "twice") == 3
    assert {"other.twice", "Holder.twice", "<lambda>"} <= {qualname for qualname, _ in named}
    asked = [
        function_at(qualname, line=line, params=params)
        for qualname, node in named
        for line in (node.lineno - 1, node.lineno, node.lineno + 1, node.lineno + 4)
        for params in (chunk_build._definition_params(node), ("other",))
    ] + [function_at("nowhere", line=1, params=())]
    expected = [pe._find_function(whole, function) for function in asked]
    assert [first.find(function) for function in asked] == expected  # the very nodes of the tree, cold
    a_new_process()
    read = pe._compile_hy(DUPLICATES, "/src/dups.hy", "dups")
    assert [placed(read.find(function)) for function in asked] == [placed(node) for node in expected]


def test_a_name_no_top_level_definition_has_builds_no_chunk(cache_dir: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """A qualname whose first part names no top-level definition is not found, and nothing is built for it."""
    built = derivations(monkeypatch)
    read = pe._compile_hy(MANY, "/src/many.hy", "many")
    assert read.find(function_at("nowhere", line=2, params=("x",))) is None
    assert read.find(function_at("nowhere.alpha", line=2, params=("x",))) is None
    assert built == []
    (entry,) = entries(cache_dir)
    assert chunk_files(entry) == []


def test_an_entry_of_other_macros_or_of_the_older_shape_builds_no_chunk_it_is_not_asked_for(
    cache_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An index of other macros (the record is not this environment's) and an entry of the shape before v11
    (one file of the record, the index and every chunk) are the miss of the entry: a new index is written and
    a chunk is built only when it is asked for."""
    first = pe._compile_hy(MANY, "/src/many.hy", "many")
    (entry,) = entries(cache_dir)
    (entry.parent / f"{entry.name}.pickle").write_bytes(b"an entry of v10")  # the older shape, beside it
    from doeff_hy_bytecode_guard import _loader_hooks as loader_hooks

    with monkeypatch.context() as other_macros:
        other_macros.setattr(loader_hooks, "record_is_current_here", lambda record: False)
        assert derived_cache._read_index(entry) is None
        assert derived_cache._find_cached_tree(entry.parent, pe._TREE_READING, lambda: first.tree) is None
    shutil.rmtree(entry)  # the older shape alone is left
    a_new_process()
    built = derivations(monkeypatch)
    read = pe._compile_hy(MANY, "/src/many.hy", "many")
    assert built == []
    gamma = dict(functions_named(read.tree))["gamma"]
    assert read.find(function_at("gamma", line=gamma.lineno, params=("w",))) is gamma
    assert built == ["gamma"]
    assert chunk_files(entry) == ["2.pickle"]


TWO_ASKS = """
(require doeff-hy.macros [defk <-])
(import doeff_core_effects._effects [Ask])

(defk unfollowed [x] {:pre [(: x int)] :post [(: % int)]} (+ x 1))

(defk asks [conv]
  {:pre [(: conv str)] :post [(: % str)]}
  (<- who str (Ask "worker"))
  (+ conv who))
"""


class _Refusing:
    """``pickle`` as ``derived_cache`` sees it, whose ``dump`` raises ``error`` (the rest is pickle's)."""

    def __init__(self, error: BaseException) -> None:
        self._error = error

    def dump(self, *_: object, **__: object) -> None:
        raise self._error

    def __getattr__(self, name: str) -> object:
        return getattr(pickle, name)


@pytest.mark.parametrize("how", ["off", "unwritable", "pickling-error", "recursion-error", "warm"])
def test_every_way_the_entry_is_not_written_or_read_answers_the_same(
    how: str, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Whether the cache is off, its directory cannot be written, a chunk or an index cannot be pickled
    (``PicklingError``, ``RecursionError``) or the entry is read warm, the analysis answers what the cold
    entry answered."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    name = f"tree_ways_{uuid.uuid4().hex[:8]}"
    file = written_file(tmp_path / "checkout", f"{name}.hy", TWO_ASKS)
    cold = analyzed_from(file, monkeypatch)
    assert [use.effect.__name__ for use in cold.effects] == ["Ask"]
    derived_cache.written()  # the cold analysis' files are on disk before the cache is changed under it
    if how == "off":
        monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", "off")
    elif how == "unwritable":
        blocked = tmp_path / "a-file"
        blocked.write_text("not a directory", encoding="utf-8")
        monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(blocked))
    elif how == "pickling-error":
        shutil.rmtree(cache_dir)
        monkeypatch.setattr(derived_cache, "pickle", _Refusing(pickle.PicklingError("refused")))
    elif how == "recursion-error":
        shutil.rmtree(cache_dir)
        monkeypatch.setattr(derived_cache, "pickle", _Refusing(RecursionError("too deep")))
    again = analyzed_from(file, monkeypatch)
    assert the_answer(again) == the_answer(cold)
    if how in ("pickling-error", "recursion-error"):
        assert all(chunk_files(entry) == [] for entry in entries(cache_dir))
        assert not list(cache_dir.glob("*/*/*.tmp")), "a temporary file was left"


def raising_when_asked_by(caller: str, real: Callable[..., object], hits: list[str]) -> Callable[..., object]:
    """``real``, raising when ``caller`` calls it (and answering everyone else) — a def that cannot be read while
    its chunk is built, but is read when followed."""

    def maybe_raising(*args: object) -> object:
        if sys._getframe(1).f_code.co_name == caller:
            hits.append(caller)
            raise ValueError(f"cannot be read by {caller}")
        return real(*args)

    return maybe_raising


@pytest.mark.parametrize("how", ["facts-unreadable", "dispatch-unreadable", "chunk-unbuilt", "warm-not-walked"])
def test_every_fallback_of_a_chunk_answers_what_the_whole_tree_answers(
    how: str, cache_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The fallbacks of building and reading a chunk: a def whose facts or dispatch reading
    raise while its chunk is built is left out of the chunk and read when followed (``except Exception``); a chunk
    that cannot be built (``RecursionError`` — ``_built`` gives None) makes ``find`` choose the def from the whole
    tree (``_find_function``); a def read from a chunk (the warm read) is not walked again — what the readers
    ask of its body is sorted from the list the chunk gave (``_body_kinds``). Each is taken here — counted, not assumed — and the analysis answers what it answers
    with the cache off, the same effects in the same order."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", "off")
    name = f"tree_fallback_{uuid.uuid4().hex[:8]}"
    file = written_file(tmp_path / "checkout", f"{name}.hy", TWO_ASKS)
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", "off")
    whole = analyzed_from(file, monkeypatch)
    assert [use.effect.__name__ for use in whole.effects] == ["Ask"]
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(cache_dir))
    hits: list[str] = []
    if how == "facts-unreadable":
        monkeypatch.setattr(chunk_build, "_body_facts", raising_when_asked_by("_derive_chunk", chunk_build._body_facts, hits))
    elif how == "dispatch-unreadable":
        monkeypatch.setattr(
            chunk_build, "_clause_functions", raising_when_asked_by("read_dispatch", chunk_build._clause_functions, hits)
        )
    elif how == "chunk-unbuilt":

        def unbuildable(root: ast.AST) -> chunk_build._Chunk:
            hits.append("derive")
            raise RecursionError("too deep")

        real_find = pe._find_function
        monkeypatch.setattr(pe, "_derive_chunk", unbuildable)
        monkeypatch.setattr(pe, "_find_function", lambda tree, function: hits.append("whole tree") or real_find(tree, function))
    else:
        assert the_answer(analyzed_from(file, monkeypatch)) == the_answer(whole)  # the cold run writes the entry
        adopted: set[int] = set()
        real_adopt, real_walk = pe._TreeReading.adopt, body_walk._walk_body

        def adopting(reading: pe._TreeReading, chunk: chunk_build._Chunk) -> None:
            hits.append("adopted")
            adopted.update(id(function) for function, _ in chunk.body_nodes)
            real_adopt(reading, chunk)

        monkeypatch.setattr(pe._TreeReading, "adopt", adopting)
        monkeypatch.setattr(
            body_walk, "_walk_body", lambda f: (id(f) in adopted and hits.append("walked again")) or real_walk(f)
        )
    answered = analyzed_from(file, monkeypatch)
    assert the_answer(answered) == the_answer(whole)
    assert [use.effect.__name__ for use in answered.effects] == [use.effect.__name__ for use in whole.effects]
    expected = {
        "facts-unreadable": {"_derive_chunk"},
        "dispatch-unreadable": {"read_dispatch"},
        "chunk-unbuilt": {"derive", "whole tree"},
        "warm-not-walked": {"adopted"},
    }[how]
    assert set(hits) == expected, hits
    if how in ("facts-unreadable", "dispatch-unreadable"):
        assert any(chunk_files(entry) for entry in entries(cache_dir))  # the chunk without the def was written
