"""Test that the trees expanded by import compilation remain under the bytecode store (code_store -- environment variable DOEFF_HY_CODE_STORE).

Real case (2026-10-19, daily run): trees were placed only by the compile of a process whose DOEFF_EFFECT_ANALYZER_CACHE pointed at a dir. The bytecode store is shared by all jobs on a worker
through DOEFF_HY_CODE_STORE, but the analyzer-store variable is not in the allow list the worker passes to a job's children. When the verification job in the merge queue compiled the changed modules
first, the bytecode store was warm and no tree was left, so the daily run hit bytecode without compiling, and the closing check's
analyzer re-expanded the same source (the sum of the daily run's two closing checks was 557.5 seconds; the reproduction with split stores was 151.9 seconds).

The tree store is one place inside the bytecode store -- the process that places trees and the analyzer that pulls them look only at the same explicitly named store. They do not write to the unnamed default dir
(the user's cache) (tree writes are not added to an ordinary import compile). Trees are several times larger than bytecode, so they are stored compressed, and the number of entries per key
is capped (entries unused for 7 days are removed by the worker's cleanup -- each hit on a pull sets the time to now).
"""

from __future__ import annotations

import ast
import os
import pickle
import sys
import time
from dataclasses import dataclass
from pathlib import Path

import pytest
from doeff_hy_bytecode_guard import _code_store as code_store
from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees
from doeff_hy_bytecode_guard import _loader_hooks as hooks
from doeff_hy_bytecode_guard._records import MacroRecord

SOURCE = "(setv answer 42)\n"
TREE = ast.parse("answer = 42\n")


def record(label: str = "") -> MacroRecord:
    """Stand-in for the record of macros the expansion used (no macros -- a different ``label`` gives a different record fingerprint = a writer with a different macro environment)."""
    return MacroRecord(hy_version=f"probe{label}", macros=(), absent=(), providers=(), values=(), files=())


@pytest.fixture(autouse=True)
def records_are_current(monkeypatch: pytest.MonkeyPatch) -> None:
    """The check reads the macro files of the current environment, so here every record is treated as "matches the current environment" (the case where it does not match is tested separately)."""
    monkeypatch.setattr(expansion_trees, "record_is_current_here", lambda _macros: True)


