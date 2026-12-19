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
    try:
        assert tree_rebuild.install()
        hy.macros.as_model = models.as_model
        hy.macros.replace_hy_obj = models.replace_hy_obj
        HyReader.fill_pos = fill_pos
        models.Symbol.__new__ = symbol_new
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
# defk's _route-returns: the body is walked once, with the positions the per-level rebuild gave


def _doeff_macros() -> types.ModuleType:
    """doeff_hy.macros (a Hy module -- importing doeff_hy puts the Hy import hook in place first)."""
    import doeff_hy  # noqa: F401 -- the Hy import hook
    import doeff_hy.macros

    return doeff_hy.macros


def _is_head(form: object, names: object) -> bool:
    return (
        isinstance(form, models.Expression)
        and len(form) > 0
        and isinstance(form[0], models.Symbol)
        and str(form[0]) in names  # pyright: ignore[reportOperatorIssue] -- a set or a tuple of names
    )


def _route_returns_per_level(form: object, exit_forms: list[object]) -> object:
    """_route-returns as it was before the one walk: each container level copies its whole new subtree with a recursive ``.replace form``
    (the work is the size of the body times its depth). The reference the one-walk version must answer the same as."""
    macros = _doeff_macros()
    if _is_head(form, ("return",)):
        assert isinstance(form, models.Expression)
        value = _route_returns_per_level(form[1], exit_forms) if len(form) > 1 else models.Symbol("None")
        routed = models.Expression(
            [
                models.Symbol("do"),
                macros._exit_binding(value, form),
                *exit_forms,
                models.Expression([models.Symbol("return"), models.Symbol("_contract_result")]),
            ]
        )
        return routed.replace(form)
    if _is_head(form, macros._NESTED_EXIT_HEADS):
        return form
    if isinstance(form, models.Expression | models.List | models.Set | models.Dict | models.Tuple):
        return type(form)([_route_returns_per_level(child, exit_forms) for child in form]).replace(form)
    return form


def _unlocated(form: object) -> object:
    """A copy of form without any position (what a macro that builds the body leaves -- synthesized nodes)."""
    if isinstance(form, models.Sequence):
        return type(form)([_unlocated(child) for child in form])  # pyright: ignore[reportUnknownArgumentType, reportUnknownVariableType]
    if isinstance(form, models.Object):
        return type(form)(form)  # pyright: ignore[reportCallIssue] -- a leaf model built from its own value
    return form


def _route_bodies() -> dict[str, Callable[[], list[object]]]:
    """Fresh defk bodies (leaves are filled in place, so each side builds its own): read bodies with returns at several depths, inside nested
    definitions and quotes, synthesized containers without positions around read ones, a return without a position, partly located nodes and raw
    Python values a macro splices in."""
    expression, symbol = models.Expression, models.Symbol

    def read() -> list[object]:
        return list(
            hy.read_many(
                "(setv a 1)\n"
                "(when (> a 0)\n  (for [i [1 2]] (if (= i 2) (return [i #{a} {:k (return a)}]) (print #(i a)))))\n"
                "(fn [z] (return z))\n"
                "'(return q)\n"
                "(return)\n"
                "a",
                filename="<route_read>",
            )
        )

    def synthesized() -> list[object]:
        user = hy.read("\n\n  (if (> x 0) (return (+ x 1)) (setv y 2))")
        wrapped = expression([symbol("do"), user, models.List([symbol("k"), expression([symbol("return"), symbol("w")])])])
        bare = _unlocated(hy.read("(when b (do (return (f (g 1)))))"))
        return [wrapped, bare, expression([symbol("do"), _unlocated(user)]), symbol("x")]

    def partly_located() -> list[object]:
        located = expression([symbol("g"), expression([symbol("return"), symbol("y")])])
        located.start_line, located.start_column = 7, 3  # only the start, as a macro that copies some fields would leave it
        outer = hy.read("\n\n\n (do)")
        return [expression([symbol("h"), located, models.Dict([models.Keyword("k"), located])]).replace(outer, recursive=False), symbol("r")]

    def raw_values() -> list[object]:
        container = hy.read("(do (return 1))")
        mixed = expression([symbol("f"), [models.Integer(1), "s"], 2.5, expression([symbol("return"), None])])
        return [models.Expression([*container, mixed]).replace(container, recursive=False), symbol("r")]

    def deep() -> list[object]:
        return [hy.read(_nested_return_source(12))]

    return {"read": read, "synthesized": synthesized, "partly-located": partly_located, "raw-values": raw_values, "deep": deep}


@dataclass(frozen=True)
class _BothWays:
    """The answer of the one-walk _route-returns and of the per-level rebuild for the same input."""

    one_walk: object
    per_level: object


def _exit_forms() -> list[object]:
    """What _build-fn-with-contracts passes: the guard statement and the :post check, synthesized (no positions)."""
    return [
        models.Expression([models.Symbol("do")]),
        models.Expression([models.Symbol("let"), models.List([models.Symbol("%"), models.Symbol("_contract_result")]), models.Symbol("check")]),
    ]


def _routed(route: Callable[[object, list[object]], object], build: Callable[[], list[object]]) -> object:
    body, exit_forms = build(), _exit_forms()
    inputs = _leaf_places(body)
    inputs.update({key: f"exit{place}" for key, place in _leaf_places(exit_forms).items()})
    return [_shape(route(form, exit_forms), inputs) for form in body]


