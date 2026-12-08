"""A coverage check restores, from the read summaries the checks before it kept, every function read whose
module files are unchanged, and reads only the others (``_read_summaries``).

The result cache keeps the answer of a whole check; one changed byte in any module the answer depends on
made the next check read every function again (a downstream closure test: 39-53 s against 11-20 s
when its answer was kept). Each read is now kept on its own, named by what finds it again in another process, with
the modules it depends on: a change of one module reads again the reads of that module's functions and
the reads that depend on it, and restores the rest — with the same answer as a check that keeps nothing
(``DOEFF_EFFECT_ANALYZER_RESULT_CACHE=off``).

Failure cases: a summary file that does not read, a directory that cannot be written, a binding with no
name, a kept name that no longer resolves — each reads again only the reads it concerns (never the whole
check) and is counted in the session's tally.
"""

import importlib
import json
import shutil
import sys
from collections import Counter
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path

import pytest
from doeff_effect_analyzer import CheckCoverage, Coverage, FoldCarried, effect_analysis
from doeff_effect_analyzer import _derived_cache as derived_cache
from doeff_effect_analyzer import _program_effects as pe
from doeff_effect_analyzer import _read_summaries as rs

from doeff import run

EFFECTS_PY = """\
from doeff import EffectBase


class Ping(EffectBase):
    pass


class Pong(EffectBase):
    pass


class Far(EffectBase):
    pass


class Tick(EffectBase):
    pass


class Left(EffectBase):
    pass
"""

FAR_PY = """\
from doeff import do

from {pkg}.effects import Far


@do
def far_away():
    yield Far()
"""

LEAF_PY = """\
from doeff import do

from {pkg}.effects import Tick


@do
def leaf():
    yield Tick()
"""

OTHER_PY = """\
from doeff import do

from {pkg}.effects import Left


@do
def other():
    yield Left()
"""

HANDLERS_PY = """\
from doeff import Pass, Transfer

from {pkg}.effects import Ping, Pong
from {pkg}.far import far_away


def two_clauses(effect, k):
    if isinstance(effect, Ping):
        yield far_away()
        return (yield Transfer(k, None))
    if isinstance(effect, Pong):
        return (yield Transfer(k, None))
    yield Pass(effect, k)
"""

RUNNER_PY = """\
from doeff import do

from {pkg}.effects import Pong


@do
def runs(program):
    yield Pong()
    return (yield program)


@do
def picks(table):
    return (yield runs(table["program"]()))


@do
def tagged(name, sizes):
    yield Pong()
    return (name, sizes)


@do
def nest(program):
    yield Pong()
    return (yield nest(runs(program)))
"""

JOBS_PY = """\
from doeff import do
from doeff.program import with_handlers
from doeff_core_effects import Spawn

from {pkg}.effects import Ping
from {pkg}.handlers import two_clauses
from {pkg}.leaf import leaf
from {pkg}.other import other
from {pkg}.runner import nest, picks, runs, tagged
from {pkg}.specs import ALIASES, CLOSING, DATED, MAPPING, POOL, SEALED, SPECS, Frozen, Row, Slotted, Spec



class Box:
    pass


# The list makes the dict unhashable: no value names it, and, an instance's attribute, no module holds it.
BOX = Box()
BOX.table = {"program": other, "unnamed": []}


@do
def body():
    yield Ping()
    yield leaf()


@do
def uses_table():
    yield picks(BOX.table)


@do
def job():
    yield with_handlers([two_clauses], body())
    yield runs(leaf())
    yield Spawn(other())
    yield other()
    yield uses_table()


@do
def constants():
    yield tagged("a name", (1, 2.5))


@do
def records():
    yield tagged(SPECS[1], (SPECS[0], Slotted.name, SEALED[0]))


@do
def looping():
    yield nest(leaf())


@do
def mappings():
    yield tagged(MAPPING, (Frozen({"k": SPECS[0]}), ALIASES, Spec.named, DATED))


@do
def held():
    yield tagged(POOL, (CLOSING, Row.CODEC.decode))
"""

