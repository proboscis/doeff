"""Test the one-walk rebuild of the tree after macro expansion (doeff_hy_bytecode_guard._tree_rebuild).

Hy 1.3.1's ``Sequence.replace(call, recursive=True)`` copies each child's subtree with ``as_model`` and then calls ``replace`` on the copy,
which copies the grandchildren again -- the work is the size of the tree times its depth. The replacement makes the same copy in one walk.
These tests pin down: the answer is the same as Hy's own (types, extra fields, positions, which leaves are shared, errors), a nested tree is
copied once per node, the entries of the bytecode guard put it in place whether or not Hy is already loaded, another Hy version keeps Hy's code
and says so, and uninstall puts Hy's code back. The copy skips around each macro call and in the reader answer what Hy's own functions answer
and build no copy of a tree that is already the copy.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
import textwrap
import types
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from functools import cache
from pathlib import Path
from typing import TypeVar

import hy
import hy.compiler
import hy.errors
import hy.macros
import pytest
from doeff_hy_bytecode_guard import _loader_hooks as loader_hooks
from doeff_hy_bytecode_guard import _records as records
from doeff_hy_bytecode_guard import _tree_rebuild as tree_rebuild
from hy import models
from hy.reader.hy_reader import HyReader

ROOT = Path(__file__).resolve().parents[3]
LOCK_READER = ROOT / "scripts" / "semgrep_locked.py"
DOEFF_HY_PYPROJECT = Path(__file__).resolve().parents[1] / "pyproject.toml"
_T = TypeVar("_T")
POSITIONS = ("_start_line", "_end_line", "_start_column", "_end_column")


@cache
def _locked_hy_version() -> str:
    spec = importlib.util.spec_from_file_location("semgrep_locked", LOCK_READER)
    assert spec is not None
    assert spec.loader is not None
    reader = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(reader)
    return reader.locked_version(ROOT, "hy")


@pytest.fixture(autouse=True)
def _one_walk_in_place() -> Iterator[None]:
    """Each test starts with the one walk in place (the state every entry of the guard leaves) and ends the same way."""
    assert tree_rebuild.install()
    yield
    tree_rebuild.install()


def _without_one_walk(build: Callable[[], _T]) -> _T:
    """build() with Hy's own Sequence.replace, as_model and replace_hy_obj (the state before the one walk), then all of them again."""
    tree_rebuild.uninstall()
    try:
        assert not tree_rebuild.installed()
        assert not tree_rebuild.copies_skipped()
        return build()
    finally:
        assert tree_rebuild.install()
        assert tree_rebuild.copies_skipped()


def _with_one_walk_only(build: Callable[[], _T]) -> _T:
    """build() with the one walk but Hy's own as_model and replace_hy_obj in hy.macros, Hy's own HyReader.fill_pos and Hy's own
    Symbol.__new__ (main before the copies were skipped) -- Hy's own functions are read where uninstall puts them back."""
    tree_rebuild.uninstall()
    assert _hys_own_fill_pos()
    assert _hys_own_symbol_new()
    fill_pos, symbol_new = vars(HyReader)["fill_pos"], vars(models.Symbol)["__new__"]
    compile_atom = vars(hy.compiler.HyASTCompiler)["compile_atom"]
    try:
        assert tree_rebuild.install()
        hy.macros.as_model = models.as_model
        hy.macros.replace_hy_obj = models.replace_hy_obj
        HyReader.fill_pos = fill_pos
        models.Symbol.__new__ = symbol_new
        hy.compiler.HyASTCompiler.compile_atom = compile_atom
        assert tree_rebuild.installed()
        assert not tree_rebuild.copies_skipped()
        return build()
    finally:
        assert tree_rebuild.install()
        assert tree_rebuild.copies_skipped()


# ---------------------------------------------------------------------------
# The answer is Hy's answer


def _shape(value: object, inputs: dict[int, str]) -> object:
    """A comparable picture of a model tree: type, own positions, extra fields, children -- and for leaves whether the answer is the input object
    at the same place (Hy fills positions of model leaves in place and shares them)."""
    own = tuple((name, vars(value)[name]) for name in POSITIONS if name in vars(value)) if hasattr(value, "__dict__") else ()
    if isinstance(value, models.Sequence):
        extras = tuple((name, getattr(value, name)) for name in value._extra_kwargs)  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType, reportUnknownVariableType]
        return (type(value).__name__, own, extras, tuple(_shape(child, inputs) for child in value))
    return (type(value).__name__, repr(value), own, inputs.get(id(value)))


def _leaf_places(value: object, place: str = "") -> dict[int, str]:
    """id -> place of every leaf model of the input tree (so the picture can say which answer leaves are the input's own objects)."""
    if isinstance(value, models.Sequence | list | tuple):
        found: dict[int, str] = {}
        for index, child in enumerate(value):  # pyright: ignore[reportUnknownArgumentType, reportUnknownVariableType]
            found.update(_leaf_places(child, f"{place}/{index}"))
        return found
    return {id(value): place} if isinstance(value, models.Object) else {}


def _call() -> models.Object:
    return hy.read("\n\n   (the-macro-call  a  b)")


def _trees() -> dict[str, Callable[[], object]]:
    """Fresh inputs (Hy fills leaf positions in place, so each side builds its own): reader trees with positions, synthesized nodes without,
    raw Python values a macro splices in, and every sequence type including the ones with extra fields."""
    expression, symbol = models.Expression, models.Symbol

    def nested() -> object:
        tree: object = symbol("x")
        for level in range(12):
            tree = expression([symbol("f"), tree, models.Integer(level), [True, None, 1.5, "s"]])
        return tree

    def mixed() -> object:
        user = hy.read('(do (setv c (// x 0)) [1 2 {:a #{3}}] #(4 5) f"a{b !r :>{w}}c")')
        synthesized = expression([symbol("setv"), symbol("result"), expression([symbol("+"), user, models.Integer(1)])])
        return expression([symbol("do"), synthesized, user, models.List([user[1]]), ("raw", [models.Keyword("k"), 2])])

    def partly_located() -> object:
        located = expression([symbol("g"), symbol("y")])
        located.start_line, located.start_column = 7, 3  # only the start, as a macro that copies some fields would leave it
        return expression([symbol("h"), located, models.Dict([models.Keyword("k"), expression([symbol("q")])])])

    def components() -> object:
        fstring = hy.read('f"{x !r :{w}} and {(+ 1 2)}"')
        component = fstring[0]
        assert isinstance(component, models.FComponent)
        return expression([symbol("print"), fstring, models.FComponent([expression([symbol("inner"), symbol("z")])], conversion="r"), component])

    def template() -> object:
        return hy.read('(print t"v={(f x)!s}")')

    return {"nested": nested, "mixed": mixed, "partly-located": partly_located, "components": components, "template": template}


@pytest.mark.parametrize("name", sorted(_trees()))
@pytest.mark.parametrize("entry", ["replace_hy_obj", "Sequence.replace"])
def test_the_one_walk_answers_what_hys_own_rebuild_answers(name: str, entry: str) -> None:
    build = _trees()[name]

    def answer() -> object:
        tree, call = build(), _call()
        inputs = _leaf_places(tree)
        if entry == "replace_hy_obj":
            result = models.replace_hy_obj(tree, call)
        else:
            model = models.as_model(tree)
            inputs.update(_leaf_places(model))
            result = model.replace(call)
        return _shape(result, inputs)

    assert answer() == _without_one_walk(answer)


def test_only_children_without_a_position_take_the_calls_position() -> None:
    """The meaning _positions.hy's locate-synthesized relies on: a positioned child keeps its own position, an unpositioned one takes the call's."""
    user = hy.read("\n(f x)")
    synthesized = models.Expression([models.Symbol("wrap"), user])
    call = _call()
    result = models.replace_hy_obj(synthesized, call)
    assert isinstance(result, models.Expression)
    assert (result.start_line, result.start_column) == (call.start_line, call.start_column) == (3, 4)
    assert (result[0].start_line, result[1].start_line, result[1][1].start_line) == (3, 2, 2)  # pyright: ignore[reportAttributeAccessIssue]


