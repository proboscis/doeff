"""The import side stores a tree one top-level definition at a time, so a reader decodes only the definitions it follows (tree tag 4).

Real case (2026-12, the patrol closure test with an empty analyzer cache): reading the import trees was the largest part of the cold run — 591 modules,
about 4 million syntax nodes unpickled whole, 9.2 to 16.2 s — while about a quarter of those nodes lie in definitions the analysis never follows. An entry
now holds the macro record, a table of where each part lies (``TreeTable``) and the parts, each compressed on its own: the prelude (the statements that are
not a definition by themselves) and each def or class statement. The cut is ``_definition_split``'s — the analyzer numbers its chunks by the same one.
"""

from __future__ import annotations

import ast
import pickle
import zlib
from pathlib import Path

import pytest
from doeff_hy_bytecode_guard import _code_store as code_store
from doeff_hy_bytecode_guard import _definition_split as split
from doeff_hy_bytecode_guard import _expansion_trees as expansion_trees
from doeff_hy_bytecode_guard import _loader_hooks as hooks
from doeff_hy_bytecode_guard._records import MacroRecord

SOURCE = "(setv probe 1)\n"

TREE = ast.parse(
    """
import os
LIMIT = 3


def first(x):
    def inner(y):
        return y
    return inner(x)


handler = make(lambda effect, k: effect)


class Second:
    def method(self):
        return LIMIT


if os.name:
    def conditional():
        return 1


async def third():
    return [first(n) for n in range(LIMIT)]
"""
)


def record() -> MacroRecord:
    return MacroRecord(hy_version="probe", macros=(), absent=(), providers=(), values=(), files=())


