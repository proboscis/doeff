"""Commit-time check that a Python test marked realtime is listed in tests/realtime_tests.toml.

A test marked `pytest.mark.realtime` without its row in the registry failed only after it reached main, because the test that compares the
two over the whole repo (tests/semgrep/test_realtime_tests_registry.py) is not run by the commit hooks. This script is the one reader of the
Python marks and of the scope they count in, shared by the commit hooks (the realtime-registry entry of .pre-commit-config.yaml and
scripts/git-hooks/pre-commit) and by that test, so they cannot disagree.

Usage (at the repo root): `python scripts/check_realtime_registry.py` -- judges the staged snapshot (the git index), not the working tree:
- every mark in a staged .py file has a row in the staged registry, and
- when the registry itself is staged, every row that names a Python file has its mark in the staged snapshot.
Marks in Hy tests are not read here (that needs the doeff_hy environment); the whole-repo test checks them.
It reads files only (no test, no build). Exit 0 = they match (or nothing relevant is staged), 1 = mismatches named on stderr, 2 = the staged
files could not be read. Standard library only.
"""

from __future__ import annotations

import ast
import fnmatch
import subprocess
import sys
import tempfile
import tomllib
from collections.abc import Collection, Iterable, Iterator, Mapping
from dataclasses import dataclass
from pathlib import Path, PurePosixPath

REGISTRY = "tests/realtime_tests.toml"
MARK = "realtime"
# Samples of the semgrep rules: they hold hits on purpose and are not run
FIXTURES = "tests/semgrep/fixtures"
# Same scope as paths.include of the semgrep rule doeff-no-sleep-in-tests (tests/semgrep/test_realtime_tests_registry.py compares the two)
REACH_DIR = "tests"
REACH_NAMES = ("test_*.py", "*_test.py", "conftest.py")


def _is_realtime(node: ast.expr) -> bool:
    """Return whether the expression ends in .mark.realtime."""
    return (
        isinstance(node, ast.Attribute)
        and node.attr == "realtime"
        and isinstance(node.value, ast.Attribute)
        and node.value.attr == "mark"
    )


def _declares_pytestmark(statement: ast.stmt) -> bool:
    return isinstance(statement, ast.Assign) and any(
        isinstance(target, ast.Name) and target.id == "pytestmark" for target in statement.targets
    )


def _module_marks(tree: ast.Module, key: str) -> Iterator[str]:
    values = (
        value
        for statement in tree.body
        if isinstance(statement, ast.Assign) and _declares_pytestmark(statement)
        for value in (
            statement.value.elts
            if isinstance(statement.value, (ast.List, ast.Tuple))
            else (statement.value,)
        )
    )
    if any(_is_realtime(value) for value in values):
        yield key


def _function_marks(body: list[ast.stmt], prefix: str) -> Iterator[str]:
    """Yield registry keys for realtime-decorated functions within nested class scopes or the module."""
    for node in body:
        if isinstance(node, ast.ClassDef):
            yield from _function_marks(node.body, f"{prefix}::{node.name}")
        elif isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and any(
            _is_realtime(decorator) for decorator in node.decorator_list
        ):
            yield f"{prefix}::{node.name}"


def realtime_marks(source: str, key: str) -> set[str]:
    """The registry keys that ``source`` (the file named ``key``) declares realtime."""
    tree = ast.parse(source)
    return {*_module_marks(tree, key), *_function_marks(tree.body, key)}


def in_reach(relative: str) -> bool:
    """Whether the rule's paths.include reaches the file at ``relative`` (a path from the repo root)."""
    path = PurePosixPath(relative)
    return path.suffix == ".py" and (
        REACH_DIR in path.parts[:-1]
        or any(fnmatch.fnmatchcase(path.name, name) for name in REACH_NAMES)
    )


def is_under(relative: str, directory: str) -> bool:
    """Whether the file at ``relative`` is inside ``directory`` (both from the repo root)."""
    return relative.startswith(f"{directory}/")


def is_watched(relative: str, suites: Iterable[str]) -> bool:
    """Whether marks count in the file at ``relative``: in the rule's reach, outside its fixtures and the registry's [suites]."""
    return in_reach(relative) and not any(is_under(relative, directory) for directory in (FIXTURES, *suites))


def declared_marks(sources: Mapping[str, str]) -> set[str]:
    """The registry keys declared by the Python ``sources`` (path from the repo root -> contents)."""
    return {mark for relative, source in sources.items() if MARK in source for mark in realtime_marks(source, relative)}