class _KeepsItself(models.Expression):
    """A sequence subclass defined outside Hy that overrides replace the way FComponent does (the inherited replace, then itself)."""

    def replace(self, other: models.Object, recursive: bool = False) -> _KeepsItself:  # pyright: ignore[reportIncompatibleMethodOverride] -- FComponent's shape
        models.Expression.replace(self, other, recursive)
        return self


def test_a_type_that_overrides_replace_answers_what_hys_own_replace_answers() -> None:
    """FComponent.replace (and a subclass written the same way) calls super().replace and throws the copy away: replace_hy_obj, the overriding
    replace called directly and replace(recursive=False) answer the same with and without the one walk."""

    def answer() -> object:
        component = models.FComponent([models.Symbol("x")], conversion="r")
        keeps = _KeepsItself([models.Symbol("k"), models.Expression([models.Symbol("y")])])
        tree = models.Expression([models.Symbol("f"), component, keeps])
        result = models.replace_hy_obj(tree, _call())
        inner = result[1]  # pyright: ignore[reportUnknownVariableType]
        assert isinstance(inner, models.FComponent)
        assert inner.conversion == "r"  # pyright: ignore[reportAttributeAccessIssue, reportUnknownMemberType]
        direct = keeps.replace(_call(), recursive=True)
        return {
            "tree": _shape(result, _leaf_places(tree)),
            "child is kept": result[2] is keeps,
            "direct is kept": direct is keeps,
            "direct": _shape(direct, {}),
        }

    assert answer() == _without_one_walk(answer)

    def flat() -> str:
        node = models.Expression([models.Symbol("x")]).replace(_call(), recursive=False)
        return f"{node.start_line}:{node.start_column}"

    assert flat() == _without_one_walk(flat) == "3:4"


def _compiled(source: str, module_name: str) -> types.CodeType:
    module = types.ModuleType(module_name)
    tree = hy.compiler.hy_compile(hy.read_many(source, filename=f"<{module_name}>"), module)
    return records.canonical_gensyms(compile(tree, f"<{module_name}>", "exec"))  # gensym numbers depend on how many came before


def _code_picture(code: types.CodeType) -> object:
    return (
        code.co_code,
        tuple(_code_picture(const) if isinstance(const, types.CodeType) else const for const in code.co_consts),
        code.co_linetable,
        tuple(code.co_positions()),
        code.co_names,
        code.co_varnames,
    )


_DOEFF_SOURCE = """\
(require doeff-hy.macros [defk <- do!])
(import doeff [do :as _doeff-do])
(defk divide [x]
  {:pre [(: x int)] :post [(: % int)]}
  (<- y (pure-value x))
  (setv c (// y 0))
  c)
(defn plain [a]
  (let [b (+ a 1)]
    (lfor i (range b) :if (> i 1) f"{i !r}")))
"""


def test_compiled_code_is_the_same_with_and_without_the_one_walk() -> None:
    """Code objects (bytes, constants, line table, positions) of a module that uses doeff-hy's macros (locate-synthesized) are the same."""
    assert _code_picture(_compiled(_DOEFF_SOURCE, "one_walk_doeff")) == _code_picture(
        _without_one_walk(lambda: _compiled(_DOEFF_SOURCE, "one_walk_doeff"))
    )


@pytest.mark.parametrize(
    "source",
    [
        '(defmacro m [] (hy.models.Expression [(hy.models.Symbol "f") (object)]))\n(m)',
        '(defmacro m [] (hy.models.Expression [(hy.models.Symbol "setv") 1 2]))\n\n  (m)',
        '(defmacro m [] (setv l []) (.append l l) (hy.models.Expression [(hy.models.Symbol "f") l]))\n(m)',
    ],
    ids=["unwrappable-value", "bad-synthesized-form", "self-referential-list"],
)
def test_compile_errors_have_the_same_type_and_text(source: str) -> None:
    def failure() -> dict[str, str]:
        with pytest.raises(hy.errors.HyLanguageError) as raised:
            _compiled(source, "one_walk_failure")
        return {
            "type": type(raised.value).__name__,
            "text": re.sub(r" at 0x[0-9a-f]+", " at <address>", str(raised.value)),  # a fresh object each side
        }

    assert failure() == _without_one_walk(failure)


# ---------------------------------------------------------------------------
# One walk: each node is built once


def _chain(depth: int) -> models.Expression:
    tree: object = models.Symbol("leaf")
    for _ in range(depth):
        tree = models.Expression([models.Symbol("f"), tree])
    assert isinstance(tree, models.Expression)
    return tree


def _expressions_built(monkeypatch: pytest.MonkeyPatch, run: Callable[[], object]) -> int:
    built = [0]

    def counting_new(cls: type[models.Expression], iterable: object = ()) -> models.Expression:
        built[0] += 1
        return tuple.__new__(cls, iterable)  # pyright: ignore[reportArgumentType]

    with monkeypatch.context() as patch:
        patch.setattr(models.Expression, "__new__", staticmethod(counting_new))
        run()
    return built[0]


@pytest.mark.parametrize("depth", [10, 40])
def test_a_nested_tree_is_built_once_per_node(monkeypatch: pytest.MonkeyPatch, depth: int) -> None:
    """Depth D, D expressions: Sequence.replace(recursive=True) builds D (Hy's own builds about D squared), replace_hy_obj 2D (as_model, then the walk)."""
    call = _call()
    assert _expressions_built(monkeypatch, lambda: _chain(depth).replace(call)) == depth + depth  # the chain itself, then the copy
    assert _expressions_built(monkeypatch, lambda: models.replace_hy_obj(_chain(depth), call)) == depth + 2 * depth


def test_installing_again_does_not_wrap_twice() -> None:
    """The .pth, import doeff_hy, the pool children and every first Hy read call install -- Hy's function is held once and the class has the one walk."""
    original = tree_rebuild.original_replace()
    for _ in range(3):
        assert tree_rebuild.install()
        loader_hooks.install()
        tree_rebuild.install_if_hy_loaded()
    assert vars(models.Sequence)["replace"] is tree_rebuild.one_walk_replace
    assert tree_rebuild.original_replace() is original is not tree_rebuild.one_walk_replace
    assert original.__module__ == "hy.models"
    assert (hy.macros.as_model, hy.macros.replace_hy_obj) == (tree_rebuild.macro_argument, tree_rebuild.expansion_result)
    assert vars(HyReader)["fill_pos"] is tree_rebuild.form_positions
    assert vars(models.Symbol)["__new__"].__func__ is tree_rebuild.symbol_from_text
    assert tree_rebuild.copies_skipped()
    tree_rebuild.uninstall()  # what was held is Hy's own, held once (a second wrap would put the skips back here)
    assert (hy.macros.as_model, hy.macros.replace_hy_obj) == (models.as_model, models.replace_hy_obj)
    assert _hys_own_fill_pos()
    assert _hys_own_symbol_new()
    assert not tree_rebuild.copies_skipped()


def test_an_entry_while_hy_macros_still_loads_puts_the_skips_on_the_next_entry(monkeypatch: pytest.MonkeyPatch) -> None:
    """A first install from inside Hy's own loading (hy.macros not past its imports) leaves the skips to the next entry -- not silently off."""
    tree_rebuild.uninstall()
    loading = types.ModuleType("hy.macros")  # what hy.macros is before its `from hy.models import ...` line ran
    with monkeypatch.context() as patch:
        patch.setitem(sys.modules, "hy.macros", loading)
        patch.setattr(hy, "macros", loading)
        assert tree_rebuild.install()
        assert tree_rebuild.installed()
        assert not hasattr(loading, "as_model")
    assert not tree_rebuild.copies_skipped()
    tree_rebuild.install_if_hy_loaded()
    assert tree_rebuild.copies_skipped()


def test_an_entry_while_the_reader_still_loads_puts_its_skip_on_the_next_entry(monkeypatch: pytest.MonkeyPatch) -> None:
    """The same for hy.reader.hy_reader (a first install before its HyReader class is defined): the reader skip waits for the next entry."""
    tree_rebuild.uninstall()
    loading = types.ModuleType("hy.reader.hy_reader")  # what the module is before its class statement ran
    with monkeypatch.context() as patch:
        patch.setitem(sys.modules, "hy.reader.hy_reader", loading)
        assert tree_rebuild.install()
        assert (hy.macros.as_model, hy.macros.replace_hy_obj) == (tree_rebuild.macro_argument, tree_rebuild.expansion_result)
        assert not tree_rebuild.copies_skipped()
    assert _hys_own_fill_pos()
    tree_rebuild.install_if_hy_loaded()
    assert tree_rebuild.copies_skipped()


