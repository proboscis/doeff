"""A test under tests/ that imports a package the Python Compatibility CI does not install says so before the import.

That CI (.github/workflows/python-compatibility.yml) runs tests/ in a venv holding only the core packages. A module-level import of
another package of this repo stops the collection there, and one such file turns the run of every Python version red, while the daily
run, whose venv holds every package, stays green. So each such import comes after a ``pytest.importorskip`` of its package in the same file, or
the workflow names the file in ``--ignore``.

The same run is the only one on a Python older than 3.14, where an annotation is evaluated when its def runs: a name that is missing, or
imported under ``TYPE_CHECKING`` alone, stops the import there and passes unseen on 3.14. The last tests here find such names on any Python.
"""

from __future__ import annotations

import ast
import re
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github" / "workflows" / "python-compatibility.yml"
#: Where a package keeps its import roots, relative to its dir.
SOURCE_DIRS = (".", "src", "python")
#: Sample inputs the checks read as text; pytest does not collect them.
NOT_COLLECTED = ROOT / "tests" / "semgrep" / "fixtures"

#: The oldest Python the root package supports (``requires-python``), as ruff writes it.
OLDEST_PYTHON = "py311"


def _import_roots(package: Path) -> set[str]:
    """The top-level modules a package dir provides."""
    return {
        init.parent.name
        for source in SOURCE_DIRS
        for init in (package / source).glob("doeff*/__init__.*")
        if init.suffix in {".py", ".hy"}
    }


def _absent_roots(workflow: str) -> set[str]:
    """The import roots of the packages of this repo that the workflow's test venv does not hold."""
    installed = set(re.findall(r"\./packages/([\w-]+)", workflow))
    return {
        root
        for package in (ROOT / "packages").iterdir()
        if package.is_dir() and package.name not in installed
        for root in _import_roots(package)
    }


def _ignored_files(workflow: str) -> set[str]:
    """The files the workflow leaves out of the run by name."""
    return set(re.findall(r"--ignore=(\S+)", workflow))


def _imported_roots(statement: ast.stmt) -> set[str]:
    """The top-level modules one import statement reads (empty for other statements)."""
    match statement:
        case ast.Import(names=names):
            return {alias.name.split(".")[0] for alias in names}
        case ast.ImportFrom(module=str(module), level=0):
            return {module.split(".")[0]}
        case _:
            return set()


def _skipped_root(statement: ast.stmt) -> set[str]:
    """The module a ``pytest.importorskip("name", ...)`` statement asks for (empty for other statements)."""
    match statement:
        case ast.Expr(value=ast.Call(func=ast.Attribute(attr="importorskip"), args=[ast.Constant(value=str(name)), *_])):
            return {name.split(".")[0]}
        case _:
            return set()


def unguarded_imports(source: str, absent: set[str]) -> list[str]:
    """The absent roots a module imports at its top level before asking for them, as ``line: root``."""
    if not any(root in source for root in absent):
        return []  # parsing every test file takes most of this check's time
    asked: set[str] = set()
    found: list[str] = []
    for statement in ast.parse(source).body:
        asked |= _skipped_root(statement)
        found += [f"{statement.lineno}: {root}" for root in sorted((_imported_roots(statement) & absent) - asked)]
    return found


@pytest.mark.parametrize(
    ("source", "expected"),
    [
        ("from doeff_git import GitCommit\n", ["1: doeff_git"]),
        ("import doeff_git.effects\n", ["1: doeff_git"]),
        ('from doeff_git import GitCommit\npytest.importorskip("doeff_git")\n', ["1: doeff_git"]),
        ('pytest.importorskip("doeff_git")\nfrom doeff_git import GitCommit\n', []),
        ('pytest.importorskip("doeff_openai")\nfrom doeff_git import GitCommit\n', ["2: doeff_git"]),
        ("from doeff_vm import Pass\n", []),
    ],
    ids=["from", "import", "asked-too-late", "asked-first", "asked-for-another", "installed"],
)
def test_only_an_import_after_its_skip_passes(source: str, expected: list[str]) -> None:
    assert unguarded_imports(source, {"doeff_git", "doeff_openai"}) == expected


def test_the_venv_lacks_the_packages_outside_the_core() -> None:
    absent = _absent_roots(WORKFLOW.read_text(encoding="utf-8"))
    assert {"doeff_git", "doeff_indexer", "doeff_openai"} <= absent
    assert absent.isdisjoint({"doeff_vm", "doeff_core_effects", "doeff_hy", "doeff_time"})


def test_every_root_test_can_be_collected_in_the_compatibility_venv() -> None:
    workflow = WORKFLOW.read_text(encoding="utf-8")
    absent, ignored = _absent_roots(workflow), _ignored_files(workflow)
    found = [
        f"{path.relative_to(ROOT).as_posix()}:{line}"
        for path in sorted((ROOT / "tests").rglob("*.py"))
        if NOT_COLLECTED not in path.parents and path.relative_to(ROOT).as_posix() not in ignored
        for line in unguarded_imports(path.read_text(encoding="utf-8"), absent)
    ]
    assert found == [], "ask for the package with pytest.importorskip before importing it"


def _names_missing_on_the_oldest_python(*paths: Path) -> list[str]:
    """The names no import or definition gives at run time, read as the oldest supported Python would (``path:line:column: message``)."""
    pytest.importorskip("ruff", reason="ruff is a tool of the dev group, which the compatibility venv leaves out")
    command = [sys.executable, "-m", "ruff", "check", "--isolated", "--no-cache", "--target-version", OLDEST_PYTHON]
    # Sample inputs are read as text, never imported.
    rules = ["--select", "F821,TC004", "--exclude", "fixtures", "--output-format", "concise"]
    done = subprocess.run([*command, *rules, *map(str, paths)], cwd=ROOT, capture_output=True, text=True, check=False)
    assert done.returncode in {0, 1}, done.stderr
    return [line for line in done.stdout.splitlines() if re.search(r": (F821|TC004|invalid-syntax)\b", line)]


def test_every_name_of_the_packages_is_there_on_the_oldest_python() -> None:
    assert _names_missing_on_the_oldest_python(ROOT / "doeff", ROOT / "packages") == []


@pytest.mark.parametrize(
    ("source", "rule"),
    [
        ("def f(x: Missing) -> None: ...\n", "F821"),
        ("from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from ast import AST\ndef f(x: AST) -> None: ...\n", "TC004"),
    ],
    ids=["undefined", "imported-for-type-checking-only"],
)
def test_a_name_only_python_3_14_forgives_is_found(tmp_path: Path, source: str, rule: str) -> None:
    (tmp_path / "sample.py").write_text(source, encoding="utf-8")
    (found,) = _names_missing_on_the_oldest_python(tmp_path / "sample.py")
    assert rule in found


def test_no_python_version_of_the_ci_fails_behind_a_green_run() -> None:
    """Free-threaded 3.14 was once a job whose failure left the run green, and nobody saw it fail."""
    assert "continue-on-error" not in WORKFLOW.read_text(encoding="utf-8")
