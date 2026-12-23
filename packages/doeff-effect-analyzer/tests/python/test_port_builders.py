"""The fields of a port record, read from the one builder a pyproject.toml declares for its type.

A composition root builds a record of ports (``Ports(turn_desk=partial(turn_desk, sink), …)``) and a
core function calls a field of it (``ports.turn_desk()`` / ``desk.hand(event)``).  The core function
holds the record as a parameter typed ``Ports`` or as a value it asked for (``Ask``) or got from an
impure call, so the reader cannot see which function the field holds: before, every such call was a
place it could not follow (``yielded a call whose target is not a module-level name``).

A repo declares, in its pyproject.toml, which function builds each record type in production::

    [tool.doeff-effect-analyzer.port-builders]
    "pkg.records:Desk" = "pkg.entry:turn_desk"

and the reader reads the field's value in the one construction of the record in that builder: a
``partial(g, a…)`` is a call of ``g`` (the builder's arguments that it can read are bound; the
others stay unknown), a function name is a call of it, and ``y.g`` of a builder's local ``y`` of a
declared record type is the field ``g`` of that type's builder.  Anything else stays unresolved —
never read as closed.  The table is an argument of the analysis (``port_builders``); left out, it is
the table of the nearest pyproject.toml above the target's module that has one.  The table and the
builder's file are in the key of both caches (the result cache and the read summaries).
"""

import importlib
import shutil
import sys
import textwrap
import uuid
from collections import Counter
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path

import pytest
from doeff_effect_analyzer import (
    AnalyzeProgram,
    CheckCoverage,
    Coverage,
    FoldCarried,
    effect_analysis,
)
from doeff_effect_analyzer import _program_effects as pe
from doeff_effect_analyzer import _read_summaries as rs
from doeff_effect_analyzer._handler_effects import check_coverage
from doeff_effect_analyzer._program_effects import analyze_program

from doeff import run

EFFECTS_PY = """\
from doeff import EffectBase


class Handed(EffectBase):
    pass


class AltHanded(EffectBase):
    pass


class Ran(EffectBase):
    pass


class Guarded(EffectBase):
    pass


class Queued(EffectBase):
    pass


class Knock(EffectBase):
    pass
"""

# The record types (the core's): no builder is named here.
RECORDS_PY = """\
from collections.abc import Callable
from dataclasses import dataclass


@dataclass(frozen=True)
class Desk:
    run: Callable
    hand: Callable
    guard: Callable
    spare: Callable | None = None


@dataclass(frozen=True)
class Ports:
    turn_desk: Callable
    with_orders: Callable
    with_sink: Callable


@dataclass(frozen=True)
class Running:
    hand: Callable


@dataclass(frozen=True)
class Twice:
    go: Callable


@dataclass(frozen=True)
class Never:
    go: Callable


@dataclass(frozen=True)
class Opaque:
    go: Callable


@dataclass(frozen=True)
class Unbuilt:
    go: Callable


@dataclass(frozen=True)
class Loop:
    a: Callable
    b: Callable
"""

HANDLERS_PY = """\
from doeff import K, Resume, handler

from {pkg}.effects import Queued


@handler
def queue_handler(effect: Queued, k: K):
    return (yield Resume(k, None))


def queue_for(name):
    return queue_handler
"""