@dataclass(frozen=True)
class RegistryMismatch:
    """Registry keys on one side only: unlisted = marked without a row, unmarked = a row without the mark."""

    unlisted: tuple[str, ...]
    unmarked: tuple[str, ...]

    @property
    def empty(self) -> bool:
        """Return True when the marks and the rows match."""
        return not self.unlisted and not self.unmarked


@dataclass(frozen=True)
class UnreadableIndex:
    """The staged files could not be read, with the reason."""

    reason: str


Outcome = RegistryMismatch | UnreadableIndex


def _git(repo: Path, *args: str) -> str:
    """Return the stdout of `git -C repo args`, raising CalledProcessError when git fails."""
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def _repo_root() -> Path:
    """Return the top-level directory of the git repository containing the current directory."""
    return Path(_git(Path.cwd(), "rev-parse", "--show-toplevel").strip())


def _staged_texts(repo: Path, paths: Collection[str]) -> dict[str, str]:
    """Return the staged contents of those of ``paths`` that are in the index."""
    if not paths:
        return {}
    listed = _git(repo, "--literal-pathspecs", "ls-files", "-z", "--", *sorted(paths)).split("\0")
    indexed = [path for path in listed if path in paths]
    with tempfile.TemporaryDirectory(prefix="doeff-realtime-registry-") as tmp:
        _git(repo, "checkout-index", f"--prefix={tmp}/", "--", *indexed)
        return {path: (Path(tmp) / path).read_text(encoding="utf-8") for path in indexed}


def _file_of(key: str) -> str:
    """The file a registry key names."""
    return key.partition("::")[0]


def staged_mismatch(repo: Path) -> RegistryMismatch:
    """Return mismatches between staged Python marks and registry rows. Check stale rows when the registry changes."""
    changed = {path for path in _git(repo, "diff", "--cached", "--name-only", "--diff-filter=d", "-z").split("\0") if path}
    sources = _staged_texts(repo, {path for path in changed if in_reach(path)})
    if REGISTRY not in changed and not declared_marks(sources):
        return RegistryMismatch(unlisted=(), unmarked=())
    registry = tomllib.loads(_staged_texts(repo, {REGISTRY})[REGISTRY])
    rows, suites = set(registry["tests"]), registry["suites"]
    declared = declared_marks({path: source for path, source in sources.items() if is_watched(path, suites)})
    unmarked: set[str] = set()
    if REGISTRY in changed:
        python_rows = {key for key in rows if _file_of(key).endswith(".py")}
        named = {path for path in map(_file_of, python_rows) if is_watched(path, suites)}
        unmarked = python_rows - declared_marks(_staged_texts(repo, named))
    return RegistryMismatch(unlisted=tuple(sorted(declared - rows)), unmarked=tuple(sorted(unmarked)))


def read_outcome() -> Outcome:
    """Return the mismatch of the staged snapshot of the current repo, or UnreadableIndex."""
    try:
        return staged_mismatch(_repo_root())
    except subprocess.CalledProcessError as exc:
        return UnreadableIndex(reason=f"{exc}: {exc.stderr}")
    except (OSError, SyntaxError, ValueError, KeyError) as exc:  # ValueError covers undecodable text and broken TOML
        return UnreadableIndex(reason=f"{type(exc).__name__}: {exc}")


def _mismatch_lines(mismatch: RegistryMismatch) -> list[str]:
    """Return the message lines for each mismatch, with the row to add for a mark that has none."""
    unlisted = [
        f"realtime registry: {key} is marked realtime but has no row in {REGISTRY} -- add this row under [tests] and stage it:\n"
        f'  "{key}" = "<one line: what wall-clock behavior is under test>"'
        for key in mismatch.unlisted
    ]
    unmarked = [
        f"realtime registry: {REGISTRY} lists {key}, which is not marked realtime in the staged files -- remove the row or mark the test"
        for key in mismatch.unmarked
    ]
    return unlisted + unmarked


def report(outcome: Outcome) -> int:
    """Print the outcome on stderr when it is not clean, returning 0 for a match, 1 for mismatches, 2 for an unreadable index."""
    match outcome:
        case UnreadableIndex(reason=reason):
            print(f"realtime registry: cannot read the staged files: {reason}", file=sys.stderr)
            return 2
        case RegistryMismatch() as mismatch:
            if mismatch.empty:
                return 0
            for line in _mismatch_lines(mismatch):
                print(line, file=sys.stderr)
            print("realtime registry: only Python tests are checked here; marks in Hy tests are checked by"
                  " tests/semgrep/test_realtime_tests_registry.py", file=sys.stderr)
            return 1


def main() -> int:
    """Return the exit status for the staged snapshot of the current repo."""
    return report(read_outcome())


if __name__ == "__main__":
    raise SystemExit(main())