SPECS_PY = """\
import datetime
import enum
from collections.abc import Mapping
from dataclasses import dataclass


class Kind(enum.Enum):
    TEXT = "text"
    LINK = "link"


@dataclass(frozen=True)
class Spec:
    name: str
    size: int

    @classmethod
    def named(cls, name):
        return cls(name, 0)


@dataclass(frozen=True, slots=True)
class Slotted:
    name: str


@dataclass(eq=False)
class Sealed:
    # frozen by hand, as doeff-hy's defrecord writes it at runtime
    name: str
    tags: frozenset

    def __eq__(self, other):
        return type(other) is Sealed and (self.name, self.tags) == (other.name, other.tags)

    def __hash__(self):
        return hash((self.name, self.tags))

    def __setattr__(self, name, value):
        if name in self.__dict__:
            raise AttributeError(name)
        object.__setattr__(self, name, value)


class Frozen(Mapping):
    # a frozen mapping, as doeff-hy's FrozenMap: rebuilt from a dict of its items, hashed by them
    def __init__(self, source):
        self._entries = dict(source)

    def __getitem__(self, key):
        return self._entries[key]

    def __iter__(self):
        return iter(self._entries)

    def __len__(self):
        return len(self._entries)

    def __hash__(self):
        return hash(frozenset(self._entries.items()))


SPECS = (Spec("a", 1), Spec("b", 2))
SEALED = (Sealed("s", frozenset({"x", "y"})),)
MAPPING = {"first": SPECS[0], "second": (1, "two")}
ALIASES = (int | None, list[int])
DATED = (Kind.LINK, datetime.date(2026, 12, 8), datetime.timedelta(seconds=90), datetime.timezone.utc)


class Pool:
    # a resource handler: compared by identity, found again only as the global that holds it
    pass


class Codec:
    # a codec kept on the class it decodes, as doeff-hy's row_codec_of keeps it
    def decode(self, value):
        return value


def closing(tag):
    def close(value):
        return (tag, value)

    return close


@dataclass(frozen=True)
class Row:
    name: str


Row.CODEC = Codec()
POOL = Pool()
CLOSING = closing("done")  # a closure: its qualname has <locals>
"""

FILES = {
    "specs.py": SPECS_PY,
    "effects.py": EFFECTS_PY,
    "far.py": FAR_PY,
    "leaf.py": LEAF_PY,
    "other.py": OTHER_PY,
    "handlers.py": HANDLERS_PY,
    "runner.py": RUNNER_PY,
    "jobs.py": JOBS_PY,
}


@pytest.fixture
def cache_dir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "trees"
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(directory))
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", raising=False)
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_READ_SUMMARIES", raising=False)
    return directory


@pytest.fixture
def pkg(make_package: Callable[[Mapping[str, str]], str]) -> str:
    return make_package(FILES)


class Reads:
    """The functions read in full (``_Reader.read_into`` — not restored) since ``restart``, by
    ``module.qualname`` (the module's last name)."""

    def __init__(self) -> None:
        self._mut_counted: Counter[str] = Counter()

    def restart(self) -> None:
        """Count from now on."""
        self._mut_counted = Counter()

    def read(self, function: Callable[..., object]) -> None:
        """Count one read of ``function``."""
        self._mut_counted = self._mut_counted + Counter(
            [f"{function.__module__.rpartition('.')[2]}.{function.__qualname__}"]
        )

    def __getitem__(self, name: str) -> int:
        return self._mut_counted[name]


@pytest.fixture
def reads(monkeypatch: pytest.MonkeyPatch) -> Iterator[Reads]:
    """The reads in full of the checks the test runs."""
    counted = Reads()
    real = pe._Reader.read_into

    def read_into(self: pe._Reader, function, bound, facts) -> None:  # noqa: ANN001 - the reader's own signature
        counted.read(function)
        real(self, function, bound, facts)

    monkeypatch.setattr(pe._Reader, "read_into", read_into)
    yield counted


def check(pkg: str, *, result_cache: bool = True, target: str = "job") -> Coverage:
    """The coverage check of the package's ``target`` (carried Programs folded in where they run)."""
    jobs = importlib.import_module(f"{pkg}.jobs")
    asked = CheckCoverage(getattr(jobs, target), fold=FoldCarried(declared=True))
    return run(effect_analysis(result_cache=result_cache)(asked))


