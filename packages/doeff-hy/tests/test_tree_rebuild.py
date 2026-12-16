"""Test the one-walk rebuild of the tree after macro expansion (doeff_hy_bytecode_guard._tree_rebuild).

Hy 1.3.1's ``Sequence.replace(call, recursive=True)`` copies each child's subtree with ``as_model`` and then calls ``replace`` on the copy,
which copies the grandchildren again -- the work is the size of the tree times its depth. The replacement makes the same copy in one walk.
These tests pin down: the answer is the same as Hy's own (types, extra fields, positions, which leaves are shared, errors), a nested tree is
copied once per node, the entries of the bytecode guard put it in place whether or not Hy is already loaded, another Hy version keeps Hy's code
and says so, and uninstall puts Hy's code back.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
import textwrap
import types
from collections.abc import Callable, Iterator
from functools import cache
from pathlib import Path
from typing import TypeVar

import hy
import hy.compiler
import hy.errors
import pytest
from doeff_hy_bytecode_guard import _loader_hooks as loader_hooks
from doeff_hy_bytecode_guard import _records as records
from doeff_hy_bytecode_guard import _tree_rebuild as tree_rebuild
from hy import models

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
    """build() with Hy's own Sequence.replace (the state before this change), then the one walk again."""
    tree_rebuild.uninstall()
    try:
        assert not tree_rebuild.installed()
        return build()
    finally:
        assert tree_rebuild.install()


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


def test_uninstall_puts_hys_own_replace_back() -> None:
    original = tree_rebuild.original_replace()
    tree_rebuild.uninstall()
    assert vars(models.Sequence)["replace"] is original
    assert not tree_rebuild.installed()
    tree_rebuild.install_if_hy_loaded()  # the automatic entry does not undo an uninstall
    assert not tree_rebuild.installed()
    assert tree_rebuild.install()
    assert tree_rebuild.installed()


# ---------------------------------------------------------------------------
# Hy versions


def test_another_hy_version_keeps_hys_code_and_says_why(monkeypatch: pytest.MonkeyPatch) -> None:
    tree_rebuild.uninstall()
    monkeypatch.setattr(tree_rebuild, "VERIFIED_HY_VERSION", "0.0.0-not-this-hy")
    with pytest.warns(tree_rebuild.HyTreeRebuildWarning, match=r"running Hy is 1\.3\.1.*checked against Hy 0\.0\.0-not-this-hy"):
        assert not tree_rebuild.install()
    assert not tree_rebuild.installed()
    assert vars(models.Sequence)["replace"] is tree_rebuild.original_replace()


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
        print(_tree_rebuild.installed(), 'one_walk_user' not in sys.modules or sys.modules['one_walk_user'].value)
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
        "(defmacro in-place? [] (import doeff_hy_bytecode_guard._tree_rebuild :as t) (t.installed))\n"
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