@pytest.fixture
def store(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A named bytecode store (no analyzer-store variable -- the shape of the verification job)."""
    directory = tmp_path / "code-store"
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(directory))
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_CACHE", raising=False)
    return directory


def trees_under(root: Path) -> list[Path]:
    """The tree entries under root."""
    return sorted(root.rglob(f"*{code_store.TREE_SUFFIX}"))


def test_a_tree_is_left_in_the_named_code_store_and_read_from_there(store: Path) -> None:
    """A tree placed by a process without the analyzer-store variable can be pulled by a process naming the same store."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    assert len(trees_under(store)) == 1
    found = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert found is not None
    assert ast.dump(found.tree) == ast.dump(TREE)
    assert found.macros == record()


@pytest.mark.parametrize("name", ["module", "source"])
def test_another_module_or_source_does_not_find_the_tree(store: Path, name: str) -> None:
    """The key is the module name plus the source content -- a difference in either means no hit."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    other = ("pkg.n", SOURCE) if name == "module" else ("pkg.m", SOURCE + ";; changed\n")
    assert expansion_trees.read_import_tree(*other) is None


@pytest.mark.parametrize("setting", [None, "", "off"])
def test_a_store_that_is_not_named_gets_no_tree(
    setting: str | None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nothing is placed in or pulled from an unnamed (unset, empty, off) store -- nothing is written to the default dir (the user's cache) either."""
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_CACHE", raising=False)
    if setting is None:
        monkeypatch.delenv("DOEFF_HY_CODE_STORE", raising=False)
    else:
        monkeypatch.setenv("DOEFF_HY_CODE_STORE", setting)
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    assert trees_under(tmp_path) == []
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None


def test_the_analyzers_variable_does_not_name_a_place_for_trees(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """There is one tree store (inside the bytecode store) -- the analyzer-store variable alone does not place anything (no second source of definition is created)."""
    monkeypatch.delenv("DOEFF_HY_CODE_STORE", raising=False)
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(tmp_path / "analyzer"))
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    assert trees_under(tmp_path) == []


def test_a_tree_that_is_not_a_module_is_not_kept(store: Path) -> None:
    """Expansion trees that are not modules (such as the type-check expansion's code) are not placed."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), object())
    assert trees_under(store) == []


def test_a_tree_is_kept_compressed(store: Path) -> None:
    """Trees are several times larger than bytecode, so they are stored compressed -- the placed entry is smaller than the tree pickled as-is."""
    big = ast.parse("".join(f"value_{index} = [{index}, 'text_{index}', ({index}, {index + 1})]\n" for index in range(2000)))
    expansion_trees.add_import_tree("pkg.big", SOURCE, record(), big)
    [entry] = trees_under(store)
    assert entry.stat().st_size * 3 < len(pickle.dumps(big, protocol=pickle.HIGHEST_PROTOCOL))
    found = expansion_trees.read_import_tree("pkg.big", SOURCE)
    assert found is not None
    assert ast.dump(found.tree) == ast.dump(big)


def test_a_tree_of_other_macros_is_not_read(store: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Only entries whose macros that the expansion relied on are the current environment's are pulled -- trees from old macros are not used."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    monkeypatch.setattr(expansion_trees, "record_is_current_here", lambda _macros: False)
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None


def test_the_entry_of_the_current_macros_is_the_one_read(store: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """Even when trees from two writers with different macro environments sit side by side, the one matching the current environment is pulled."""
    old, new = ast.parse("answer = 1\n"), ast.parse("answer = 2\n")
    expansion_trees.add_import_tree("pkg.m", SOURCE, record("-old"), old)
    expansion_trees.add_import_tree("pkg.m", SOURCE, record("-new"), new)
    monkeypatch.setattr(expansion_trees, "record_is_current_here", lambda macros: macros.hy_version == "probe-new")
    found = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert found is not None
    assert ast.dump(found.tree) == ast.dump(new)


def test_a_damaged_entry_is_skipped(store: Path) -> None:
    """A corrupted entry is not used, and the reading side does not crash (the analyzer expands by itself)."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    entry.write_bytes(entry.read_bytes()[:-5])
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None
    entry.write_bytes(b"not a pickle")
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None


def test_reading_a_tree_marks_it_used(store: Path) -> None:
    """Each hit on a pull sets the entry's time to now -- the worker's cleanup (removing entries unused for 7 days) does not remove trees in use."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    week_ago = time.time() - 6 * 24 * 3600
    os.utime(entry, (week_ago, week_ago))
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is not None
    assert time.time() - entry.stat().st_mtime < 60


def test_reading_a_tree_used_within_the_grain_keeps_its_time(store: Path) -> None:
    """A hit on a tree used within code_store.TOUCH_AFTER_SECONDS does not write its time again (the mark is for the 7-day cleanup — a day does not move it)."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    minute_ago = time.time() - 60
    os.utime(entry, (minute_ago, minute_ago))
    before = entry.stat().st_mtime_ns
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is not None
    assert entry.stat().st_mtime_ns == before


def test_a_key_keeps_at_most_the_limit_of_environments_and_the_used_ones_stay(store: Path) -> None:
    """Tree entries per key are capped -- for environments beyond the cap, entries that were only added and never used are removed first (entries of environments that keep being used are not pushed out)."""
    limit = code_store.TREE_ENTRIES_PER_KEY
    for index in range(limit):
        expansion_trees.add_import_tree("pkg.m", SOURCE, record(f"-{index}"), TREE)
    entries = trees_under(store)
    assert len(entries) == limit
    used = entries[0]
    day_ago = time.time() - 3600
    for entry in entries:
        os.utime(entry, (day_ago, day_ago))
    os.utime(used, None)  # entry of an environment that keeps being used
    for index in range(limit, limit + 3):
        expansion_trees.add_import_tree("pkg.m", SOURCE, record(f"-{index}"), TREE)
    after = trees_under(store)
    assert len(after) == limit
    assert used in after


# --------------------------------------------------------------------------- the trees lie in the directory of the code of the same source


def code_directory(store: Path, module_name: str, source: str) -> Path:
    """The directory of the code key of this source, as the import keys its code."""
    return Path(code_store.entry_path(str(store), hooks.hy_store_key(module_name, source.encode("utf-8")), ""))


def test_a_tree_lies_in_the_directory_of_the_code_of_the_same_source(store: Path) -> None:
    """What keeps a source's code (the copy saved for borrowed machines, the sweep) reads its directory, so the tree lies there
    — named by the record fingerprint and the format mark — and the code of the directory is listed as before, without the tree."""
    import marshal

    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    directory = code_directory(store, "pkg.m", SOURCE)
    assert entry.parent == directory
    assert entry.name == f"{hooks.record_fingerprint(record())}{expansion_trees._format_mark()}{code_store.TREE_SUFFIX}"
    key = hooks.hy_store_key("pkg.m", SOURCE.encode("utf-8"))
    code = compile("answer = 42\n", "m.hy", "exec")
    assert code_store.add_code(str(store), key, code, marshal.dumps(code)) is None
    [code_entry] = code_store.code_entries(str(store), key)
    assert Path(code_entry).parent == directory
    assert code_store.code_key("/any/where/m.hy", SOURCE.encode("utf-8"), "pkg.m", hooks._hy_version(), sys.implementation.cache_tag or "", sys.flags.optimize) == key


def test_a_tree_of_another_format_is_neither_listed_nor_counted(store: Path) -> None:
    """An entry of another tree tag or record shape (another format mark) in the same directory is not read, and does not take a place of the cap."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    other = entry.with_name(f"{hooks.record_fingerprint(record())}.000000000000{code_store.TREE_SUFFIX}")
    other.write_bytes(entry.read_bytes())
    entry.unlink()
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None
    for index in range(code_store.TREE_ENTRIES_PER_KEY + 1):
        expansion_trees.add_import_tree("pkg.m", SOURCE, record(f"-{index}"), TREE)
    assert other.exists()
    assert len(trees_under(store)) == code_store.TREE_ENTRIES_PER_KEY + 1


def test_a_tree_of_tag_2_is_not_read(store: Path) -> None:
    """The trees of the previous place (a key directory of their own) are not read — the analyzer has the import side write them again."""
    import zlib

    import hy

    old_key = code_store.content_key(
        ("doeff-hy/import-trees/2", sys.version, hy.__version__, expansion_trees.RECORD_TAG, "pkg.m"), SOURCE.encode("utf-8")
    )
    data = pickle.dumps(record(), protocol=pickle.HIGHEST_PROTOCOL) + zlib.compress(pickle.dumps(TREE))
    path = Path(code_store.entry_path(str(store), old_key, "")) / f"{hooks.record_fingerprint(record())}{code_store.TREE_SUFFIX}"
    path.parent.mkdir(parents=True)
    path.write_bytes(data)
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None


def test_a_patch_version_keeps_the_directory_and_the_cache_tag_does_not(monkeypatch: pytest.MonkeyPatch) -> None:
    """The place carries Python's cache tag (implementation and major.minor), not ``sys.version``: a patch update reads the same trees."""
    before = expansion_trees._key("pkg.m", SOURCE)
    monkeypatch.setattr(sys, "version", sys.version.replace(".", "-", 2) + " (another patch)")
    assert expansion_trees._key("pkg.m", SOURCE) == before
    monkeypatch.setattr(sys.implementation, "cache_tag", "cpython-399")
    assert expansion_trees._key("pkg.m", SOURCE) != before


def test_a_damaged_entry_is_named_and_removed(store: Path, capsys: pytest.CaptureFixture[str]) -> None:
    """A broken tree is not skipped silently: one line names it and it is removed (the import side writes it again)."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = trees_under(store)
    entry.write_bytes(entry.read_bytes()[:-5])
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None
    assert not entry.exists()
    err = capsys.readouterr().err
    assert "broken" in err
    assert str(entry) in err


# --------------------------------------------------------------------------- the import side writes a missing tree when asked


MACROS = "(defmacro twice [x] `(+ ~x ~x))\n"
USES = """(require {package}.macros [twice])
(eval-when-compile (import {package}.counter) (setv {package}.counter.compiles (+ {package}.counter.compiles 1)))
(defn answer [] (twice 21))
"""


@pytest.fixture
def real_records(monkeypatch: pytest.MonkeyPatch) -> None:
    """These tests compile real modules: their records are checked as outside the tests."""
    monkeypatch.setattr(expansion_trees, "record_is_current_here", hooks.record_is_current_here)


@dataclass(frozen=True)
class _LoadedPackage:
    name: str
    path: Path


def loaded_package(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> _LoadedPackage:
    """A package whose ``m`` requires a macro and counts its compiles, imported with no store named (so it left no tree); returns its name and ``m``'s file."""
    import importlib
    import uuid

    package = f"trees_{uuid.uuid4().hex[:8]}"
    directory = tmp_path / package
    directory.mkdir()
    (directory / "__init__.py").write_text("", encoding="utf-8")
    (directory / "counter.py").write_text("compiles = 0\n", encoding="utf-8")
    (directory / "macros.hy").write_text(MACROS, encoding="utf-8")
    (directory / "m.hy").write_text(USES.format(package=package), encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    importlib.invalidate_caches()
    importlib.import_module(f"{package}.m")
    for name in list(sys.modules):
        if name == package or name.startswith(f"{package}."):
            monkeypatch.setitem(sys.modules, name, sys.modules[name])  # removed again at the end of the test
    return _LoadedPackage(name=package, path=directory / "m.hy")


def test_a_missing_tree_is_written_by_the_import_compile_and_the_loaded_module_is_left_alone(
    real_records: None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The import compiled with no store named, so no tree; asked for it, the import side compiles the source as an import does and writes the tree into the
    code's directory — in a scratch module that is not placed in ``sys.modules``, so the loaded module's macro table and functions are as they were, and the
    name still names the loaded module while it compiles."""
    loaded_pkg = loaded_package(tmp_path, monkeypatch)
    package, path = loaded_pkg.name, loaded_pkg.path
    loaded = sys.modules[f"{package}.m"]
    table = dict(vars(loaded)["_hy_macros"])
    table_object = vars(loaded)["_hy_macros"]
    function = loaded.answer
    counter = sys.modules[f"{package}.counter"]
    compiles = counter.compiles
    store = tmp_path / "code-store"
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(store))
    source = path.read_text(encoding="utf-8")
    assert expansion_trees.read_import_tree(f"{package}.m", source) is None
    written = expansion_trees.import_tree_by_compiling(f"{package}.m", str(path), source)
    assert isinstance(written, expansion_trees.ImportTree)
    assert [entry.parent for entry in trees_under(store)] == [code_directory(store, f"{package}.m", source)]
    assert expansion_trees.read_import_tree(f"{package}.m", source) is not None
    assert vars(loaded)["_hy_macros"] is table_object
    assert vars(loaded)["_hy_macros"] == table
    assert loaded.answer is function
    assert loaded.answer() == 42
    assert sys.modules[f"{package}.m"] is loaded
    assert counter.compiles == compiles + 1  # the compile-time code ran once, in the scratch module (its effect on another module is the import's too)
    assert "twice" in {macro.name for macro in written.macros.macros}


def test_asking_with_no_store_named_writes_nothing(real_records: None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """With no store named nothing is compiled or written (not the default cache either) — the reason comes back."""
    loaded_pkg = loaded_package(tmp_path, monkeypatch)
    package, path = loaded_pkg.name, loaded_pkg.path
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "xdg"))
    for setting in (None, "", "off"):
        if setting is None:
            monkeypatch.delenv("DOEFF_HY_CODE_STORE", raising=False)
        else:
            monkeypatch.setenv("DOEFF_HY_CODE_STORE", setting)
        reason = expansion_trees.import_tree_by_compiling(f"{package}.m", str(path), path.read_text(encoding="utf-8"))
        assert isinstance(reason, str)
        assert "no bytecode store is named" in reason
    assert trees_under(tmp_path) == []


def test_a_compile_that_fails_or_a_store_that_cannot_be_written_gives_the_reason(
    real_records: None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The ways the import side cannot leave a tree come back as reasons, not as a silent None."""
    loaded_pkg = loaded_package(tmp_path, monkeypatch)
    package, path = loaded_pkg.name, loaded_pkg.path
    blocked = tmp_path / "a-file"
    blocked.write_text("", encoding="utf-8")
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(blocked))  # a file: no directory can be made in it
    reason = expansion_trees.import_tree_by_compiling(f"{package}.m", str(path), path.read_text(encoding="utf-8"))
    assert isinstance(reason, str)
    assert "left no readable tree" in reason
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(tmp_path / "code-store"))
    reason = expansion_trees.import_tree_by_compiling(f"{package}.m", str(path), "(defn broken [")
    assert isinstance(reason, str)
    assert "the import compile failed" in reason


def test_a_module_first_imported_while_the_tree_is_written_binds_the_loaded_module(
    real_records: None, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A macro module the compile requires for the first time runs while the tree is written; when it imports the module being compiled, it gets the loaded
    module — the scratch the expansion runs in is not placed in ``sys.modules`` (placing one there let such an import bind an empty module, and the analysis
    read the wrong values)."""
    import importlib
    import uuid

    package = f"trees_{uuid.uuid4().hex[:8]}"
    directory = tmp_path / package
    directory.mkdir()
    (directory / "__init__.py").write_text("", encoding="utf-8")
    (directory / "macros.hy").write_text(f'(import sys)\n(setv target (get sys.modules "{package}.m"))\n{MACROS}', encoding="utf-8")
    (directory / "m.hy").write_text(f"(require {package}.macros [twice])\n(defn answer [] (twice 21))\n", encoding="utf-8")
    monkeypatch.syspath_prepend(str(tmp_path))
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    importlib.invalidate_caches()
    loaded = importlib.import_module(f"{package}.m")
    for name in list(sys.modules):
        if name == package or name.startswith(f"{package}."):
            monkeypatch.setitem(sys.modules, name, sys.modules[name])
    monkeypatch.delitem(sys.modules, f"{package}.macros")  # the compile imports it again, for the first time in this process's eyes
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(tmp_path / "code-store"))
    path = directory / "m.hy"
    written = expansion_trees.import_tree_by_compiling(f"{package}.m", str(path), path.read_text(encoding="utf-8"))
    assert isinstance(written, expansion_trees.ImportTree)
    assert sys.modules[f"{package}.macros"].target is loaded
    assert sys.modules[f"{package}.m"] is loaded