# The composition root: the builders the table names.
ENTRY_PY = """\
from functools import partial

from doeff import do, with_handlers

from {pkg}.effects import AltHanded, Guarded, Handed, Ran
from {pkg}.handlers import queue_for
from {pkg}.records import Desk, Loop, Never, Opaque, Ports, Running, Twice


class Bus:
    pass


@do
def hand_to(bus, event):
    yield Handed()


@do
def alt_hand_to(bus, event):
    yield AltHanded()


@do
def run_turn(handed, sink, chat):
    yield Ran()


@do
def guarded(assignment):
    yield Guarded()


@do
def under_queue(queue, body):
    return (yield with_handlers([queue], body))


def turn_desk(sink):
    bus = Bus()
    handed = queue_for("handed")
    return Desk(run=partial(run_turn, handed, sink), hand=partial(hand_to, bus), guard=guarded)


def alt_desk(sink):
    bus = Bus()
    return Desk(run=partial(run_turn, None, sink), hand=partial(alt_hand_to, bus), guard=guarded)


def host_ports(sink):
    return Ports(
        turn_desk=partial(turn_desk, sink),
        with_orders=partial(under_queue, queue_for("orders")),
        with_sink=partial(under_queue, sink),
    )


_HELD = []


def obtain():
    return _HELD.pop()


def start_running():
    desk = obtain()
    assert isinstance(desk, Desk)
    return Running(hand=desk.hand)


def build_twice(flag):
    if flag:
        return Twice(go=guarded)
    return Twice(go=run_turn)


def build_never():
    return None


def build_opaque(fn):
    return Opaque(go=fn)


def build_loop():
    other = obtain()
    assert isinstance(other, Loop)
    return Loop(a=other.b, b=other.a)
"""

# The core: functions that call a field of a record they were handed.
CORE_PY = """\
from doeff import Ask, do

from {pkg}.effects import Queued
from {pkg}.records import Desk, Loop, Never, Opaque, Ports, Running, Twice, Unbuilt

_DESKS = []


def make_desk():
    return _DESKS.pop()


@do
def uses_ports(ports: Ports):
    yield ports.with_orders(Queued())
    desk = yield ports.turn_desk()
    assert isinstance(desk, Desk)
    yield desk.hand("event")
    yield desk.run("chat")
    yield desk.guard("assignment")


@do
def with_sink(ports: Ports):
    yield ports.with_sink(Queued())


@do
def with_orders(ports: Ports):
    yield ports.with_orders(Queued())


@do
def asks_desk():
    desk = yield Ask("desk")
    assert isinstance(desk, Desk)
    yield desk.hand("event")


@do
def made_desk():
    desk = make_desk()
    assert isinstance(desk, Desk)
    yield desk.hand("event")


@do
def spare_of_desk(desk: Desk):
    yield desk.spare()


@do
def hand_of_running(running: Running):
    yield running.hand("event")


@do
def go_twice(x: Twice):
    yield x.go()


@do
def go_never(x: Never):
    yield x.go()


@do
def go_opaque(x: Opaque):
    yield x.go()


@do
def go_unbuilt(x: Unbuilt):
    yield x.go()


@do
def go_loop(x: Loop):
    yield x.a()
"""

KNOCKER_PY = """\
from doeff import Ask, K, Resume, do, handler, with_handlers

from {pkg}.effects import Knock
from {pkg}.records import Desk


@handler
def knocker(effect: Knock, k: K):
    desk = yield Ask("desk")
    assert isinstance(desk, Desk)
    yield desk.hand("event")
    return (yield Resume(k, None))


@do
def knocks():
    return (yield with_handlers([knocker], Knock()))
"""

TABLE = """\
[tool.doeff-effect-analyzer.port-builders]
"{pkg}.records:Desk" = "{pkg}.entry:turn_desk"
"{pkg}.records:Ports" = "{pkg}.entry:host_ports"
"{pkg}.records:Running" = "{pkg}.entry:start_running"
"{pkg}.records:Twice" = "{pkg}.entry:build_twice"
"{pkg}.records:Never" = "{pkg}.entry:build_never"
"{pkg}.records:Opaque" = "{pkg}.entry:build_opaque"
"{pkg}.records:Loop" = "{pkg}.entry:build_loop"
"""

ALT_TABLE = TABLE.replace('"{pkg}.entry:turn_desk"', '"{pkg}.entry:alt_desk"')

NO_TABLE = """\
[project]
name = "inner"
version = "0"
"""

UNRESOLVED_FIELD = "yielded a call whose target is not a module-level name"


