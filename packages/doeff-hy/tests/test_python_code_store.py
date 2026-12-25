"""Python sources under a configuration that writes no bytecode and names the store (doeff_hy_bytecode_guard._loader_hooks._python_code).

The tree the sources live in may be on a disk where writes are expensive and may be removed and made again at the same path. Python's own .pyc check compares only the source's
time (seconds) and size, so a .pyc kept outside the tree could be run for a different source of the same time and size. The store is keyed by the source content.
"""

import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import pytest

GUARD_ROOT = Path(__file__).resolve().parents[1] / "src"

#: The same time for every source: a checkout may stamp all files with the time of its commit.
STAMP = 1_798_211_192

#: Install the guard, import mod from the tree, print its value and how many times the source was compiled.
_PROBE = """\
import sys
import importlib.machinery as machinery
sys.path.insert(0, {guard_root!r})
if {guard!r}:
    import doeff_hy_bytecode_guard
compiled = []
previous = machinery.SourceFileLoader.source_to_code
def counting(self, data, path, *args, **kwargs):
    compiled.append(path)
    return previous(self, data, path, *args, **kwargs)
machinery.SourceFileLoader.source_to_code = counting
if {guard!r}:
    doeff_hy_bytecode_guard.install()
sys.path.insert(0, {tree!r})
import mod
print(mod.value, sum(path.endswith("mod.py") for path in compiled), mod.where.__code__.co_filename)
"""


@dataclass(frozen=True)
class _Ran:
    """What one new process saw of mod: its value, how many times it was compiled, and the file name in its code."""

    value: int
    compiled: int
    where: Path


def _tree(root: Path, value: int) -> Path:
    """Make the tree root with one module whose content differs only in value (same size, same time)."""
    root.mkdir(parents=True)
    source = root / "mod.py"
    source.write_text(f"value = {value}\n\n\ndef where():\n    return value\n")
    os.utime(source, (STAMP, STAMP))
    return source


def _run(tree: Path, *, guard: bool = True, **settings: str) -> _Ran:
    """Import mod of tree in a new process whose environment is settings alone."""
    code = _PROBE.format(guard_root=str(GUARD_ROOT), guard=guard, tree=str(tree))
    done = subprocess.run(
        [sys.executable, "-S", "-c", code], env=settings, capture_output=True, text=True, timeout=60, check=False
    )
    assert done.returncode == 0, done.stderr
    value, compiled, where = done.stdout.split()
    return _Ran(int(value), int(compiled), Path(where))


def _no_write(store: Path) -> dict[str, str]:
    return {"PYTHONDONTWRITEBYTECODE": "1", "DOEFF_HY_CODE_STORE": str(store)}


def _files(root: Path) -> list[Path]:
    return [path for path in root.rglob("*") if path.is_file()]


def test_a_tree_made_again_at_the_same_path_runs_its_own_source(tmp_path: Path) -> None:
    """The same path, time and size with a different content — the new content runs."""
    tree, settings = tmp_path / "tree", _no_write(tmp_path / "store")
    first = _tree(tree, 1)
    size = first.stat().st_size
    assert _run(tree, **settings).value == 1
    first.unlink()
    tree.rmdir()  # also: nothing else was left in the tree
    second = _tree(tree, 2)
    assert (second.stat().st_size, int(second.stat().st_mtime)) == (size, STAMP)
    assert _run(tree, **settings).value == 2


def test_a_pyc_kept_outside_the_tree_by_path_runs_the_previous_source(tmp_path: Path) -> None:
    """The failing form this module avoids: Python's own PYTHONPYCACHEPREFIX, without the content key, runs the previous tree's code."""
    tree, settings = tmp_path / "tree", {"PYTHONPYCACHEPREFIX": str(tmp_path / "pycache")}
    _tree(tree, 1).exists()
    assert _run(tree, guard=False, **settings).value == 1
    (tree / "mod.py").unlink()
    tree.rmdir()
    _tree(tree, 2)
    assert _run(tree, guard=False, **settings).value == 1  # stale


def test_two_trees_with_the_same_module_name_run_their_own_sources_at_once(tmp_path: Path) -> None:
    settings = _no_write(tmp_path / "store")
    trees = [tmp_path / "a", tmp_path / "b"]
    for value, tree in enumerate(trees, start=1):
        _tree(tree, value)
    for _ in range(3):
        with ThreadPoolExecutor(2) as pool:
            assert [ran.value for ran in pool.map(lambda tree: _run(tree, **settings), trees)] == [1, 2]


def test_a_second_tree_with_the_same_source_does_not_compile_and_names_its_own_file(tmp_path: Path) -> None:
    settings = _no_write(tmp_path / "store")
    _tree(tmp_path / "a", 1)
    _tree(tmp_path / "b", 1)
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")
    assert _run(tmp_path / "b", **settings) == _Ran(1, 0, tmp_path / "b" / "mod.py")
    assert _files(tmp_path / "a") == [tmp_path / "a" / "mod.py"]
    assert _files(tmp_path / "b") == [tmp_path / "b" / "mod.py"]
    assert _files(tmp_path / "store")


def test_a_store_that_cannot_be_written_does_not_stop_the_import(tmp_path: Path) -> None:
    (tmp_path / "file").write_text("")  # the store's parent is a file: no directory can be made below it
    _tree(tmp_path / "a", 1)
    settings = _no_write(tmp_path / "file" / "store")
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")


@pytest.mark.parametrize("settings", [{"PYTHONDONTWRITEBYTECODE": "1"}, {"PYTHONDONTWRITEBYTECODE": "1", "DOEFF_HY_CODE_STORE": "off"}, {}])
def test_without_a_named_store_or_when_bytecode_is_written_python_decides(tmp_path: Path, settings: dict[str, str]) -> None:
    """No named store, or a configuration that writes bytecode: the standard behaviour is unchanged (the user's cache is not filled either)."""
    _tree(tmp_path / "a", 1)
    settings = settings | {"XDG_CACHE_HOME": str(tmp_path / "cache")}
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")
    written = "PYTHONDONTWRITEBYTECODE" not in settings
    assert (tmp_path / "a" / "__pycache__").exists() is written
    assert not (tmp_path / "cache").exists()
