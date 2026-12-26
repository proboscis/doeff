"""Python sources under a configuration that writes no bytecode and names the store (doeff_hy_bytecode_guard._python_code).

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
    # The guard lies inside the checkout: its own .pyc must not be written there, also when mod's is.
    prefix, sys.pycache_prefix = sys.pycache_prefix, "/dev/null"
    import doeff_hy_bytecode_guard, doeff_hy_bytecode_guard._dataclass_code  # the latter is imported by install()
    sys.pycache_prefix = prefix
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


@dataclass(frozen=True)
class _Collected:
    """What one new pytest process did: its exit code and how many times it rewrote the test file."""

    code: int
    rewritten: int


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


#: Put the lookup in place in a process whose guard is already loaded (from its own .pyc, say), then import the modules named on the command line and print the other modules
#: with a Python source that were loaded since.
_FIRST_LOOKUP_PROBE = """\
import os, sys
sys.path.insert(0, {guard_root!r})
from doeff_hy_bytecode_guard import _python_code
assert sys.modules.keys().isdisjoint(sys.argv[1:])
os.environ["DOEFF_HY_CODE_STORE"] = {store!r}
_python_code.install()
sys.path.insert(0, {tree!r})
before = set(sys.modules)
for name in sys.argv[1:]:
    __import__(name)
print(*(new for new in set(sys.modules) - before - set(sys.argv[1:]) if type(sys.modules[new].__spec__.loader).__name__ == "SourceFileLoader"))
"""


def _first_lookup(root: Path, *names: str) -> list[str]:
    """Import names, the first of them as the first lookup of a new process whose Python has no .pyc of anything, and return the other modules loaded from a Python source."""
    code = _FIRST_LOOKUP_PROBE.format(guard_root=str(GUARD_ROOT), store=str(root / "store"), tree=str(root / "tree"))
    settings = {"PYTHONDONTWRITEBYTECODE": "1", "PYTHONPYCACHEPREFIX": str(root / "pycache")}
    done = subprocess.run([sys.executable, "-S", "-c", code, *names], env=settings, capture_output=True, text=True, timeout=60, check=False)
    assert done.returncode == 0, done.stderr
    return done.stdout.split()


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


@pytest.mark.parametrize("last_lines", ['names = ("a", "b")\n', "def flagged(flag=True):\n    return flag\n", "from os import path\n"])
def test_a_source_whose_last_constant_is_a_tuple_is_compiled_once(tmp_path: Path, last_lines: str) -> None:
    """A tuple at the end of a Python source's constants is not a macro record: the code is found again under the one name of code without a record."""
    settings = _no_write(tmp_path / "store")
    for name in ("a", "b"):
        source = _tree(tmp_path / name, 1)
        source.write_text("nothing = None\n" + source.read_text() + last_lines)
    assert isinstance(compile(source.read_text(), "mod.py", "exec").co_consts[-1], tuple)
    assert [_run(tmp_path / name, **settings).compiled for name in ("a", "b", "a")] == [1, 0, 0]


def test_a_pyc_python_takes_is_used_and_a_stale_one_is_replaced_by_the_store(tmp_path: Path) -> None:
    """The .pyc of an earlier source stays in a tree nobody writes bytecode to: the new source is compiled once, not in every process."""
    source, settings = _tree(tmp_path / "a", 1), _no_write(tmp_path / "store")
    assert _run(tmp_path / "a").compiled == 1  # this process writes the .pyc
    assert _run(tmp_path / "a", **settings).compiled == 0
    source.write_text(source.read_text().replace("value = 1", "value = 22"))
    ran = [_run(tmp_path / "a", **settings) for _ in range(2)]
    assert [(one.value, one.compiled) for one in ran] == [(22, 1), (22, 0)]


def test_a_store_that_cannot_be_written_does_not_stop_the_import(tmp_path: Path) -> None:
    (tmp_path / "file").write_text("")  # the store's parent is a file: no directory can be made below it
    _tree(tmp_path / "a", 1)
    settings = _no_write(tmp_path / "file" / "store")
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")


def test_the_tree_setting_stops_the_writes_of_a_process_with_a_named_store(tmp_path: Path) -> None:
    """DOEFF_HY_TREE_BYTECODE=off alone: nothing is written next to the source, and the second process takes the code from the store."""
    settings = {"DOEFF_HY_TREE_BYTECODE": "off", "DOEFF_HY_CODE_STORE": str(tmp_path / "store")}
    _tree(tmp_path / "a", 1)
    assert [_run(tmp_path / "a", **settings).compiled for _ in range(2)] == [1, 0]
    assert _files(tmp_path / "a") == [tmp_path / "a" / "mod.py"]


@pytest.mark.parametrize(
    "settings",
    [{"PYTHONDONTWRITEBYTECODE": "1"}, {"PYTHONDONTWRITEBYTECODE": "1", "DOEFF_HY_CODE_STORE": "off"}, {}, {"DOEFF_HY_TREE_BYTECODE": "off"}],
)
def test_without_a_named_store_or_when_bytecode_is_written_python_decides(tmp_path: Path, settings: dict[str, str]) -> None:
    """No named store, or a configuration that writes bytecode: the standard behaviour is unchanged (the user's cache is not filled either)."""
    _tree(tmp_path / "a", 1)
    settings = settings | {"XDG_CACHE_HOME": str(tmp_path / "cache")}
    assert _run(tmp_path / "a", **settings) == _Ran(1, 1, tmp_path / "a" / "mod.py")
    written = "PYTHONDONTWRITEBYTECODE" not in settings
    assert (tmp_path / "a" / "__pycache__").exists() is written
    assert not (tmp_path / "cache").exists()