@pytest.fixture
def make_tree(tmp_path: Path) -> Iterator[Callable[[Mapping[str, str]], str]]:
    """``make_package`` with files in subdirectories: a throwaway package under ``tmp_path`` (a
    ``.git`` there marks the repo's root, where the walk for a pyproject.toml stops)."""
    (tmp_path / ".git").mkdir(exist_ok=True)

    def make(files: Mapping[str, str]) -> str:
        name = f"fx_{uuid.uuid4().hex[:8]}"
        root = tmp_path / name
        for filename, text in {"__init__.py": "", **files}.items():
            path = root / filename
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(textwrap.dedent(text.replace("{pkg}", name)), encoding="utf-8")
        return name

    sys.path.insert(0, str(tmp_path))
    importlib.invalidate_caches()
    yield make
    sys.path.remove(str(tmp_path))
    made = [
        name
        for name, module in sys.modules.items()
        if str(getattr(module, "__file__", None) or "").startswith(str(tmp_path))
    ]
    for name in made:
        del sys.modules[name]


FILES = {
    "effects.py": EFFECTS_PY,
    "records.py": RECORDS_PY,
    "handlers.py": HANDLERS_PY,
    "entry.py": ENTRY_PY,
    "core.py": CORE_PY,
    "knocker.py": KNOCKER_PY,
}


@pytest.fixture
def pkg(make_tree) -> str:
    """The package with its table in the pyproject.toml beside it."""
    return make_tree({**FILES, "pyproject.toml": TABLE})


@pytest.fixture
def bare(make_tree) -> str:
    """The same package with no table up to the repo's root."""
    return make_tree(FILES)


def names(types: frozenset[type]) -> set[str]:
    return {t.__name__ for t in types}


def unresolved(report: pe.ProgramEffects) -> list[str]:
    """The reasons of the places not followed, the handled scopes' included."""
    return [problem.reason for problem in report.residual.unresolved]


def table_of(pkg: str, text: str = TABLE):
    """The table ``text`` as the analysis takes it (``port_builders``)."""
    from doeff_effect_analyzer import PortBuilder
    from doeff_effect_analyzer._port_builders import port_builders

    table = port_builders(_parsed(text.replace("{pkg}", pkg)))
    assert all(isinstance(row, PortBuilder) for row in table)
    return table


def _parsed(text: str) -> dict[str, str]:
    import tomllib

    return tomllib.loads(text)["tool"]["doeff-effect-analyzer"]["port-builders"]


# --------------------------------------------------------------------------- the fields read


def test_a_field_the_entry_built_by_partial_reads_as_the_function_it_applies(pkg: str) -> None:
    """``ports.turn_desk()`` → ``turn_desk``; ``desk.hand(e)`` / ``desk.run(c)`` → ``hand_to`` /
    ``run_turn`` (partials), ``desk.guard(a)`` → ``guarded`` (a function name)."""
    report = analyze_program(f"{pkg}.core:uses_ports")
    assert unresolved(report) == []
    assert names(report.effect_types) == {"Handed", "Ran", "Guarded"}


def test_a_partial_argument_the_builder_reads_is_bound_and_one_it_cannot_stays_unknown(
    pkg: str,
) -> None:
    """``partial(under_queue, queue_for("orders"))``: the builder's call of a module-level factory is
    the handler ``queue`` is bound to — Queued is answered and no handler is unknown.
    ``partial(under_queue, sink)``: the builder's own parameter is not read — that handler stays
    unknown (and Queued is not answered by it)."""
    orders = check_coverage(analyze_program(f"{pkg}.core:with_orders"), [])
    assert orders.unknown_handlers == ()
    assert orders.unresolved == ()
    assert orders.gaps == ()

    sink = check_coverage(analyze_program(f"{pkg}.core:with_sink"), [])
    assert len(sink.unknown_handlers) == 1
    assert sink.unresolved == ()


def test_a_record_asked_for_and_one_an_impure_call_returned_read_their_fields(pkg: str) -> None:
    for program in ("asks_desk", "made_desk"):
        report = analyze_program(f"{pkg}.core:{program}")
        assert unresolved(report) == [], program
        assert "Handed" in names(report.effect_types), program


def test_a_field_the_construction_does_not_fill_stays_unresolved(pkg: str) -> None:
    report = analyze_program(f"{pkg}.core:spare_of_desk")
    assert unresolved(report) == [UNRESOLVED_FIELD]
    assert report.effect_types == frozenset()


