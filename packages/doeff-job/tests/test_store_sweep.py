"""The sweep choice of the bytecode store as Python calls it: entries are read by attribute, as StatTree answers them."""

from types import SimpleNamespace

import pytest
from doeff_core_effects import EntryStat, PathKind
from doeff_job import store_shards_due, store_sweep_choice, store_sweep_sums

NOW_MS = 1_800_000_000_000


def _entry(name: str, size: int, idle_seconds: float, kind: PathKind = PathKind.FILE) -> EntryStat:
    return EntryStat(name=name, kind=kind, size=size, modified=NOW_MS / 1000 - idle_seconds)


def test_a_shard_is_chosen_from_the_attributes_of_the_entries() -> None:
    entries = (_entry("k", 0, 900, PathKind.DIRECTORY), _entry("k/gone", 3, 900), _entry("old", 10, 60), _entry("new", 10, 1))
    sweep = store_sweep_choice(entries, 10, NOW_MS, 600, 30)
    assert (sweep.unused, sweep.trimmed) == (["k"], ["old"])
    stats = sweep.stats
    assert (stats.entries, stats.walked, stats.before, stats.after, stats.short) == (4, 23, 20, 10, False)
    assert store_sweep_sums([sweep, sweep]) == {
        "read_shards": 2, "entries": 8, "walked_bytes": 46, "before_bytes": 40, "after_bytes": 20, "unused": 2, "trimmed": 2, "short_shards": 0,
    }


def test_a_round_goes_on_after_the_last_shard() -> None:
    names = tuple(f"{n:02x}" for n in range(256))
    assert store_shards_due(names, ("fd", 0), NOW_MS) == ["fe", "ff", "00", "01", "02", "03", "04", "05"]
    assert store_shards_due(names, ("fd", NOW_MS - 1000), NOW_MS) == []


def test_every_path_kind_is_known_and_another_name_is_refused() -> None:
    entries = [_entry(kind.name, 1, 900, kind) for kind in PathKind]
    assert store_sweep_choice(entries, None, NOW_MS, 600, 30).unused == ["DIRECTORY", "FILE"]
    renamed = SimpleNamespace(name="k", kind=SimpleNamespace(name="FOLDER"), size=1, modified=0.0)
    with pytest.raises(TypeError, match=r"Entry\.kind") as refused:
        store_sweep_choice([renamed], None, NOW_MS, 600, 30)
    assert str(refused.value.__cause__) == "unknown PathKind: FOLDER"