def _hys_own_fill_pos() -> bool:
    """Whether HyReader.fill_pos is Hy's own function (defined in hy.reader.hy_reader)."""
    fill_pos = vars(HyReader)["fill_pos"]
    return fill_pos is not tree_rebuild.form_positions and fill_pos.__module__ == "hy.reader.hy_reader"


def _hys_own_symbol_new() -> bool:
    """Whether Symbol.__new__ is Hy's own (a staticmethod of a function defined in hy.models)."""
    new = vars(models.Symbol)["__new__"]
    return isinstance(new, staticmethod) and new.__func__.__module__ == "hy.models"


def test_uninstall_puts_hys_own_replace_back() -> None:
    original = tree_rebuild.original_replace()
    tree_rebuild.uninstall()
    assert vars(models.Sequence)["replace"] is original
    assert not tree_rebuild.installed()
    assert (hy.macros.as_model, hy.macros.replace_hy_obj) == (models.as_model, models.replace_hy_obj)
    assert _hys_own_fill_pos()
    assert _hys_own_symbol_new()
    assert vars(hy.compiler.HyASTCompiler)["compile_atom"].__module__ == "hy.compiler"
    assert not tree_rebuild.copies_skipped()
    tree_rebuild.install_if_hy_loaded()  # the automatic entry does not undo an uninstall
    assert not tree_rebuild.installed()
    assert tree_rebuild.install()
    assert tree_rebuild.installed()
    assert tree_rebuild.copies_skipped()


# ---------------------------------------------------------------------------
# Hy versions


def test_another_hy_version_keeps_hys_code_and_says_why(monkeypatch: pytest.MonkeyPatch) -> None:
    tree_rebuild.uninstall()
    monkeypatch.setattr(tree_rebuild, "VERIFIED_HY_VERSION", "0.0.0-not-this-hy")
    with pytest.warns(tree_rebuild.HyTreeRebuildWarning, match=r"running Hy is 1\.3\.1.*checked against Hy 0\.0\.0-not-this-hy"):
        assert not tree_rebuild.install()
    assert not tree_rebuild.installed()
    assert vars(models.Sequence)["replace"] is tree_rebuild.original_replace()
    assert not tree_rebuild.copies_skipped()
    assert (hy.macros.as_model, hy.macros.replace_hy_obj) == (models.as_model, models.replace_hy_obj)
    assert _hys_own_fill_pos()
    assert _hys_own_symbol_new()


def test_the_verified_version_is_the_locked_hy_and_doeff_hys_upper_bound() -> None:
    """VERIFIED_HY_VERSION, doeff's uv.lock and doeff-hy's upper bound (ADR-DOE-HY-008 R6) agree -- when Hy is raised, this names the constant to check again."""
    import tomllib

    locked = _locked_hy_version()
    requirements = tomllib.loads(DOEFF_HY_PYPROJECT.read_text(encoding="utf-8"))["project"]["dependencies"]
    hy_rows = [row for row in requirements if row.replace(" ", "").startswith("hy>") or row.replace(" ", "").startswith("hy<")]
    assert hy_rows
    assert all(f"<={locked}" in row for row in hy_rows), hy_rows
    assert locked == tree_rebuild.VERIFIED_HY_VERSION, (
        f"uv.lock pins Hy {locked} but doeff_hy_bytecode_guard._tree_rebuild.VERIFIED_HY_VERSION is {tree_rebuild.VERIFIED_HY_VERSION} -- "
        "check one_walk_replace against the new hy/models.py (Sequence.replace, as_model, the wrappers) and raise the constant"
    )
    assert hy.__version__ == locked


# ---------------------------------------------------------------------------
# Entries: in place by default whether Hy's models were loaded before the guard or after


_HY_MODULE = "(defmacro twice [x] `(+ ~x ~x))\n(setv value (twice 21))\n"

_ENTRIES = {
    # The startup .pth ran before Hy (the usual case): the first read of Hy source puts it in place, before that module's expansion.
    "pth-then-hy-import": "import hy\nimport one_walk_user\n",
    # Hy loaded before the guard's install (a .pth ordered after Hy's, a tool that imports hy first).
    "hy-then-install": "import hy\nimport doeff_hy_bytecode_guard\ndoeff_hy_bytecode_guard.install()\n",
    # import doeff_hy (startups without the .pth).
    "import-doeff-hy": "import doeff_hy\n",
    # The preparation tool's pool children compile outside an import through source_to_code_as_import.
    "pool-child-compile": (
        "import hy, importlib.machinery, pathlib\n"
        "from doeff_hy_bytecode_guard import _loader_hooks\n"
        "path = str(pathlib.Path('one_walk_user.hy').resolve())\n"
        "loader = importlib.machinery.SourceFileLoader('one_walk_user', path)\n"
        "_loader_hooks.source_to_code_as_import(loader, pathlib.Path(path).read_bytes(), path)\n"
    ),
}