def test_a_field_of_a_builder_local_of_a_declared_type_reads_that_types_builder(pkg: str) -> None:
    """``Running(hand=desk.hand)`` with ``desk`` a ``Desk``: the field ``hand`` of Desk's builder."""
    report = analyze_program(f"{pkg}.core:hand_of_running")
    assert unresolved(report) == []
    assert names(report.effect_types) == {"Handed"}


@pytest.mark.parametrize(
    "program",
    [
        "go_twice",  # two constructions in the builder
        "go_never",  # none
        "go_opaque",  # the field holds the builder's parameter: not a partial, a name or a field
        "go_unbuilt",  # the type has no builder in the table
        "go_loop",  # Loop.a → other.b → Loop.b → other.a → Loop.a: back to a pair already followed
    ],
)
def test_a_field_that_cannot_be_read_stays_unresolved(pkg: str, program: str) -> None:
    report = analyze_program(f"{pkg}.core:{program}")
    assert unresolved(report) == [UNRESOLVED_FIELD]
    assert report.effect_types == frozenset()


def test_a_field_called_in_a_handler_clause_read_later_uses_the_same_table(pkg: str) -> None:
    """The clause of ``knocker`` is read when Knock reaches it, by the reader ``_handler_effects``
    made for the handler: the table reaches it too."""
    report = analyze_program(f"{pkg}.knocker:knocks")
    coverage = check_coverage(report, [])
    assert coverage.unresolved == ()
    assert coverage.unknown_handlers == ()
    assert {gap.effect.__name__ for gap in coverage.gaps} == {"Ask", "Handed"}


# --------------------------------------------------------------------------- the table


def test_the_table_left_out_is_the_nearest_pyproject_toml_with_one(make_tree) -> None:
    """A pyproject.toml with no table on the way up (a subpackage's) is passed over."""
    pkg = make_tree(
        {
            **FILES,
            "pyproject.toml": TABLE,
            "sub/__init__.py": "",
            "sub/pyproject.toml": NO_TABLE,
            "sub/core.py": CORE_PY,
        }
    )
    report = analyze_program(f"{pkg}.sub.core:asks_desk")
    assert unresolved(report) == []
    assert "Handed" in names(report.effect_types)


def test_no_table_up_to_the_root_reads_as_before(bare: str) -> None:
    report = analyze_program(f"{bare}.core:asks_desk")
    assert unresolved(report) == [UNRESOLVED_FIELD]
    assert "Handed" not in names(report.effect_types)


def test_an_explicit_table_is_used_instead_of_the_pyproject_toml(pkg: str) -> None:
    alt = table_of(pkg, ALT_TABLE)
    explicit = analyze_program(f"{pkg}.core:asks_desk", port_builders=alt)
    assert "AltHanded" in names(explicit.effect_types)
    assert "Handed" not in names(explicit.effect_types)
    empty = analyze_program(f"{pkg}.core:asks_desk", port_builders=())
    assert unresolved(empty) == [UNRESOLVED_FIELD]


def test_the_effects_take_the_table_and_find_it_when_left_out(pkg: str, cache_dir: Path) -> None:
    """``AnalyzeProgram`` and ``CheckCoverage`` (with and without the result cache) read the
    pyproject.toml's table when ``port_builders`` is left out and the one given otherwise."""
    core = importlib.import_module(f"{pkg}.core")
    alt = table_of(pkg, ALT_TABLE)

    found = run(effect_analysis()(AnalyzeProgram(core.asks_desk)))
    assert "Handed" in names(found.effect_types) and unresolved(found) == []
    given = run(effect_analysis()(AnalyzeProgram(core.asks_desk, port_builders=alt)))
    assert "AltHanded" in names(given.effect_types)

    for result_cache in (False, True):
        left_out = run(effect_analysis(result_cache=result_cache)(CheckCoverage(core.asks_desk)))
        assert left_out.unresolved == (), result_cache
        assert {g.effect.__name__ for g in left_out.gaps} == {"Ask", "Handed"}, result_cache
        explicit = run(
            effect_analysis(result_cache=result_cache)(
                CheckCoverage(AnalyzeProgram(core.asks_desk, port_builders=alt))
            )
        )
        assert {g.effect.__name__ for g in explicit.gaps} == {"Ask", "AltHanded"}, result_cache