@pytest.mark.parametrize("name", sorted(_route_bodies()))
@pytest.mark.parametrize("walk", ["one-walk", "hys-own"])
def test_route_returns_answers_what_the_per_level_rebuild_answers(name: str, walk: str) -> None:
    """The same types, children, positions (also of nodes without their own) and shared leaves as the per-level rebuild -- with the one walk in
    place and with Hy's own replace (the container levels never fall back to a recursive copy)."""
    macros, build = _doeff_macros(), _route_bodies()[name]

    def both() -> _BothWays:
        return _BothWays(_routed(macros._route_returns, build), _routed(_route_returns_per_level, build))

    answers = both() if walk == "one-walk" else _without_one_walk(both)
    assert answers.one_walk == answers.per_level


_ROUTED_DEFK_SOURCE = """\
(require doeff-hy.macros [defk])
(import doeff [do :as _doeff-do])
(defmacro synthesized-body [x]
  (import hy)
  (hy.models.Expression [(hy.models.Symbol "when") x
    (hy.models.Expression [(hy.models.Symbol "return")
      (hy.models.Expression [(hy.models.Symbol "+") x (hy.models.Integer 1)])])]))
(defk routed [x]
  {:pre [(: x int)] :post [(: % int)]}
  (when (> x 3)
    (for [i (range x)]
      (if (= i 2) (return i) (print [i {:k #{x}}]))))
  (synthesized-body x)
  (fn [z] (return z))
  x)
"""


@pytest.mark.parametrize("walk", ["one-walk", "hys-own"])
def test_a_defk_with_returns_compiles_to_the_same_code_as_the_per_level_rebuild(monkeypatch: pytest.MonkeyPatch, walk: str) -> None:
    """Code objects (bytes, constants, line table, positions) of a defk with returns, nested definitions and a macro-made body without positions
    are the same as with the per-level _route-returns."""
    macros = _doeff_macros()

    def both() -> _BothWays:
        one_walk = _code_picture(_compiled(_ROUTED_DEFK_SOURCE, "routed_defk"))
        with monkeypatch.context() as patch:
            patch.setattr(macros, "_route_returns", _route_returns_per_level)
            per_level = _code_picture(_compiled(_ROUTED_DEFK_SOURCE, "routed_defk"))
        return _BothWays(one_walk, per_level)

    answers = both() if walk == "one-walk" else _without_one_walk(both)
    assert answers.one_walk == answers.per_level


def _nested_return_source(depth: int) -> str:
    """A body form with a return at depth ``depth``: (if c0 (if c1 ... (return x) ...) None) -- ``depth`` + 1 expressions."""
    body = "(return x)"
    for level in reversed(range(depth)):
        body = f"(if c{level} {body} None)"
    return body


#: Upper bounds of the regression. _route-returns alone builds one node per container and the return's exit (measured with
#: Hy 1.3.1: depth + 8 with the one walk, depth + 12 with Hy's own replace -- depth 40 builds 48; the per-level rebuild builds 1068 at depth 40).
_ROUTE_BUILT_OVER_DEPTH = 15
_ROUTE_BUILT_AT_40 = 100
#: A whole defk expansion and compile at depth 40 builds at most this many times what depth 10 builds (measured: 859 / 559 with the one
#: walk, 2559 / 834 with the per-level rebuild).
_DEFK_BUILT_RATIO_40_TO_10 = 2


def _route_built(monkeypatch: pytest.MonkeyPatch, route: Callable[[object, list[object]], object], depth: int) -> int:
    form, exit_forms = hy.read(_nested_return_source(depth)), _exit_forms()
    return _expressions_built(monkeypatch, lambda: route(form, exit_forms))


def _defk_built(monkeypatch: pytest.MonkeyPatch, depth: int) -> int:
    source = (
        "(require doeff-hy.macros [defk])\n(import doeff [do :as _doeff-do])\n"
        f"(defk nested [x]\n  {{:pre [(: x int)] :post [(: % int)]}}\n  {_nested_return_source(depth)}\n  x)\n"
    )
    forms = hy.read_many(source, filename=f"<nested_{depth}>")
    module = types.ModuleType(f"nested_{depth}")
    return _expressions_built(monkeypatch, lambda: hy.compiler.hy_compile(forms, module))


@pytest.mark.parametrize("depth", [10, 40])
def test_route_returns_builds_each_container_of_a_nested_body_once(monkeypatch: pytest.MonkeyPatch, depth: int) -> None:
    """A return at depth 10 and 40: _route-returns builds at most depth + _ROUTE_BUILT_OVER_DEPTH expressions (one per container, then the exit),
    with the one walk and with Hy's own replace; the per-level rebuild builds more than depth squared / 4 (the test fails on the state before)."""
    macros = _doeff_macros()
    built = _route_built(monkeypatch, macros._route_returns, depth)
    hys_own = _without_one_walk(lambda: _route_built(monkeypatch, macros._route_returns, depth))
    per_level = _route_built(monkeypatch, _route_returns_per_level, depth)
    print(f"route-returns depth={depth}: built={built} hys_own={hys_own} per_level={per_level}")
    assert built <= depth + _ROUTE_BUILT_OVER_DEPTH, (built, per_level)
    assert hys_own <= depth + _ROUTE_BUILT_OVER_DEPTH, (hys_own, per_level)
    if depth == 40:
        assert built <= _ROUTE_BUILT_AT_40, built
    assert per_level > depth * depth // 4, per_level


def test_a_defk_expansion_grows_linearly_with_the_depth_of_its_body(monkeypatch: pytest.MonkeyPatch) -> None:
    """The whole defk (expansion and compile) at depth 40 builds at most _DEFK_BUILT_RATIO_40_TO_10 times what depth 10 builds."""
    at_10, at_40 = _defk_built(monkeypatch, 10), _defk_built(monkeypatch, 40)
    print(f"defk expressions built: depth10={at_10} depth40={at_40}")
    assert at_40 <= _DEFK_BUILT_RATIO_40_TO_10 * at_10, (at_10, at_40)