#: Install the guard, collect the tree with pytest, and print how many files pytest rewrote.
_COLLECT = """\
import sys
sys.path.insert(0, {guard_root!r})
import doeff_hy_bytecode_guard
doeff_hy_bytecode_guard.install()
import ast
import pytest
parsed = []
previous = ast.parse
def counting(source, filename="<unknown>", *args, **kwargs):
    parsed.append(str(filename))
    return previous(source, filename, *args, **kwargs)
ast.parse = counting
code = pytest.main(["-q", "-p", "no:cacheprovider", "-c", {config!r}, "--rootdir", {tree!r}, *{options!r}, {tree!r}])
print()
print(int(code), sum(path.endswith("test_mod.py") for path in parsed))
"""


def _collect(tree: Path, *options: str, **settings: str) -> _Collected:
    """Run the tests of tree with pytest in a new process and answer its exit code and how many times it rewrote the test file."""
    probe = _COLLECT.format(guard_root=str(GUARD_ROOT), tree=str(tree), config=os.devnull, options=options)
    settings = settings | {"PYTEST_DISABLE_PLUGIN_AUTOLOAD": "1"}
    done = subprocess.run([sys.executable, "-c", probe], env=settings, capture_output=True, text=True, timeout=60, check=False)
    assert done.returncode == 0, done.stderr
    code, rewritten = done.stdout.split()[-2:]
    return _Collected(int(code), int(rewritten))


def _test_tree(root: Path, expected: int) -> None:
    """Make a tree with one test that passes only when expected is 1 (same size and time for every expected)."""
    root.mkdir()
    source = root / "test_mod.py"
    source.write_text(f"nothing = None\n\n\ndef test_value():\n    assert {expected} == 1\n\n\nnames = ('a', 'b')\n")
    os.utime(source, (STAMP, STAMP))


def test_pytest_rewrites_a_file_once_and_never_runs_the_previous_trees_test(tmp_path: Path) -> None:
    """The second run takes the rewritten code from the store, and a tree made again at the same path runs its own test."""
    tree, settings = tmp_path / "tree", _no_write(tmp_path / "store")
    _test_tree(tree, 1)
    assert _collect(tree, **settings) == _Collected(0, 1)
    assert _collect(tree, **settings) == _Collected(0, 0)
    assert _files(tree) == [tree / "test_mod.py"]
    (tree / "test_mod.py").unlink()
    tree.rmdir()
    _test_tree(tree, 2)
    assert _collect(tree, **settings) == _Collected(1, 1)


def test_code_rewritten_under_another_setting_is_not_reused(tmp_path: Path) -> None:
    """The setting enable_assertion_pass_hook changes the rewritten code, so it is part of the key."""
    settings = _no_write(tmp_path / "store")
    _test_tree(tmp_path / "tree", 1)
    assert _collect(tmp_path / "tree", **settings) == _Collected(0, 1)
    assert _collect(tmp_path / "tree", "-o", "enable_assertion_pass_hook=true", **settings) == _Collected(0, 1)


@pytest.mark.parametrize(("settings", "loaded"), [({}, False), ({"DOEFF_HY_TREE_BYTECODE": "off"}, False), ({"PYTHONDONTWRITEBYTECODE": "1"}, True)])
def test_a_process_that_writes_bytecode_does_not_load_the_lookup(settings: dict[str, str], loaded: bool) -> None:
    """The guard loads at the start of every Python of the environment: one that writes bytecode does not load the lookup. (The store module is loaded by the loader hooks in every
    process, with or without the lookup, so it is not looked at here.)"""
    probe = (
        f"import sys; sys.path.insert(0, {str(GUARD_ROOT)!r}); sys.pycache_prefix = '/dev/null'\n"
        "import doeff_hy_bytecode_guard\n"
        "print('doeff_hy_bytecode_guard._python_code' in sys.modules)"
    )
    done = subprocess.run([sys.executable, "-S", "-c", probe], env=settings, capture_output=True, text=True, timeout=60, check=False)
    assert (done.returncode, done.stdout.strip()) == (0, str(loaded)), done.stderr


@pytest.mark.parametrize("name", ["bisect", "random", "tempfile", "hashlib"])
def test_a_standard_module_without_a_pyc_is_imported_as_the_first_lookup(tmp_path: Path, name: str) -> None:
    """Before the fix: writing the entry of bisect loaded tempfile, which loads random, which took a name from the unfinished bisect (ImportError), and making the key of hashlib
    took sha256 from the unfinished hashlib (AttributeError)."""
    _tree(tmp_path / "tree", 1)
    _first_lookup(tmp_path, name, "mod")
    assert _files(tmp_path / "store")


def test_a_lookup_loads_no_other_module_from_a_python_source(tmp_path: Path) -> None:
    """A lookup runs in the middle of an import, so a module it loads could be the one being imported, or need it. Both a miss (compile and add) and a hit."""
    _tree(tmp_path / "tree", 1)
    assert _first_lookup(tmp_path, "mod") == []
    assert len(_files(tmp_path / "store")) == 1
    assert _first_lookup(tmp_path, "mod") == []