def test_a_table_given_with_a_program_read_before_is_refused(pkg: str) -> None:
    report = analyze_program(f"{pkg}.core:asks_desk")
    with pytest.raises(TypeError):
        CheckCoverage(report, port_builders=())


def test_the_table_is_hashable_ordered_and_has_a_digest(pkg: str) -> None:
    from doeff_effect_analyzer._port_builders import port_builders, table_digest

    table = table_of(pkg)
    assert table == tuple(sorted(table))
    assert hash(table) == hash(port_builders(dict(reversed(_parsed(TABLE.replace("{pkg}", pkg)).items()))))
    assert table_digest(table) != table_digest(table_of(pkg, ALT_TABLE))
    assert table_digest(()) == table_digest(())


# --------------------------------------------------------------------------- the caches


@pytest.fixture
def cache_dir(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    directory = tmp_path / "trees"
    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(directory))
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", raising=False)
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_READ_SUMMARIES", raising=False)
    return directory


class Reads:
    """The reads in full counted since the last ``restart``, by ``module.function``."""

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
def reads(monkeypatch: pytest.MonkeyPatch) -> Reads:
    """The reads in full of the checks the test runs."""
    counted = Reads()
    real = pe._Reader.read_into

    def read_into(self: pe._Reader, function, bound, facts) -> None:  # noqa: ANN001 - the reader's own signature
        counted.read(function)
        real(self, function, bound, facts)

    monkeypatch.setattr(pe._Reader, "read_into", read_into)
    return counted


def cached_check(pkg: str, program: str = "uses_ports") -> Coverage:
    core = importlib.import_module(f"{pkg}.core")
    asked = CheckCoverage(getattr(core, program), fold=FoldCarried(declared=True))
    return run(effect_analysis(result_cache=True)(asked))


def gap_names(coverage: Coverage) -> set[str]:
    return {gap.effect.__name__ for gap in coverage.gaps}


def write_table(pkg: str, text: str) -> None:
    root = Path(importlib.import_module(pkg).__file__).parent
    (root / "pyproject.toml").write_text(text.replace("{pkg}", pkg), encoding="utf-8")


def forget_answers(cache_dir: Path) -> None:
    """Drop the whole-check answers, so the next check reads from the summaries where it can."""
    shutil.rmtree(cache_dir / "results", ignore_errors=True)


def rewrite_for_the_next_run(pkg: str, module: str, text: str) -> None:
    """Write ``text`` as ``module``'s file and unload the package, so the next check imports and
    reads the files as the next run (a new process) would."""
    path = Path(importlib.import_module(f"{pkg}.{module}").__file__)
    path.write_text(text, encoding="utf-8")
    for name in [name for name in sys.modules if name == pkg or name.startswith(f"{pkg}.")]:
        del sys.modules[name]
    importlib.invalidate_caches()


def test_a_changed_table_is_read_again_by_both_caches(
    cache_dir: Path, pkg: str, reads: Reads
) -> None:
    first = cached_check(pkg)
    assert gap_names(first) == {"Handed", "Ran", "Guarded"}
    reads.restart()
    assert cached_check(pkg) == first
    assert reads["core.uses_ports"] == 0  # the stored answer

    # The result cache: a new table is another answer.
    write_table(pkg, ALT_TABLE)
    reads.restart()
    changed = cached_check(pkg)
    assert gap_names(changed) == {"AltHanded", "Ran", "Guarded"}
    assert reads["core.uses_ports"] >= 1

    # The read summaries: with the stored answers gone, a summary kept under the first table is not
    # restored under the second (nor the second's under the first).
    for text, expected in ((TABLE, {"Handed", "Ran", "Guarded"}), (ALT_TABLE, {"AltHanded", "Ran", "Guarded"})):
        write_table(pkg, text)
        forget_answers(cache_dir)
        assert gap_names(cached_check(pkg)) == expected