def unkept(pkg: str, monkeypatch: pytest.MonkeyPatch, *, target: str = "job") -> Coverage:
    """The answer of a check that keeps nothing (``DOEFF_EFFECT_ANALYZER_RESULT_CACHE=off``)."""
    with monkeypatch.context() as off:
        off.setenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", "off")
        return check(pkg, target=target)


def forget_answers(cache_dir: Path) -> None:
    """Drop the whole-check answers, so the next check reads (from the summaries where it can)."""
    shutil.rmtree(cache_dir / "results", ignore_errors=True)


def touch(pkg: str, module: str) -> None:
    """Change one module's file (a comment at its end), as the closure tests' probe does."""
    path = Path(importlib.import_module(f"{pkg}.{module}").__file__)
    path.write_text(path.read_text(encoding="utf-8") + "\n# changed\n", encoding="utf-8")


def tally() -> rs.Tally:
    tallied = rs.last_tally()
    assert tallied is not None
    return tallied


def test_a_changed_module_reads_again_only_the_reads_that_depend_on_it(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = unkept(pkg, monkeypatch)
    reads.restart()
    first = check(pkg)
    assert first == expected
    assert tally().kept > 0
    assert reads["other.other"] >= 1 and reads["leaf.leaf"] >= 1

    touch(pkg, "leaf")
    reads.restart()
    second = check(pkg)

    assert second == expected
    assert tally().restored > 0
    # leaf's own read, and the reads leaf.py is among the dependencies of (the job and what it
    # wrote ``leaf()`` in) are read again; other.py's and far.py's are restored.
    assert reads["leaf.leaf"] >= 1
    assert reads["jobs.job"] == 1
    assert reads["other.other"] == 0
    assert reads["far.far_away"] == 0
    assert tally().changed >= 1


def test_a_restored_check_answers_as_one_that_keeps_nothing_after_each_change(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    check(pkg)
    for module in ("other", "far", "runner", "handlers", "jobs"):
        touch(pkg, module)
        assert check(pkg) == unkept(pkg, monkeypatch), module


def test_a_changed_reader_reads_every_function_again(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    check(pkg)
    forget_answers(cache_dir)
    reads.restart()
    check(pkg)
    assert reads["other.other"] == 0  # restored

    monkeypatch.setattr(derived_cache, "_reader_digest", lambda: "reader=another")
    forget_answers(cache_dir)
    reads.restart()
    check(pkg)
    assert reads["other.other"] >= 1
    assert tally().restored == 0


def test_the_summaries_are_used_only_with_the_result_cache(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    check(pkg)
    forget_answers(cache_dir)
    reads.restart()
    check(pkg, result_cache=False)  # effect_analysis() without the result cache reads everything
    assert reads["other.other"] >= 1
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_READ_SUMMARIES", "off")
    reads.restart()
    check(pkg)
    assert reads["other.other"] >= 1
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", "off")
    reads.restart()
    check(pkg)
    assert reads["other.other"] >= 1


def summary_file(cache_dir: Path, pkg: str, module: str) -> Path:
    [found] = list((cache_dir / "reads").glob(f"*/modules/{pkg}.{module}.pickle"))
    return found


def test_a_summary_file_that_does_not_read_reads_its_module_again_only(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = unkept(pkg, monkeypatch)
    check(pkg)
    summary_file(cache_dir, pkg, "other").write_bytes(b"not a pickle")
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg) == expected
    assert reads["other.other"] >= 1
    assert reads["far.far_away"] == 0 and reads["leaf.leaf"] == 0
    assert tally().corrupt >= 1


def test_a_directory_that_cannot_be_written_keeps_nothing_and_answers_the_same(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = unkept(pkg, monkeypatch)
    cache_dir.mkdir(parents=True, exist_ok=True)
    (cache_dir / "reads").write_text("a file where the directory would be", encoding="utf-8")
    assert check(pkg) == expected
    assert tally().unwritable >= 1
    assert tally().kept == 0


def test_a_binding_without_a_name_reads_again_only_the_reads_it_is_in(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = unkept(pkg, monkeypatch)
    check(pkg)
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg) == expected
    # picks(BOX.table) binds a dict (with a list in it) no name finds: read every time, and uses_table, whose call holds it, too.
    assert reads["runner.picks"] >= 1
    assert reads["jobs.uses_table"] >= 1
    assert reads["jobs.job"] == 0 and reads["leaf.leaf"] == 0
    assert tally().unnamed >= 1


def test_a_kept_name_that_no_longer_resolves_reads_that_read_again(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    check(pkg)
    effects = importlib.import_module(f"{pkg}.effects")
    monkeypatch.delattr(effects, "Left")  # other.py still holds the class it imported
    expected = unkept(pkg, monkeypatch)
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg) == expected
    assert reads["other.other"] >= 1
    assert reads["leaf.leaf"] == 0
    assert tally().unresolvable >= 1


def test_a_restored_program_argument_stops_a_recursion_where_the_real_one_does(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # nest(body) calls nest(runs(body)): the reader binds the Program written there once and stops at
    # the place it was written again (``_recurs``, by place while a store is asked — a pending value
    # names the same places). Its reads reach a read in progress, so none is kept; the check after a
    # change reads no more of them than one that keeps nothing.
    reads.restart()
    expected = unkept(pkg, monkeypatch, target="looping")
    real = reads["runner.nest"]
    check(pkg, target="looping")
    touch(pkg, "jobs")
    reads.restart()

    assert check(pkg, target="looping") == expected
    assert reads["runner.nest"] <= real


def test_a_read_bound_to_constants_is_restored(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # A string, a number, a tuple of them: named by value, so another process finds the read again.
    expected = unkept(pkg, monkeypatch, target="constants")
    check(pkg, target="constants")
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg, target="constants") == expected
    assert reads["runner.tagged"] == 0
    assert tally().unnamed == 0


def test_a_read_bound_to_frozen_records_is_restored(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # A frozen record no name finds (an element of a module's tuple), a tuple of them and a slot:
    # named by their parts, rebuilt equal in another process.
    expected = unkept(pkg, monkeypatch, target="records")
    check(pkg, target="records")
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg, target="records") == expected
    assert reads["runner.tagged"] == 0
    assert tally().unnamed == 0


def test_a_read_bound_to_mappings_aliases_and_methods_is_restored(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # A small dict, a frozen mapping, type aliases, a class's bound method, an enum's member and
    # dates: named by their parts or as attributes,
    # rebuilt equal in another process.
    expected = unkept(pkg, monkeypatch, target="mappings")
    check(pkg, target="mappings")
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg, target="mappings") == expected
    assert reads["runner.tagged"] == 0
    assert tally().unnamed == 0


def test_a_read_bound_to_values_a_module_holds_is_restored(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # A resource handler, a closure and a codec's bound method have no name of their own: each is
    # named by the module's global or the class attribute that holds it, and found there again.
    expected = unkept(pkg, monkeypatch, target="held")
    check(pkg, target="held")
    forget_answers(cache_dir)
    reads.restart()

    assert check(pkg, target="held") == expected
    assert reads["runner.tagged"] == 0
    assert tally().unnamed == 0


class CountedHeld(rs._Held):
    """A ``_Held`` as a new process has it, counting how often it looks in every module and how
    often it indexes one module."""

    def __init__(self) -> None:
        super().__init__()
        self._mut_refreshed = 0
        self._mut_indexed = 0

    def _search(self, obj: object) -> rs._ByName | None:
        self._mut_refreshed += 1
        return super()._search(obj)

    def _index(self, module_name: str, module: object) -> None:
        self._mut_indexed += 1
        super()._index(module_name, module)


def test_the_values_a_module_holds_are_found_by_the_names_kept_without_indexing_every_module(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The names ``_HELD`` gave are kept beside the summaries: another process seeds them and finds
    # the held values without reading every loaded module.
    expected = unkept(pkg, monkeypatch, target="held")
    check(pkg, target="held")
    assert list((cache_dir / "reads").glob("*/held.pickle"))
    forget_answers(cache_dir)
    held = CountedHeld()
    monkeypatch.setattr(rs, "_HELD", held)
    reads.restart()

    assert check(pkg, target="held") == expected
    assert reads["runner.tagged"] == 0
    assert held._mut_refreshed == 0
    assert tally().unnamed == 0


def test_a_file_of_kept_names_that_does_not_read_finds_the_values_by_indexing(
    cache_dir: Path, pkg: str, reads: Reads, monkeypatch: pytest.MonkeyPatch
) -> None:
    expected = unkept(pkg, monkeypatch, target="held")
    check(pkg, target="held")
    [kept] = list((cache_dir / "reads").glob("*/held.pickle"))
    kept.write_bytes(b"not a pickle")
    forget_answers(cache_dir)
    held = CountedHeld()
    monkeypatch.setattr(rs, "_HELD", held)
    reads.restart()

    assert check(pkg, target="held") == expected
    assert reads["runner.tagged"] == 0
    assert held._mut_indexed + held._mut_refreshed >= 1
    assert tally().held_corrupt == 1


def test_a_value_no_module_holds_is_looked_for_again_only_after_an_import(pkg: str) -> None:
    # Looking in every module for a value no module holds is done once until a module is imported.
    importlib.import_module(f"{pkg}.specs")
    held = CountedHeld()
    nowhere = object()

    assert held.name_of(nowhere) is None
    assert held.name_of(nowhere) is None
    assert held._mut_refreshed == 1


def test_a_kept_name_whose_module_is_imported_after_the_seed_is_found_without_indexing_every_module(
    pkg: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    # A kept name of a module not imported yet when the store is opened is tried again once the
    # module is imported, not dropped (dropping it made the miss index every loaded module).
    specs = importlib.import_module(f"{pkg}.specs")
    name = rs._ByName(f"{pkg}.specs", "MAPPING")
    held = CountedHeld()
    with monkeypatch.context() as unloaded:
        unloaded.delitem(sys.modules, f"{pkg}.specs")
        held.seed([name])
    assert held._mut_indexed == 0

    assert held.name_of(specs.MAPPING) == name
    assert held._mut_refreshed == 0
    assert held._mut_indexed == 0


def test_a_class_is_looked_for_first_in_the_module_that_defined_it(pkg: str) -> None:
    # A class (or function) no kept name finds is looked for in its own module before every loaded module.
    specs = importlib.import_module(f"{pkg}.specs")
    held = CountedHeld()

    assert held.name_of(specs.Spec) == rs._ByName(f"{pkg}.specs", "Spec")
    assert held._mut_refreshed == 0
    assert held._mut_indexed == 1


def test_a_value_named_by_its_parts_has_the_identity_it_had(pkg: str) -> None:
    # What another process finds for a portable name is equal, as the reader names it, to the value
    # this process named (a read restored under that name is the read of the value).
    specs = importlib.import_module(f"{pkg}.specs")
    effects = importlib.import_module(f"{pkg}.effects")
    values = (
        specs.MAPPING,
        specs.Frozen({"k": specs.SPECS[0]}),
        *specs.ALIASES,
        specs.Spec.named,
        *specs.DATED,
        pe.ReceivedEffect(effects.Ping),
        specs.POOL,
        specs.CLOSING,
        specs.Row.CODEC.decode,
    )
    for value in values:
        assert rs._identity_here(rs._portable(value)) == pe._identity(value), value


def test_each_read_read_again_after_a_change_is_reported_with_whether_it_depends_on_it(
    cache_dir: Path, pkg: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The report lists each read read in full, why, and whether the changed module is among the
    # modules it depends on: every read read again because it was changed or not kept depends on it.
    report = tmp_path / "report.jsonl"
    check(pkg)
    touch(pkg, "leaf")
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_READ_SUMMARY_REPORT", str(report))
    check(pkg)

    [line] = report.read_text(encoding="utf-8").splitlines()
    again = json.loads(line)["again"]
    assert any(why.startswith("changed:") for _, why, _ in again)
    assert all(touches for _, why, touches in again if why.startswith(("changed:", "absent"))), again
