"""The per-module index (:class:`PythonFacts`) answers every global the same as the per-name walk it replaced (kept as ``_bound_source_before``)."""

import ast
import sys
from pathlib import Path

import pytest

from doeff_hy_bytecode_guard import _bound_source as now

sys.path.insert(0, str(Path(__file__).parent))
import _bound_source_before as before  # noqa: E402

ROOTS = [Path(now.__file__).parents[1]]


def _sources() -> list[Path]:
    return sorted(path for root in ROOTS for path in root.rglob("*.py"))


def _globals(body: tuple[ast.stmt, ...]) -> set[str]:
    names: set[str] = set()
    for statement in body:
        for node in ast.walk(statement):
            match node:
                case ast.Name(id=found):
                    names.add(found)
                case ast.Global(names=listed) | ast.Nonlocal(names=listed):
                    names.update(listed)
                case ast.alias(name=found, asname=alias):
                    names.add(alias or found.partition(".")[0])
                case ast.FunctionDef(name=found) | ast.AsyncFunctionDef(name=found) | ast.ClassDef(name=found):
                    names.add(found)
    return names | {"absent_name_xyz"}


@pytest.mark.parametrize("path", _sources(), ids=str)
def test_the_index_answers_every_global_as_the_walk_did(path: Path) -> None:
    try:
        body = tuple(ast.parse(path.read_text(encoding="utf-8"), filename=str(path)).body)
    except (SyntaxError, ValueError, UnicodeDecodeError):
        pytest.skip("unreadable")
    facts = now._python_facts(body)
    for name in sorted(_globals(body)):
        old = before._python_binding(body, name)
        new = now._python_binding(facts, name)
        assert (new.statements, new.mutators, new.imports, new.bound, new.unresolved) == (
            tuple(now.Statement(s.text, s.loads, s.attributes) for s in old.statements),
            old.mutators,
            tuple(now.ImportedName(i.module, i.level, i.name) for i in old.imports),
            old.bound,
            old.unresolved,
        ), name