def test_the_read_summaries_are_kept_per_table(pkg: str, cache_dir: Path) -> None:
    """With the whole-check answers dropped before each check, a check under one table is answered
    from the reads kept under that table only: the two tables, given in turn, keep their own gaps
    (a summary kept under the other table would bring its field's effect)."""
    core = importlib.import_module(f"{pkg}.core")
    tables = (
        (table_of(pkg), {"Handed", "Ran", "Guarded"}),
        (table_of(pkg, ALT_TABLE), {"AltHanded", "Ran", "Guarded"}),
    )
    for _round in range(2):
        for table, expected in tables:
            forget_answers(cache_dir)
            asked = CheckCoverage(
                AnalyzeProgram(core.uses_ports, port_builders=table),
                fold=FoldCarried(declared=True),
            )
            assert gap_names(run(effect_analysis(result_cache=True)(asked))) == expected


def test_a_changed_builder_file_is_read_again_by_both_caches(
    cache_dir: Path, pkg: str, reads: Reads
) -> None:
    assert gap_names(cached_check(pkg)) == {"Handed", "Ran", "Guarded"}
    reads.restart()
    assert gap_names(cached_check(pkg)) == {"Handed", "Ran", "Guarded"}
    assert reads["core.uses_ports"] == 0

    # The builder now puts another function in the field the core calls.
    source = Path(importlib.import_module(f"{pkg}.entry").__file__).read_text(encoding="utf-8")
    built = "hand=partial(hand_to, bus), guard=guarded)"
    rebuilt = source.replace(built, "hand=partial(alt_hand_to, bus), guard=guarded)")
    rewrite_for_the_next_run(pkg, "entry", rebuilt)

    # The result cache: the builder's file is among the answer's files, so the answer follows it.
    reads.restart()
    assert gap_names(cached_check(pkg)) == {"AltHanded", "Ran", "Guarded"}
    assert reads["core.uses_ports"] >= 1
    assert rs.last_tally() is not None

    # The read summaries: the read of the core function took the builder's source, so it is read
    # again when only that file changed (not restored from the summary kept before the change).  It
    # holds the first function again, in a file unlike both before it.
    rewrite_for_the_next_run(pkg, "entry", source + "\n# changed again\n")
    forget_answers(cache_dir)
    reads.restart()
    assert gap_names(cached_check(pkg)) == {"Handed", "Ran", "Guarded"}
    assert reads["core.uses_ports"] >= 1
    assert rs.last_tally().restored > 0  # the reads that do not take the builder are restored


# --------------------------------------------------------------------------- the element types
#
# The holder of the field is not a parameter but a place reached from a declared sequence: doeff-hy's
# typed bind ``(<- running (get tuple #(Running ...)) …)`` now keeps ``running: "tuple[Running, ...]"``
# in its runtime expansion, and the reader reads the element type through a ``for`` over it, a
# comprehension that keeps its elements, an element at a constant index, and the return type a
# called function annotates (``Running | None`` — doeff-hy's ``deff`` writes it).  The shapes are
# those of the CLI host's calls of ``RunningTurn.hand`` in agora-controllers.

STORE_HY = """\
(require doeff-hy.macros [deff])
(import {pkg}.records [Running Unbuilt])

(deff running-of [name]
  {:pre [(: name str)] :post [(: % (| Running None))]}
  None)
"""

HOLDERS_HY = """\
(require doeff-hy.macros [defk <-])
(import doeff [Ask])
(import {pkg}.records [Running])
(import {pkg}.store [running-of])

(defk by-for []
  {:pre [] :post [(: % "None")]}
  (<- running (get tuple #(Running ...)) (Ask "running"))
  (for [r running] (<- (r.hand "event")))
  None)

(defk by-lfor-index [key]
  {:pre [(: key str)] :post [(: % "None")]}
  (<- running (get tuple #(Running ...)) (Ask "running"))
  (val waiting (lfor r running :if (= key "k") r))
  (when waiting (<- ((. (get waiting 0) hand) "event")))
  None)

(defk by-bound-index []
  {:pre [] :post [(: % "None")]}
  (<- running (get tuple #(Running ...)) (Ask "running"))
  (val found (lfor r running r))
  (val forced (get found 0))
  (<- (forced.hand "event"))
  None)

(defk by-generator []
  {:pre [] :post [(: % "None")]}
  (<- running (get tuple #(Running ...)) (Ask "running"))
  (val kept (tuple (gfor r running r)))
  (for [x (gfor r kept r)] (<- (x.hand "event")))
  None)

(defk by-return []
  {:pre [] :post [(: % "None")]}
  (val running (running-of "r"))
  (when (is-not running None) (<- ((. running hand) "event")))
  None)

(defk untyped-elements []
  {:pre [] :post [(: % "None")]}
  (<- running (Ask "running"))
  (for [r running] (<- (r.hand "event")))
  None)

(defk outer-type-only []
  {:pre [] :post [(: % "None")]}
  (<- running tuple (Ask "running"))
  (for [r running] (<- (r.hand "event")))
  None)
"""