@pytest.mark.parametrize("entry", sorted(_ENTRIES))
@pytest.mark.parametrize("site", ["pth", "no-site"])
def test_every_entry_puts_the_one_walk_in_place_by_default(tmp_path: Path, entry: str, site: str) -> None:
    if site == "no-site" and entry in {"pth-then-hy-import", "pool-child-compile"}:
        pytest.skip("without site the guard is installed by import doeff_hy or by hand (the other rows)")
    (tmp_path / "one_walk_user.hy").write_text(_HY_MODULE, encoding="utf-8")
    probe = _ENTRIES[entry] + textwrap.dedent(
        """\
        import sys, warnings
        from doeff_hy_bytecode_guard import _tree_rebuild
        print(_tree_rebuild.installed() and _tree_rebuild.copies_skipped(), 'one_walk_user' not in sys.modules or sys.modules['one_walk_user'].value)
        """
    )
    flags = ["-S"] if site == "no-site" else []
    if site == "no-site":
        probe = "import sys\nsys.path[:0] = " + repr([p for p in sys.path if p]) + "\n" + probe
    completed = subprocess.run(
        [sys.executable, "-B", "-W", "error::doeff_hy_bytecode_guard._tree_rebuild.HyTreeRebuildWarning", *flags, "-c", probe],
        cwd=tmp_path, capture_output=True, text=True, timeout=300, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    assert completed.stdout.split() in (["True", "True"], ["True", "42"]), completed.stdout


def test_the_first_hy_read_installs_before_its_own_expansion(tmp_path: Path) -> None:
    """With the .pth and Hy loaded but no Hy source read yet, the first module read is already expanded with the one walk -- its macro sees it in place."""
    (tmp_path / "one_walk_probe.hy").write_text(
        "(defmacro in-place? [] (import doeff_hy_bytecode_guard._tree_rebuild :as t) (and (t.installed) (t.copies_skipped)))\n"
        "(setv value (in-place?))\n",
        encoding="utf-8",
    )
    completed = subprocess.run(
        [sys.executable, "-B", "-c", "import hy, one_walk_probe; print(one_walk_probe.value)"],
        cwd=tmp_path, capture_output=True, text=True, timeout=300, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    assert completed.stdout.strip() == "True"


def test_the_module_reads_no_hy_at_startup() -> None:
    """The module is read at startup of every Python in the venv (before Hy): reading it does not load Hy."""
    completed = subprocess.run(
        [sys.executable, "-S", "-c",
         "import sys; sys.path[:0] = " + repr([p for p in sys.path if p]) + "\n"
         "import doeff_hy_bytecode_guard\n"
         "print('hy' in sys.modules, 'hy.models' in sys.modules, 'doeff_hy_bytecode_guard._tree_rebuild' in sys.modules)"],
        capture_output=True, text=True, timeout=120, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    assert completed.stdout.split() == ["False", "False", "True"]


# ---------------------------------------------------------------------------
# The macro call: an argument that is already a model tree is not copied, the expansion is copied once


def _macro_trees() -> dict[str, Callable[[], object]]:
    """Inputs on which hy.macros' as_model and replace_hy_obj must go to Hy's own function (or answer what it answers)."""

    def raw_values() -> object:
        return models.Expression([models.Symbol("f"), [models.Symbol("x"), 1, None], ("t", 2.5), {"k": True}])

    def component() -> object:
        return hy.read('(print f"{x !r :>{w}}")')

    def foreign_subclass() -> object:
        return models.Expression([models.Symbol("g"), _KeepsItself([models.Symbol("k"), models.Expression([models.Symbol("y")])])])

    def extra_field() -> object:
        node = models.Expression([models.Symbol("h"), models.Symbol("z")])
        node.mark = "kept by Hy's copy? no"  # pyright: ignore[reportAttributeAccessIssue] -- a field as_model does not carry over
        return models.Expression([models.Symbol("wrap"), node])

    def plain() -> object:
        # a macro's argument: a subtree of a read form (the top-level form itself carries the reader's source fields, so it goes to Hy's copy)
        return hy.read("\n  (wrap (do (defn f [a] (if a (g a) [1 #{2} {:k 3}])) #(4 5) f\"{a !r :>{w}} t\" #[x[{b}]x]))")[1]

    return {"raw-values": raw_values, "component": component, "foreign-subclass": foreign_subclass, "extra-field": extra_field, "plain": plain}


@pytest.mark.parametrize("name", sorted(_macro_trees()))
@pytest.mark.parametrize("entry", ["as_model", "replace_hy_obj"])
def test_the_macro_names_answer_what_hys_own_answer(name: str, entry: str) -> None:
    build = _macro_trees()[name]

    def answer() -> object:
        tree = build()
        inputs = _leaf_places(tree)
        result = hy.macros.as_model(tree) if entry == "as_model" else hy.macros.replace_hy_obj(tree, _call())
        return _shape(result, inputs)

    assert answer() == _without_one_walk(answer)


@pytest.mark.parametrize("entry", ["as_model", "replace_hy_obj"])
def test_a_self_referential_tree_raises_what_hy_raises(entry: str) -> None:
    def failure() -> dict[str, str]:
        inner: list[object] = [models.Symbol("x")]
        tree = models.Expression([models.Symbol("f"), inner])
        inner.append(tree)
        with pytest.raises(models.HyWrapperError) as raised:
            hy.macros.as_model(tree) if entry == "as_model" else hy.macros.replace_hy_obj(tree, _call())
        return {"type": type(raised.value).__name__, "text": re.sub(r" at 0x[0-9a-f]+", "", str(raised.value))}

    assert failure() == _without_one_walk(failure)


def test_a_model_argument_is_the_macros_argument_and_others_are_copied() -> None:
    """The fast path is taken for reader trees (not silently Hy's copy) and only for them."""
    plain = _macro_trees()["plain"]()
    assert hy.macros.as_model(plain) is plain
    for name in ("raw-values", "component", "foreign-subclass", "extra-field"):
        tree = _macro_trees()[name]()
        assert hy.macros.as_model(tree) is not tree, name


@pytest.mark.parametrize("depth", [10, 40])
def test_the_macro_call_builds_no_argument_and_one_expansion_node(monkeypatch: pytest.MonkeyPatch, depth: int) -> None:
    """Depth D: as_model of a built argument builds nothing; replace_hy_obj of a built expansion builds D (Hy's own: D for as_model, then D for the walk)."""
    call = _call()
    chain = _chain(depth)
    assert _expressions_built(monkeypatch, lambda: hy.macros.as_model(chain)) == 0
    assert _expressions_built(monkeypatch, lambda: hy.macros.replace_hy_obj(chain, call)) == depth
    assert _with_one_walk_only(lambda: _expressions_built(monkeypatch, lambda: hy.macros.replace_hy_obj(chain, call))) == 2 * depth


#: A fixed module group: nested do, defn, if, doeff-hy's defk, and a user macro that wraps its argument at each level.
_EXPANSION_SOURCES = (
    _DOEFF_SOURCE,
    """\
(defmacro wrap [x] `(do (setv _w 1) ~x))
(defn outer [a]
  (do
    (if (> a 0)
        (wrap (wrap (wrap (do (setv b (+ a 1)) (if b (wrap [b {:k #{b}}]) None)))))
        (do (when a (cond (= a 1) "one" True (wrap (lfor i (range a) (* i 2)))))))))
""",
    """\
(require doeff-hy.macros [defk <- do!])
(defk nested-k [n]
  {:pre [(: n int)] :post [(: % int)]}
  (<- a (pure-value n))
  (if (> a 1)
      (do (<- b (pure-value (- a 1))) (setv c (+ a b)) c)
      (do (setv d (when (> a 0) (unless (< a 0) a))) (or d 0))))
""",
)

#: Upper bound on the Expressions built while compiling _EXPANSION_SOURCES with the skips (each module read before counting).
#: Measured with Hy 1.3.1: the skips 1673 (1946 before the reader skip and FString in the macro skips), the one walk alone 2980 (main before
#: the skips), Hy's own 5420.
_EXPANSION_BUILT_LIMIT = 1700


def _expansion_built(monkeypatch: pytest.MonkeyPatch) -> int:
    total = 0
    for index, source in enumerate(_EXPANSION_SOURCES):
        forms = hy.read_many(source, filename=f"<expansion_{index}>")
        module = types.ModuleType(f"expansion_{index}")
        total += _expressions_built(monkeypatch, lambda: hy.compiler.hy_compile(forms, module))  # noqa: B023 -- called at once
    return total


def test_the_fixed_modules_expand_with_at_most_the_fixed_number_of_new_expressions(monkeypatch: pytest.MonkeyPatch) -> None:
    """The regression bound: with the skips the fixed modules build at most _EXPANSION_BUILT_LIMIT expressions and at most 70% of the one walk
    alone; with the one walk alone and with Hy's own code they build more than the bound (the test fails on the state before this change)."""
    skips = _expansion_built(monkeypatch)
    one_walk_only = _with_one_walk_only(lambda: _expansion_built(monkeypatch))
    hys_own = _without_one_walk(lambda: _expansion_built(monkeypatch))
    print(f"expressions built: skips={skips} one_walk_only={one_walk_only} hys_own={hys_own}")
    assert skips <= _EXPANSION_BUILT_LIMIT, (skips, one_walk_only, hys_own)
    assert skips <= 0.70 * one_walk_only, (skips, one_walk_only)
    assert one_walk_only > _EXPANSION_BUILT_LIMIT
    assert hys_own > _EXPANSION_BUILT_LIMIT


def test_the_fixed_modules_compile_to_the_same_code_with_and_without_the_skips() -> None:
    for index, source in enumerate(_EXPANSION_SOURCES):
        name = f"skips_{index}"
        assert _code_picture(_compiled(source, name)) == _code_picture(_with_one_walk_only(lambda: _compiled(source, name)))  # noqa: B023
        assert _code_picture(_compiled(source, name)) == _code_picture(_without_one_walk(lambda: _compiled(source, name)))  # noqa: B023


# ---------------------------------------------------------------------------
# The reader: a read form is kept instead of copied when the copy would only rebuild it


def _read_shape(value: object) -> object:
    """_shape plus the names of every node's own fields (so a ``reader`` field the copy drops shows) and whether two places share a node."""
    fields = tuple(sorted(vars(value))) if hasattr(value, "__dict__") else ()
    if isinstance(value, models.Sequence):
        return (_shape(value, {}), fields, tuple(_read_shape(child) for child in value))
    return (_shape(value, {}), fields)


_READ_SOURCES = {
    "nested": "(defn f [a]\n  (if a (g a) [1 #{2} {:k 3}]))\n(setv x #(4 5))",
    "quotes": "(setv q '(quote-me (x y)) r `(c ~d ~@[e (f)]))",
    "fstrings": '(print f"a{b !r :>{w}}c" (str f"{(+ 1 2)}") #[x[raw]x] #[f[{(g)}]f])',
    "template": '(print t"v={(f x)!s}")',
    "unpack": "(f #* args #** kwargs (fn [#* a] a))",
}


@pytest.mark.parametrize("name", sorted(_READ_SOURCES))
def test_the_reader_answers_what_hys_own_fill_pos_answers(name: str) -> None:
    """Every read form (types, positions, fields -- the reader field only on what parse_one_form returned last, leaves) is the same as with Hy's
    own fill_pos, and with the main before the copies were skipped."""

    def answer() -> object:
        return [_read_shape(form) for form in hy.read_many(_READ_SOURCES[name], filename="<read>")]

    assert answer() == _without_one_walk(answer) == _with_one_walk_only(answer)


def _reader() -> HyReader:
    reader = HyReader()
    reader._pos = (9, 9)  # pyright: ignore[reportAttributeAccessIssue] -- where the reader stands after a form (fill_pos reads it as the end)
    return reader


def _positioned(node: models.Object, line: int) -> models.Object:
    node.start_line, node.start_column, node.end_line, node.end_column = line, 1, line, 2
    return node


def _fill_pos_forms() -> dict[str, Callable[[], models.Object]]:
    """Forms a reader handler or reader macro may hand fill_pos: the reader's own shape (kept), and every shape that goes to Hy's fill_pos."""
    expression, symbol = models.Expression, models.Symbol

    def inner() -> models.Expression:
        node = _positioned(expression([symbol("g"), _positioned(symbol("y"), 2)]), 2)
        node.reader = "the reader"  # pyright: ignore[reportAttributeAccessIssue] -- what parse_one_form puts on a form it returns
        return node  # pyright: ignore[reportReturnType]

    return {
        "read": lambda: expression([symbol("f"), inner(), _positioned(models.List([inner(), models.Integer(1)]), 2)]),
        "raw-value": lambda: expression([symbol("f"), [inner(), 1]]),  # pyright: ignore[reportArgumentType] -- a reader macro's raw list
        "unpositioned-inner": lambda: expression([symbol("f"), expression([symbol("g")])]),
        "extra-field": lambda: expression([symbol("f"), _with_mark(inner())]),
        "foreign-subclass": lambda: expression([symbol("f"), _KeepsItself([symbol("k")])]),
        "fstring-form": lambda: hy.read('f"{x !r :>{w}}"'),
        "component-form": lambda: models.FComponent([inner()], conversion="r", expression="x"),
    }


def _with_mark(node: models.Object) -> models.Object:
    node.mark = "a field the copy does not carry"  # pyright: ignore[reportAttributeAccessIssue]
    return node


@dataclass(frozen=True)
class _FillPosAnswer:
    """What fill_pos answered for a form: the picture of the answer and whether it is the form itself."""

    shape: object
    kept: bool


@pytest.mark.parametrize("name", sorted(_fill_pos_forms()))
def test_fill_pos_answers_what_hys_own_answers_and_keeps_only_the_readers_own_shape(name: str) -> None:
    """The answer is the same as Hy's fill_pos for every shape; the form itself is kept for the reader's own shape only (not silently Hy's
    copy for it, and never for the other shapes)."""

    def answer() -> _FillPosAnswer:
        form = _fill_pos_forms()[name]()
        result = _reader().fill_pos(form, (3, 4))
        return _FillPosAnswer(_read_shape(result), result is form)

    ours, hys = answer(), _without_one_walk(answer)
    assert ours.shape == hys.shape
    assert not hys.kept or name == "component-form"  # FComponent.replace answers itself in Hy's own code too
    assert ours.kept == (name in {"read", "component-form"}), name


@pytest.mark.parametrize("depth", [10, 40])
def test_reading_a_nested_form_builds_each_expression_once(monkeypatch: pytest.MonkeyPatch, depth: int) -> None:
    """Depth D: the reader builds D expressions (Hy's own fill_pos copies each enclosing form again -- about D squared)."""
    source = "(f " * depth + "x" + ")" * depth
    assert _expressions_built(monkeypatch, lambda: hy.read(source)) == depth
    assert _with_one_walk_only(lambda: _expressions_built(monkeypatch, lambda: hy.read(source))) > depth * depth // 2


_READER_MACRO_SOURCE = """\
(defreader twice-list (setv x (.parse-one-form &reader)) [x x])
(defreader bare (hy.models.Expression [(hy.models.Symbol "list") (hy.models.Expression [(hy.models.Symbol "quote") (.parse-one-form &reader)])]))
(setv value [(quote (wrap #twice-list (f y))) #bare (g z) f"{(h 1) !r}"])
"""


def test_reader_macros_compile_to_the_same_code_and_value_with_and_without_the_skips() -> None:
    """A reader macro that answers a raw list and one that answers an unpositioned form: the same code (positions included) as Hy's own."""
    assert _code_picture(_compiled(_READER_MACRO_SOURCE, "reader_macros")) == _code_picture(
        _without_one_walk(lambda: _compiled(_READER_MACRO_SOURCE, "reader_macros"))
    )


# ---------------------------------------------------------------------------
# Symbol(text): a text Hy has found legal once is not read again


class _NamedSymbol(models.Symbol):
    """A subclass defined outside Hy (Hy's __new__ answers a plain Symbol for it -- the skip leaves it to Hy)."""


_SYMBOL_TEXTS = ("x", "foo-bar?", "None", "...", ".", "..", "a.b", ".a", "a.", "a..b", "1", "1_000", "1j", "j", "", "a b", ":k", "#x", "x(y")


@dataclass(frozen=True)
class _SymbolAnswer:
    """What building a symbol from a text answered: the type, the text and the fields, or the error's type and text."""

    kind: str
    text: str
    fields: tuple[tuple[str, object], ...]


def _symbol_answer(build: Callable[[], object]) -> _SymbolAnswer:
    try:
        value = build()
    except Exception as error:  # noqa: BLE001 -- the answer compared is the error itself
        return _SymbolAnswer(type(error).__name__, str(error), ())
    return _SymbolAnswer(type(value).__name__, str(value), tuple(sorted(vars(value).items())) if hasattr(value, "__dict__") else ())


def _symbol_answers(text: str) -> tuple[_SymbolAnswer, ...]:
    """Symbol(text) twice (the second after the text may have been kept), a subclass, the reader's Symbol and copy.copy of a positioned one."""
    import copy

    read = models.Symbol(text, from_parser=True)
    read.start_line = 3
    return (
        _symbol_answer(lambda: models.Symbol(text)),
        _symbol_answer(lambda: models.Symbol(text)),
        _symbol_answer(lambda: _NamedSymbol(text)),
        _symbol_answer(lambda: models.Symbol(text, True)),
        _symbol_answer(lambda: copy.copy(read)),
    )


def _identifier_reads(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """The texts the reader's as_identifier reads from here on (Hy's own Symbol.__new__ reads each text it checks with it)."""
    import hy.reader.hy_reader as hy_reader

    read: list[str] = []
    as_identifier = hy_reader.as_identifier

    def counted(ident: str, reader: object = None) -> object:
        read.append(ident)
        return as_identifier(ident, reader)  # pyright: ignore[reportArgumentType]

    monkeypatch.setattr(hy_reader, "as_identifier", counted)
    return read


@pytest.mark.parametrize("text", _SYMBOL_TEXTS)
def test_a_symbol_from_text_answers_what_hys_own_answers(text: str, monkeypatch: pytest.MonkeyPatch) -> None:
    """Legal and illegal texts, texts that read as numbers or dotted forms: the same type, text, fields and errors as Hy's own __new__ --
    and once built, a text is not read again exactly when it answers a plain Symbol."""
    assert _symbol_answers(text) == _without_one_walk(lambda: _symbol_answers(text))
    read = _identifier_reads(monkeypatch)
    answer = _symbol_answer(lambda: models.Symbol(text))
    assert (read.count(text) == 0) == (answer.kind == "Symbol")


def test_a_legal_symbol_text_is_read_once(monkeypatch: pytest.MonkeyPatch) -> None:
    """100 Symbol(text) of a text not built before read it once (Hy's own reads it every time); an illegal text is read every time."""
    import uuid

    read = _identifier_reads(monkeypatch)
    text = f"read-once-{uuid.uuid4().hex}"
    for _ in range(100):
        models.Symbol(text)
    assert read.count(text) == 1
    for _ in range(3):
        with pytest.raises(ValueError, match="illegal"):
            models.Symbol("not legal")
    assert read.count("not legal") == 3
    read.clear()
    _without_one_walk(lambda: [models.Symbol(text) for _ in range(5)])
    assert read.count(text) == 5


# ---------------------------------------------------------------------------
# defk's returns: each return goes through the exit, keeps its place in the source, and the expansion grows linearly with the body's depth

#: Two deffs. ``routed`` (lines 12-20) has a read return inside a loop and a branch, a nested function's return and a quoted return.
#: ``synthesized`` is what a macro call on line 22 builds: a deff whose body holds a return without any position and a return with only a start
#: line (line 21, a comment). defk and deff route the returns of the body they are given -- a macro inside the body expands later, so a macro
#: that builds the whole definition is how a return without positions reaches the routing.
_ROUTED_SOURCE = """\
(require doeff-hy.macros [deff])
(defmacro synthesized-deff [name]
  (import hy)
  (setv S hy.models.Symbol E hy.models.Expression)
  (setv partly (E [(S "return") (E [(S "str") (S "x")])]))
  (setv partly.start_line 21)
  `(deff ~name [x]
     {:pre [(: x int)] :post [(: % str)]}
     ~(E [(S "when") (E [(S "<") (S "x") (hy.models.Integer 0)]) (E [(S "return") (S "x")])])
     ~(E [(S "when") (E [(S "=") (S "x") (hy.models.Integer 1)]) partly])
     (str (+ x 1))))
(deff routed [x]
  {:pre [(: x int)] :post [(: % str)]}
  (for [i (range x)]
    (if (= i 2)
        (return (str i))
        (print [i {:k #{x}}])))
  (setv f (fn [z] (return z)))
  (setv q '(return q))
  (f (str (len q))))
;; the partly located return of the deff below says it starts on this line
(synthesized-deff synthesized)
"""
_ROUTED_LINES, _EARLY_RETURN_LINE = range(12, 21), 16
_PARTLY_LOCATED_LINE, _MACRO_CALL_LINE = 21, 22


def _routed_module() -> types.ModuleType:
    """The module of _ROUTED_SOURCE, compiled and run (a deff's function is plain -- no Program to run)."""
    module = types.ModuleType("routed_deff")
    code = compile(hy.compiler.hy_compile(hy.read_many(_ROUTED_SOURCE, filename="<routed_deff>"), module), "<routed_deff>", "exec")
    exec(code, module.__dict__)  # noqa: S102 -- the test's own source
    return module


def _function_lines(code: types.CodeType) -> set[int]:
    """The source lines of every instruction of code and of the code objects inside it."""
    lines = {line for _start, _end, line in code.co_lines() if line is not None}
    for const in code.co_consts:
        if isinstance(const, types.CodeType):
            lines |= _function_lines(const)
    return lines


@pytest.mark.parametrize("walk", ["one-walk", "hys-own"])
def test_each_return_of_a_deff_goes_through_the_post_check_and_nested_ones_do_not(walk: str) -> None:
    """A return inside a loop, a return a macro built without positions and one with only a start line all answer through :post; a nested
    function's return answers its own value; a quoted return stays data -- with the one walk in place and with Hy's own replace."""
    module = _routed_module() if walk == "one-walk" else _without_one_walk(_routed_module)
    assert module.routed(3) == "2"
    assert module.routed(0) == "2"  # the quoted (return q) is a 2-element form, and f's return of it is not the deff's exit
    with pytest.raises(AssertionError):
        module.synthesized(-1)  # the return without positions of an int is checked against :post
    assert module.synthesized(1) == "1"
    assert module.synthesized(5) == "6"


def _code(walk: str) -> types.CodeType:
    def build() -> types.CodeType:
        module = types.ModuleType("routed_deff")
        return compile(hy.compiler.hy_compile(hy.read_many(_ROUTED_SOURCE, filename="<routed_deff>"), module), "<routed_deff>", "exec")

    return build() if walk == "one-walk" else _without_one_walk(build)


def _lines_of(module_code: types.CodeType, name: str) -> set[int]:
    return _function_lines(next(c for c in module_code.co_consts if isinstance(c, types.CodeType) and c.co_name == name))


@pytest.mark.parametrize("walk", ["one-walk", "hys-own"])
def test_each_return_of_a_deff_keeps_its_place_in_the_source(walk: str) -> None:
    """The read deff's instructions stay on its own lines, the early return on its line. The macro-built deff's instructions are on the macro
    call's line, except the partly located return's, on the start line the macro gave -- no instruction falls on the macro's own lines."""
    module_code = _code(walk)
    routed = _lines_of(module_code, "routed")
    assert _EARLY_RETURN_LINE in routed, sorted(routed)
    assert routed <= set(_ROUTED_LINES), sorted(routed)
    assert _lines_of(module_code, "synthesized") == {_PARTLY_LOCATED_LINE, _MACRO_CALL_LINE}


def test_a_deff_with_returns_compiles_to_the_same_code_with_and_without_the_one_walk() -> None:
    """Code objects (bytes, constants, line table, positions) of the deff with returns are the same with the one walk and with Hy's own replace."""
    assert _code_picture(records.canonical_gensyms(_code("one-walk"))) == _code_picture(records.canonical_gensyms(_code("hys-own")))


def _nested_return_source(depth: int) -> str:
    """A body form with a return at depth ``depth``: (if c0 (if c1 ... (return x) ...) None) -- ``depth`` + 1 expressions."""
    body = "(return x)"
    for level in reversed(range(depth)):
        body = f"(if c{level} {body} None)"
    return body


#: Upper bound of the expressions a whole defk expansion and compile builds for each level the body nests deeper (measured with Hy 1.3.1 from
#: depth 10 to 40: 10 per level with the one walk; the per-level rebuild of the returns built 57.5 per level -- 834 at depth 10, 2559 at 40).
_DEFK_BUILT_PER_LEVEL = 15


def _defk_built(monkeypatch: pytest.MonkeyPatch, depth: int) -> int:
    source = (
        "(require doeff-hy.macros [defk])\n(import doeff [do :as _doeff-do])\n"
        f"(defk nested [x]\n  {{:pre [(: x int)] :post [(: % int)]}}\n  {_nested_return_source(depth)}\n  x)\n"
    )
    forms = hy.read_many(source, filename=f"<nested_{depth}>")
    module = types.ModuleType(f"nested_{depth}")
    return _expressions_built(monkeypatch, lambda: hy.compiler.hy_compile(forms, module))


@dataclass(frozen=True)
class _Built:
    """The expressions a defk expansion and compile built with the return 10 and 40 levels deep."""

    at_10: int
    at_40: int


def test_a_defk_expansion_grows_linearly_with_the_depth_of_its_body(monkeypatch: pytest.MonkeyPatch) -> None:
    """A defk whose return sits 40 levels deep builds at most _DEFK_BUILT_PER_LEVEL more expressions per level than one 10 levels deep (expansion
    and compile together) -- a body rebuilt at every level grows with the square of its depth. Only with the one walk in place: Hy's own
    recursive replace copies the whole new subtree at each macro call, so without the one walk the compile grows with the square anyway
    (2415 at depth 10, 18535 at 40)."""
    built = _Built(_defk_built(monkeypatch, 10), _defk_built(monkeypatch, 40))
    print(f"defk expressions built: depth10={built.at_10} depth40={built.at_40}")
    assert built.at_40 - built.at_10 <= _DEFK_BUILT_PER_LEVEL * 30, built


# ---------------------------------------------------------------------------
# A subtree is answered once per module (_certified_trees), positions are filled from the dict, and compile_atom copies without copy.copy




def _replace_calls(monkeypatch: pytest.MonkeyPatch, run: Callable[[], object]) -> int:
    """Calls of hy.models' Object.replace while run() runs -- through the class and through the function the one walk read at install."""
    calls = [0]
    replace = vars(models.Object)["replace"]

    def counting(self: models.Object, other: object, recursive: bool = False) -> models.Object:
        calls[0] += 1
        return replace(self, other, recursive)

    with monkeypatch.context() as patch:
        patch.setattr(models.Object, "replace", counting)
        patch.setattr(tree_rebuild._hy[0], "object_replace", counting)  # pyright: ignore[reportPrivateUsage]
        run()
    return calls[0]


def _expansion_replace_calls(monkeypatch: pytest.MonkeyPatch) -> int:
    total = 0
    for index, source in enumerate(_EXPANSION_SOURCES):
        forms = hy.read_many(source, filename=f"<replace_{index}>")
        module = types.ModuleType(f"replace_{index}")
        total += _replace_calls(monkeypatch, lambda: hy.compiler.hy_compile(forms, module))  # noqa: B023 -- called at once
    return total


#: Upper bounds on the Object.replace calls and the Expressions built while compiling _EXPANSION_SOURCES (Hy 1.3.1). Object.replace:
#: main before this bound called it 3324 times (849 + 754 + 66 from the one-walk copy, 486 + 168 from the reader's settle, 352 from
#: replace(recursive=False)); with fill_missing in those places the rest is Hy's own (as_model, fill_pos, compiler) and doeff-hy's macros.
#: Expressions as _EXPANSION_BUILT_LIMIT (the atom copy builds as copy.copy does).
_EXPANSION_REPLACE_LIMIT = 900


def test_the_fixed_modules_expand_with_at_most_the_fixed_number_of_replace_calls(monkeypatch: pytest.MonkeyPatch) -> None:
    """The regression bound of the fill: compiling the fixed modules calls Object.replace at most _EXPANSION_REPLACE_LIMIT times (main before
    called it for each leaf of each copy) and builds at most _EXPANSION_BUILT_LIMIT expressions."""
    calls = _expansion_replace_calls(monkeypatch)
    built = _expansion_built(monkeypatch)
    print(f"Object.replace calls={calls} expressions built={built}")
    assert calls <= _EXPANSION_REPLACE_LIMIT, calls
    assert built <= _EXPANSION_BUILT_LIMIT, built


def test_fill_missing_answers_what_object_replace_answers() -> None:
    """fill_missing fills only missing positions, keeps the node, and raises Hy's error for a non-model other."""
    from doeff_hy_bytecode_guard import _certified_trees as certified_trees
    hy_models = tree_rebuild._hy[0]  # pyright: ignore[reportPrivateUsage]
    for own in ({}, {"_start_line": 7}, {name: 3 for name in POSITIONS}):
        for theirs in ({}, {"_end_column": 9}, {name: 5 for name in POSITIONS}):
            mine, hys = models.Symbol("s"), models.Symbol("s")
            other = models.Symbol("o")
            vars(mine).update(own)
            vars(hys).update(own)
            vars(other).update(theirs)
            assert certified_trees.fill_missing(hy_models, mine, other) is mine
            assert vars(mine) == vars(models.Object.replace(hys, other)), (own, theirs)
    with pytest.raises(TypeError) as raised:
        certified_trees.fill_missing(hy_models, models.Symbol("s"), "not a model")
    with pytest.raises(TypeError) as hys_error:
        models.Object.replace(models.Symbol("s"), "not a model")  # pyright: ignore[reportArgumentType]
    assert str(raised.value) == str(hys_error.value)


class _CountingFields(dict):  # pyright: ignore[reportMissingTypeArgument] -- copied_fields' own shape
    """copied_fields counting the nodes the walk asks about (one get per sequence node it visits)."""

    def __init__(self, fields: dict[type, frozenset[str]]) -> None:
        super().__init__(fields)
        self.mut_asked: list[object] = []

    def get(self, kind: type, default: object = None) -> object:  # pyright: ignore[reportIncompatibleMethodOverride]
        self.mut_asked = [*self.mut_asked, kind]
        return super().get(kind, default)


def test_only_models_does_not_walk_a_subtree_it_answered_again(monkeypatch: pytest.MonkeyPatch) -> None:
    """A subtree _only_models answered for is in the table: an enclosing tree asks about the subtree's own node only (no descent), and the
    answer is the full walk's."""
    from doeff_hy_bytecode_guard import _certified_trees as certified_trees
    hy_models = tree_rebuild._hy[0]  # pyright: ignore[reportPrivateUsage]
    certified_trees.clear()
    inner = _chain(20)
    counting = _CountingFields(hy_models.copied_fields)
    monkeypatch.setattr(hy_models, "copied_fields", counting)
    assert tree_rebuild._only_models(hy_models, inner)  # pyright: ignore[reportPrivateUsage]
    assert len(counting.mut_asked) == 20
    outer = models.Expression([models.Symbol("g"), models.Expression([inner, models.Integer(1)])])
    counting.mut_asked = []
    assert tree_rebuild._only_models(hy_models, outer)  # pyright: ignore[reportPrivateUsage]
    assert len(counting.mut_asked) == 3  # outer, its middle node and inner's own node -- no node below inner
    assert certified_trees.full_walk(hy_models, outer)
    certified_trees.clear()
    assert not certified_trees._table  # pyright: ignore[reportPrivateUsage]


def test_the_one_walk_copy_is_in_the_table_and_answers_without_a_walk(monkeypatch: pytest.MonkeyPatch) -> None:
    """The copy replace_hy_obj makes of a built expansion is in the table with its positions: the next macro's argument check and
    _positions.hy's walks stop at it."""
    from doeff_hy_bytecode_guard import _certified_trees as certified_trees
    hy_models = tree_rebuild._hy[0]  # pyright: ignore[reportPrivateUsage]
    certified_trees.clear()
    copy = hy.macros.replace_hy_obj(_chain(15), _call())
    assert certified_trees.all_positioned(copy)
    counting = _CountingFields(hy_models.copied_fields)
    monkeypatch.setattr(hy_models, "copied_fields", counting)
    assert hy.macros.as_model(copy) is copy
    assert len(counting.mut_asked) == 1
    certified_trees.clear()


def test_positions_does_not_walk_a_subtree_whose_models_all_have_a_position(monkeypatch: pytest.MonkeyPatch) -> None:
    """locate-synthesized calls _locate-up and _inherit-down once on a positioned subtree in the table and on none of its nodes, and the
    positions it leaves are those of the full walk (the same output built again with an empty table)."""
    from doeff_hy import _positions as positions
    from doeff_hy_bytecode_guard import _certified_trees as certified_trees
    certified_trees.clear()

    def output() -> models.Expression:
        expression, symbol = models.Expression, models.Symbol
        inner = expression([symbol("h"), _positioned(symbol("x"), 3)])
        argument = expression([_positioned(symbol("f"), 2), _positioned(expression([symbol("g"), _positioned(inner, 3)]), 3),
                               _positioned(models.List([models.Integer(1), models.Integer(2)]), 4)])
        for node in _nodes(argument):
            _positioned(node, 2) if "_start_line" not in vars(node) else None  # a read argument: every model has a position
        return models.Expression([models.Symbol("do"), models.Expression([models.Symbol("print"), argument]), argument])

    walked = output()
    full = _read_shape(positions.locate_synthesized(walked))
    tabled = output()
    argument = tabled[2]
    assert tree_rebuild._only_models(tree_rebuild._hy[0], argument)  # pyright: ignore[reportPrivateUsage]
    assert certified_trees.all_positioned(argument)
    inside = {id(node) for node in _nodes(argument)} - {id(argument)}
    visited: list[int] = []
    for name in ("_locate_up", "_inherit_down"):
        walk = getattr(positions, name)

        def counting(tree: object, walk: Callable[[object], object] = walk) -> object:
            visited.extend([id(tree)])
            return walk(tree)

        monkeypatch.setattr(positions, name, counting)
    assert _read_shape(positions.locate_synthesized(tabled)) == full
    assert not inside.intersection(visited)
    assert id(argument) in visited
    certified_trees.clear()


def _nodes(tree: object) -> list[object]:
    return [tree, *(node for child in tree for node in _nodes(child))] if isinstance(tree, models.Sequence) else [tree]


def test_the_table_is_empty_after_each_module_and_filled_during_its_expansion() -> None:
    """The table holds subtrees while a module expands (a macro sees entries) and is empty when the module's compile returns."""
    from doeff_hy_bytecode_guard import _atom_copy as atom_copy
    from doeff_hy_bytecode_guard import _certified_trees as certified_trees
    source = (
        "(defmacro entries [x] (import doeff_hy_bytecode_guard._certified_trees :as c) (len c._table))\n"
        "(defmacro twice [x] `(+ ~x ~x))\n"
        "(setv seen (entries (twice (twice (f (g 1))))))\n"
    )
    module = types.ModuleType("table_probe")
    certified_trees.clear()
    code = compile(hy.compiler.hy_compile(hy.read_many(source, filename="<table_probe>"), module), "<table_probe>", "exec")
    assert not certified_trees._table  # pyright: ignore[reportPrivateUsage]
    namespace: dict[str, object] = {}
    exec(code, namespace)  # noqa: S102 -- the probe module compiled above
    assert isinstance(namespace["seen"], int)
    assert namespace["seen"] > 0  # the arguments checked before the macro ran
    assert atom_copy._depth == [0]  # pyright: ignore[reportPrivateUsage]


def _atoms() -> dict[str, object]:
    """One atom of each of the 13 walked and leaf types, with positions and the extra fields."""
    atoms = {
        "Expression": models.Expression([models.Symbol("f"), models.Integer(1)]),
        "List": models.List([models.Symbol("a")]),
        "Set": models.Set([models.Integer(2)]),
        "Tuple": models.Tuple([models.Float(1.5)]),
        "Dict": models.Dict([models.Keyword("k"), models.String("v")]),
        "FString": hy.read('f"a{b}c"'),
        "Symbol": models.Symbol("s"),
        "Keyword": models.Keyword("k"),
        "String": models.String("t", brackets="x"),
        "Bytes": models.Bytes(b"b"),
        "Integer": models.Integer(3),
        "Float": models.Float(2.5),
        "Complex": models.Complex(1 + 2j),
    }
    for line, atom in enumerate(atoms.values(), 1):
        _positioned(atom, line)  # pyright: ignore[reportArgumentType]
    return atoms


def test_the_atom_copy_is_what_copy_copy_answers_for_each_of_the_13_types() -> None:
    """For each walked and leaf type the copy compile_atom makes is copy.copy's: same type, value, fields and the same children objects --
    a new object, never through copy.copy."""
    from doeff_hy_bytecode_guard import _atom_copy as atom_copy
    import copy

    atoms = _atoms()
    assert {type(atom) for atom in atoms.values()} == tree_rebuild._hy[0].walked | tree_rebuild._hy[0].leaves  # pyright: ignore[reportPrivateUsage]
    hy.compiler.hy_compile(hy.read_many("(setv x 1)"), types.ModuleType("atom_probe"))  # the first compile checks the types
    for name, atom in atoms.items():
        way = atom_copy._ways[type(atom)]  # pyright: ignore[reportPrivateUsage]
        assert way in (atom_copy._direct_copy, atom_copy._direct_copy_no_args), name  # pyright: ignore[reportPrivateUsage]
        mine, theirs = way(atom), copy.copy(atom)
        assert mine is not atom
        assert type(mine) is type(theirs) is type(atom), name
        assert vars(mine) == vars(theirs) == vars(atom), name
        if isinstance(atom, tuple):
            assert all(a is b for a, b in zip(mine, theirs, strict=True)), name  # pyright: ignore[reportArgumentType]
        else:
            assert mine == theirs or (name == "Keyword" and mine.name == theirs.name), name  # pyright: ignore[reportAttributeAccessIssue]


def test_a_model_type_that_fails_the_check_keeps_copy_copy_and_says_why(monkeypatch: pytest.MonkeyPatch) -> None:
    """A walked or leaf type copy.copy would not copy by the default reduce (here Keyword with a __copy__) keeps copy.copy, named once by a
    HyTreeRebuildWarning; the others stay direct."""
    from doeff_hy_bytecode_guard import _atom_copy as atom_copy
    import copy

    monkeypatch.setattr(models.Keyword, "__copy__", lambda self: models.Keyword(self.name), raising=False)
    atom_copy.reset()
    with pytest.warns(tree_rebuild.HyTreeRebuildWarning, match=r"Keyword: it has __copy__"):
        hy.compiler.hy_compile(hy.read_many("(setv x :k)"), types.ModuleType("atom_check"))
    assert atom_copy._ways[models.Keyword] is copy.copy  # pyright: ignore[reportPrivateUsage]
    assert atom_copy._ways[models.Symbol] is atom_copy._direct_copy  # pyright: ignore[reportPrivateUsage]
    monkeypatch.undo()
    atom_copy.reset()


def test_the_fixed_modules_compile_with_every_way_direct_and_no_warning() -> None:
    """Compiling the fixed modules with the guard in place warns nothing, keeps the whole workaround in place and copies the 13 types directly."""
    from doeff_hy_bytecode_guard import _atom_copy as atom_copy
    import warnings

    atom_copy.reset()
    with warnings.catch_warnings():
        warnings.simplefilter("error", tree_rebuild.HyTreeRebuildWarning)
        for index, source in enumerate(_EXPANSION_SOURCES):
            _compiled(source, f"ways_{index}")
    assert tree_rebuild.installed()
    assert tree_rebuild.copies_skipped()
    kinds = tree_rebuild._hy[0].walked | tree_rebuild._hy[0].leaves  # pyright: ignore[reportPrivateUsage]
    direct = (atom_copy._direct_copy, atom_copy._direct_copy_no_args)  # pyright: ignore[reportPrivateUsage]
    assert all(atom_copy._ways[kind] in direct for kind in kinds)  # pyright: ignore[reportPrivateUsage]


def test_the_fixed_modules_compile_to_the_same_code_and_positions_in_every_fallback() -> None:
    """The code (bytes, constants, line table, positions) is the same with the whole workaround, with the one walk only (main before the
    skips) and with Hy's own code (uninstall) -- the table, the fill and the atom copy change no answer."""
    for index, source in enumerate((*_EXPANSION_SOURCES, _DOEFF_SOURCE)):
        name = f"fallback_{index}"
        whole = _code_picture(_compiled(source, name))
        assert whole == _code_picture(_with_one_walk_only(lambda: _compiled(source, name)))  # noqa: B023
        assert whole == _code_picture(_without_one_walk(lambda: _compiled(source, name)))  # noqa: B023


def test_the_shadow_check_finds_no_answer_of_the_table_that_differs_from_the_full_walk(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """With DOEFF_HY_CERTIFIED_TREES_CHECK the table answers are compared with the full walk: the fixed modules hit the table of
    _only_models, _positions.hy asks it, and no answer differs."""
    import json

    counts = tmp_path / "counts.jsonl"
    sources = tmp_path / "sources.json"
    sources.write_text(json.dumps(list(_EXPANSION_SOURCES)), encoding="utf-8")
    monkeypatch.setenv("DOEFF_HY_CERTIFIED_TREES_CHECK", str(counts))
    probe = (
        "import json, sys, types, hy, hy.compiler\n"
        "import doeff_hy_bytecode_guard\n"
        "doeff_hy_bytecode_guard.install()\n"
        "for i, s in enumerate(json.load(open(sys.argv[1]))):\n"
        "    hy.compiler.hy_compile(hy.read_many(s, filename=f'<s{i}>'), types.ModuleType(f's{i}'))\n"
    )
    completed = subprocess.run(
        [sys.executable, "-B", "-W", "error::doeff_hy_bytecode_guard._tree_rebuild.HyTreeRebuildWarning", "-c", probe, str(sources)],
        capture_output=True, text=True, timeout=300, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    rows = [json.loads(line) for line in counts.read_text(encoding="utf-8").splitlines()]
    total = {key: sum(row.get(key, 0) for row in rows) for key in {key for row in rows for key in row} - {"pid", "entries"}}
    print(f"shadow check counts: {total}")
    assert total.get("only_models.mismatch", 0) == 0
    assert total.get("positions.mismatch", 0) == 0
    assert total.get("atom_copy.fallback", 0) == 0
    assert total.get("only_models.hit", 0) > 0
    assert total.get("positions.hit", 0) + total.get("positions.miss", 0) > 0
    assert total.get("atom_copy.direct", 0) > 0