@pytest.fixture(autouse=True)
def store(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "code-store"
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", str(directory))
    monkeypatch.setattr(expansion_trees, "record_is_current_here", lambda _macros: True)
    return directory


def decodes_since(before: dict[tuple[str, int | str], int]) -> dict[tuple[str, int | str], int]:
    """The parts decoded since ``before`` (a copy of ``read_statistics().decoded``), with how often each was."""
    now = expansion_trees.read_statistics().decoded
    return {part: count - before.get(part, 0) for part, count in now.items() if count != before.get(part, 0)}


def test_the_cut_is_the_roots_in_the_order_a_walk_meets_them() -> None:
    """A def or class statement is a root; a lambda or def inside another statement is a root found inside it; a nested def is not one."""
    roots = list(split.top_level_definitions(TREE.body))
    assert [split.definition_name(root) for root in roots] == ["first", "<lambda>", "Second", "conditional", "third"]
    assert split.HeldDefinitions(TREE).names == ("first", "<lambda>", "Second", "conditional", "third")


def test_an_entry_holds_a_table_and_a_part_per_definition_statement(store: Path) -> None:
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = sorted(store.rglob(f"*{code_store.TREE_SUFFIX}"))
    with entry.open("rb") as handle:
        assert isinstance(pickle.load(handle), MacroRecord)
        table = pickle.load(handle)
        data = handle.read()
    assert isinstance(table, expansion_trees.TreeTable)
    assert table.names == ("first", "<lambda>", "Second", "conditional", "third")
    # first, Second and third are statements of their own; the lambda and the def under ``if`` are found in the prelude
    assert table.roots == (0, -1, 1, -2, 2)
    assert len(table.fragments) == 3
    assert len(data) == table.size()
    start, length, nodes = table.fragments[1]
    second = pickle.loads(zlib.decompress(data[start : start + length]))
    assert isinstance(second, ast.ClassDef) and second.name == "Second"
    assert nodes == sum(1 for _ in ast.walk(second))
    assert table.nodes() == sum(1 for _ in ast.walk(TREE)) - 1


def test_a_reader_decodes_only_the_definitions_it_asks_for_each_once(store: Path) -> None:
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    before = dict(expansion_trees.read_statistics().decoded)
    found = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert found is not None
    assert decodes_since(before) == {}, "reading an entry decodes its record and its table, no part"
    definitions = found.definitions
    third = definitions.root(4)
    assert isinstance(third, ast.AsyncFunctionDef) and third.name == "third"
    assert definitions.root(4) is third
    [(entry, part)] = decodes_since(before)
    assert part == 2
    lambda_root = definitions.root(1)
    conditional = definitions.root(3)
    assert isinstance(lambda_root, ast.Lambda) and isinstance(conditional, ast.FunctionDef)
    assert sorted(map(str, (part for _, part in decodes_since(before)))) == ["2", "prelude"]
    whole = found.tree
    assert ast.dump(whole) == ast.dump(TREE)
    assert whole.body[-1] is third, "the whole tree is put together from the parts already decoded"
    assert any(node is lambda_root for node in ast.walk(whole))
    assert set(decodes_since(before).values()) == {1}, "no part is decoded twice"
    assert {part for _, part in decodes_since(before)} == {"prelude", 0, 1, 2}


def test_an_entry_cut_short_is_named_and_removed(store: Path, capsys: pytest.CaptureFixture[str]) -> None:
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = sorted(store.rglob(f"*{code_store.TREE_SUFFIX}"))
    entry.write_bytes(entry.read_bytes()[:-3])
    assert expansion_trees.read_import_tree("pkg.m", SOURCE) is None
    assert not entry.exists()
    assert str(entry) in capsys.readouterr().err


def test_a_part_that_cannot_be_decoded_is_named_removed_and_raised(store: Path, capsys: pytest.CaptureFixture[str]) -> None:
    """A part is decoded after the entry was read: one that cannot be is not skipped silently — the entry is named and removed (the import side writes
    it again when the analyzer asks), and the reader is told (``BrokenTreeError``) rather than handed a wrong tree."""
    expansion_trees.add_import_tree("pkg.m", SOURCE, record(), TREE)
    [entry] = sorted(store.rglob(f"*{code_store.TREE_SUFFIX}"))
    with entry.open("rb") as handle:
        pickle.load(handle)
        table = pickle.load(handle)
        head = handle.tell()
    raw = bytearray(entry.read_bytes())
    start, length, _ = table.fragments[0]
    raw[head + start + length // 2] ^= 0xFF
    entry.write_bytes(bytes(raw))
    found = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert found is not None
    assert isinstance(found.definitions.root(2), ast.ClassDef), "the other parts decode"
    with pytest.raises(expansion_trees.BrokenTreeError):
        found.definitions.root(0)
    assert not entry.exists()
    err = capsys.readouterr().err
    assert "broken" in err and str(entry) in err


def previous_format_entry(store: Path, tree: ast.Module) -> Path:
    """An entry of tree tag 3 — the whole tree in one compressed pickle after the record — where an older import side wrote it."""
    key = hooks.hy_store_key("pkg.m", SOURCE.encode("utf-8"))
    path = Path(code_store.entry_path(str(store), key, "")) / (
        f"{hooks.record_fingerprint(record())}{expansion_trees._previous_format_mark()}{code_store.TREE_SUFFIX}"
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(pickle.dumps(record(), protocol=pickle.HIGHEST_PROTOCOL) + zlib.compress(pickle.dumps(tree)))
    return path


def test_an_entry_of_the_previous_format_alone_is_read_whole_named_and_written_again(
    store: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    """The change of format does not leave every machine compiling its modules again (about 660 CPU seconds a machine): while only a tree of tag 3 is
    there, it is read whole as before — not silently: one line names the module and why — and written again in this format, so the next reader decodes
    only what it follows. The tag-3 entry is left for a process of the older format."""
    previous = previous_format_entry(store, TREE)
    reads = expansion_trees.read_statistics()
    whole_before = reads.read_whole
    found = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert found is not None and ast.dump(found.tree) == ast.dump(TREE)
    assert reads.read_whole == whole_before + 1
    err = capsys.readouterr().err
    assert "pkg.m" in err and "previous format" in err and str(previous) in err
    assert previous.exists()
    current = sorted(path for path in store.rglob(f"*{expansion_trees._format_mark()}{code_store.TREE_SUFFIX}"))
    assert len(current) == 1
    before = dict(reads.decoded)
    again = expansion_trees.read_import_tree("pkg.m", SOURCE)
    assert again is not None and isinstance(again.definitions, expansion_trees.StoredDefinitions)
    assert reads.read_whole == whole_before + 1
    assert capsys.readouterr().err == ""
    assert isinstance(again.definitions.root(0), ast.FunctionDef)
    assert [part for _, part in decodes_since(before)] == [0]


def test_the_format_mark_moved_with_the_tag() -> None:
    assert expansion_trees.TREE_TAG == "doeff-hy/import-trees/4"
    assert expansion_trees._format_mark() != expansion_trees._previous_format_mark()