ANNOTATED_PY = """\
from doeff import Ask, do

from {pkg}.records import Running, Twice


@do
def one_annotation():
    held: "Running" = yield Ask("held")
    yield held.hand("event")


@do
def two_annotations():
    held: "Twice"
    held: "Running" = yield Ask("held")
    yield held.hand("event")
"""


@pytest.fixture
def held(make_tree) -> str:
    """The package with the holders of ``Running`` reached through declared element types."""
    pytest.importorskip("doeff_hy")
    import doeff_hy  # noqa: F401 - registers the Hy import hook

    return make_tree(
        {
            **FILES,
            "store.hy": STORE_HY,
            "holders.hy": HOLDERS_HY,
            "annotated.py": ANNOTATED_PY,
            "pyproject.toml": TABLE,
        }
    )


@pytest.mark.parametrize(
    "program",
    [
        "holders:by_for",  # (for [r running] (r.hand …))
        "holders:by_lfor_index",  # ((. (get waiting 0) hand) …) with waiting an lfor of running
        "holders:by_bound_index",  # (val forced (get found 0)) (forced.hand …)
        "holders:by_generator",  # tuple of a gfor, and a for over a gfor
        "holders:by_return",  # (val running (running-of …)) with :post (| Running None)
        "annotated:one_annotation",  # held: "Running" = yield …
    ],
)
def test_a_field_of_an_element_of_a_declared_sequence_reads_the_builder(held: str, program: str) -> None:
    report = analyze_program(f"{held}.{program}")
    assert unresolved(report) == [], program
    assert "Handed" in names(report.effect_types), program


@pytest.mark.parametrize(
    "program",
    [
        "holders:untyped_elements",  # no type declared on the bind
        "holders:outer_type_only",  # tuple: no element type
        "annotated:two_annotations",  # two different annotations of one name
    ],
)
def test_a_holder_with_no_element_type_stays_unresolved(held: str, program: str) -> None:
    report = analyze_program(f"{held}.{program}")
    assert unresolved(report) == [UNRESOLVED_FIELD], program
    assert "Handed" not in names(report.effect_types), program


def test_the_typed_bind_annotation_is_the_one_read_not_the_isinstance_check(held: str) -> None:
    """The runtime expansion holds both ``running: "tuple[Running, ...]"`` and
    ``assert isinstance(running, tuple)``: the annotation is the type read for the name, so the
    element type is followed to the builder and nothing is left unresolved."""
    report = analyze_program(f"{held}.holders:by_for")
    assert unresolved(report) == []
    assert "Handed" in names(report.effect_types)


def test_a_changed_return_annotation_reads_the_caller_again(
    cache_dir: Path, held: str, reads: Reads
) -> None:
    """The read of ``by_return`` took the return type of ``running-of`` from ``store.hy``: when only
    that annotation changes, the read summary of ``by_return`` is not restored but read again."""

    def check() -> Coverage:
        holders = importlib.import_module(f"{held}.holders")
        asked = CheckCoverage(holders.by_return, fold=FoldCarried(declared=True))
        return run(effect_analysis(result_cache=True)(asked))

    first = check()
    assert first.unresolved == ()
    assert "Handed" in gap_names(first)
    reads.restart()
    assert check() == first
    assert reads["holders.by_return"] == 0  # the stored answer

    store = STORE_HY.replace("{pkg}", held)
    rewrite_for_the_next_run(held, "store", store.replace("(| Running None)", "(| Unbuilt None)"))
    forget_answers(cache_dir)
    reads.restart()
    changed = check()
    assert reads["holders.by_return"] >= 1
    assert "Handed" not in gap_names(changed)
    assert len(changed.unresolved) == 1


