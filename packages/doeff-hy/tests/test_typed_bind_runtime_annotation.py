"""The runtime expansion of a typed binding `(<- x T e)` keeps the declared type T as a local annotation of x.

The runtime expansion used to write `x = …` followed by `assert isinstance(x, tuple)`: `runtime_type_form` drops the element
types of T (only the outer type can be passed to isinstance), so a static reader of the expanded AST (doeff-effect-analyzer)
saw only `tuple` and could not follow a field call on an element of x. The expansion now writes `x: "T" = …` for a binding
whose name is a Symbol and whose type has a source form (`_type-source`); the isinstance check is the same as before, and a
local annotation is never evaluated by Python, so the runtime behaviour does not change.
"""

from __future__ import annotations

import ast
from types import ModuleType

import hy
import hy.compiler
import pytest

import doeff_hy  # noqa: F401 - registers the Hy import hook
from doeff import run
from doeff_core_effects import reader

_HEAD = """
(require doeff-hy.macros *)
(import doeff-hy.macros *)
(import doeff_core_effects._effects [Ask])
"""

_SOURCE = _HEAD + """
(defclass Box [] (setv value None))

(defk typed-element []
  {:pre [] :post [(: % tuple)]}
  (<- xs (of tuple str) (Ask "k"))
  xs)

(defk typed-optional []
  {:pre [] :post [(: % #(str None))]}
  (<- v #(str None) (Ask "k"))
  v)

(defk untyped []
  {:pre [] :post [(: % str)]}
  (<- v (Ask "k"))
  v)

(defk described []
  {:pre [] :post [(: % str)]}
  (<- v "any answer" (Ask "k"))
  v)

(defk attribute-target [box]
  {:pre [(: box Box)] :post [(: % str)]}
  (<- (. box value) str (Ask "k"))
  box.value)

(defk wrong []
  {:pre [] :post [(: % int)]}
  (<- v int (Ask "k"))
  v)
"""


def _python(source: str) -> ast.Module:
    module = ModuleType("doeff_hy_typed_bind_runtime_annotation_expansion")
    return hy.compiler.hy_compile(hy.read_many(source), module)


def _function(tree: ast.Module, name: str) -> ast.FunctionDef:
    found = [node for node in ast.walk(tree) if isinstance(node, ast.FunctionDef) and node.name == name]
    assert found, [node.name for node in ast.walk(tree) if isinstance(node, ast.FunctionDef)]
    return found[0]


def _annotations(fn: ast.FunctionDef) -> dict[str, str]:
    # `_contract_result` is the annotation defk writes for its :post contract, not one of a binding.
    return {
        node.target.id: ast.literal_eval(node.annotation)
        for node in ast.walk(fn)
        if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name)
        and node.target.id != "_contract_result"
    }


def _isinstance_checks(fn: ast.FunctionDef, name: str) -> list[str]:
    # The direct check of the bound name (the TypeError fallback through runtime-class is left out).
    return [
        ast.unparse(node)
        for node in ast.walk(fn)
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "isinstance"
        and isinstance(node.args[0], ast.Name) and node.args[0].id == name
        and not isinstance(node.args[1], ast.Call)
    ]


@pytest.fixture(scope="module")
def tree() -> ast.Module:
    return _python(_SOURCE)


@pytest.fixture(scope="module")
def mod() -> ModuleType:
    module = ModuleType("doeff_hy_typed_bind_runtime_annotation_probe")
    hy.eval(hy.read_many(_SOURCE), module=module)
    return module


def test_a_typed_binding_keeps_the_element_type_as_an_annotation(tree: ast.Module) -> None:
    fn = _function(tree, "typed_element")
    assert _annotations(fn) == {"xs": "tuple[str]"}
    # The isinstance check is the same outer type as before (element types cannot be checked at runtime).
    assert _isinstance_checks(fn, "xs") == ["isinstance(xs, tuple)"]


def test_a_tuple_type_is_annotated_as_a_union(tree: ast.Module) -> None:
    fn = _function(tree, "typed_optional")
    assert _annotations(fn) == {"v": "str | None"}
    assert _isinstance_checks(fn, "v") == ["isinstance(v, (str, None.__class__))"]


@pytest.mark.parametrize("name", ["untyped", "described", "attribute_target"])
def test_no_annotation_without_a_type_source_or_a_symbol_name(tree: ast.Module, name: str) -> None:
    fn = _function(tree, name)
    assert _annotations(fn) == {}


def test_runtime_type_form_contract_is_unchanged(mod: ModuleType) -> None:
    # `(of tuple str)` is checked at run time by its outer type only: a tuple of any elements
    # passes, a non-tuple is refused.
    assert run(reader(env={"k": (1, 2)})(mod.typed_element())) == (1, 2)
    with pytest.raises(Exception, match="expected tuple, got str"):
        run(reader(env={"k": "s"})(mod.typed_element()))


def test_runtime_answers_are_unchanged(mod: ModuleType) -> None:
    assert run(reader(env={"k": ("a", "b")})(mod.typed_element())) == ("a", "b")
    assert run(reader(env={"k": None})(mod.typed_optional())) is None
    assert run(reader(env={"k": "s"})(mod.untyped())) == "s"
    box = mod.Box()
    assert run(reader(env={"k": "s"})(mod.attribute_target(box))) == "s"


def test_runtime_type_check_still_rejects(mod: ModuleType) -> None:
    with pytest.raises(Exception, match="expected int, got str"):
        run(reader(env={"k": "s"})(mod.wrong()))