# --------------------------------------------------------------------------- the passed holders
#
# The holder is a parameter whose value the caller wrote as a construction (``Running(hand=desk.hand)``)
# or as a Program call.  When the field cannot be read from that value, the parameter's annotation says
# the record type and the table names its builder; a field the value does say is read from the value.

PASSING_PY = """\
from doeff import Ask, do, with_handlers

from {pkg}.effects import Queued
from {pkg}.entry import guarded, run_turn
from {pkg}.handlers import queue_handler
from {pkg}.records import Desk, Lane, Running


@do
def typed(running: Running):
    yield running.hand("event")


@do
def untyped(running):
    yield running.hand("event")


@do
def performs(running: Running):
    yield running


@do
def running_of(name):
    return (yield Ask(name))


@do
def constructed_typed():
    desk = yield Ask("desk")
    yield typed(Running(hand=desk.hand))


@do
def constructed_untyped():
    desk = yield Ask("desk")
    yield untyped(Running(hand=desk.hand))


@do
def constructed_local_typed():
    desk = yield Ask("desk")
    running = Running(hand=desk.hand)
    yield typed(running)


@do
def constructed_readable():
    running = Running(hand=guarded)
    yield typed(running)


@do
def program_typed():
    yield typed(running_of("r"))


@do
def program_untyped():
    yield untyped(running_of("r"))


@do
def program_performed():
    yield performs(run_turn(None, None, "chat"))


@do
def under_lane(lane: Lane):
    return (yield with_handlers(lane.handlers, Queued()))


@do
def constructed_lane():
    lane = Lane(handlers=[queue_handler])
    return (yield under_lane(lane))


def build_lane():
    return Lane(handlers=())
"""

LANE_PY = """

@dataclass(frozen=True)
class Lane:
    handlers: object
"""


@pytest.fixture
def passing(make_tree) -> str:
    """The package with the callers that pass a ``Running`` they wrote on."""
    return make_tree(
        {
            **FILES,
            "records.py": RECORDS_PY + LANE_PY,
            "passing.py": PASSING_PY,
            "pyproject.toml": TABLE + '"{pkg}.records:Lane" = "{pkg}.passing:build_lane"\n',
        }
    )


@pytest.mark.parametrize("program", ["constructed_typed", "constructed_local_typed", "program_typed"])
def test_a_passed_holder_the_value_does_not_say_is_read_by_its_annotation(
    passing: str, program: str
) -> None:
    report = analyze_program(f"{passing}.passing:{program}")
    assert unresolved(report) == [], program
    assert "Handed" in names(report.effect_types), program


@pytest.mark.parametrize("program", ["constructed_untyped", "program_untyped"])
def test_a_passed_holder_with_no_annotation_stays_unresolved(passing: str, program: str) -> None:
    report = analyze_program(f"{passing}.passing:{program}")
    assert unresolved(report) == [UNRESOLVED_FIELD], program
    assert "Handed" not in names(report.effect_types), program


@pytest.mark.parametrize(
    ("program", "effect"),
    [
        ("constructed_readable", "Guarded"),  # the construction names the function
        ("program_performed", "Ran"),  # the Program passed is the one performed
    ],
)
def test_what_the_passed_value_says_is_not_replaced_by_the_annotation(
    passing: str, program: str, effect: str
) -> None:
    report = analyze_program(f"{passing}.passing:{program}")
    assert unresolved(report) == [], program
    assert names(report.effect_types) == {effect}, program


def test_a_handler_list_field_of_a_construction_is_not_read_by_the_annotation(passing: str) -> None:
    """The annotation is read for a call of a field only: the handler list of a passed construction
    stays the unread place it was (its builder writes another list)."""
    module = importlib.import_module(f"{passing}.passing")
    asked = CheckCoverage(module.constructed_lane, fold=FoldCarried(declared=True))
    coverage = run(effect_analysis(result_cache=False)(asked))
    assert len(coverage.unknown_handlers) == 1
