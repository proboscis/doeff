"""A field of a port record that is not called, and one a builder leaves to its default, read from the builder.

``test_port_builders`` reads ``x.f(…)`` as the call of the function the field holds in the one
construction of ``x``'s type in its builder.  A record also carries handlers: a field a handler list
places (``with_handlers([o.handler], body)``) or spreads (``with_handlers([*t.outside], body)``).  The
table that says "this type is built by this function" gives those too:

- the field's expression in the one construction is read, in the builder's scope, as a handler (a list);
- a construction that leaves the field out is read as the dataclass's static default (``()`` is an empty
  list, ``None`` an empty place);
- a ``default_factory``, two constructions, a type with no row, and a default that is not static stay
  unread — never read as closed.

A builder partial-applies a value it asked for (``compute: Offered = yield Ask(Offered)`` … ``partial(base,
compute)``): the value is the caller's expression to the reader, and the parameter of ``base`` is read by its
annotation (``compute: Offered``), so ``compute.handler`` and ``compute.hand(…)`` read as that type's fields.
"""

from collections.abc import Callable, Mapping, Sequence

import pytest
from doeff_effect_analyzer._handler_effects import check_coverage
from doeff_effect_analyzer._port_builders import PortBuilder, port_builders
from doeff_effect_analyzer._program_effects import ProgramEffects, analyze_program

EFFECTS_PY = """\
from doeff import EffectBase


class Computed(EffectBase):
    pass


class Outer(EffectBase):
    pass


class Handed(EffectBase):
    pass
"""

RECORDS_PY = """\
from collections.abc import Callable
from dataclasses import dataclass, field


@dataclass(frozen=True)
class Offered:
    handler: Callable
    hand: Callable


@dataclass(frozen=True)
class Thread:
    base: Callable
    outside: tuple[Callable, ...] = ()


@dataclass(frozen=True)
class Optional:
    base: Callable
    extra: Callable | None = None


@dataclass(frozen=True)
class Made:
    base: Callable
    outside: tuple[Callable, ...] = field(default_factory=tuple)


@dataclass(frozen=True)
class Computed:
    base: Callable
    outside: tuple[Callable, ...] = tuple(h for h in ())


@dataclass(frozen=True)
class Twice:
    handler: Callable


@dataclass(frozen=True)
class Unbuilt:
    handler: Callable
"""

ENTRY_PY = """\
from functools import partial

from doeff import Ask, K, Resume, do, handler, with_handlers

from {pkg}.effects import Computed, Handed, Outer
from {pkg}.records import Made, Offered, Optional, Thread, Twice
from {pkg}.records import Computed as ComputedDefault


@handler
def pool_handler(effect: Computed, k: K):
    return (yield Resume(k, None))


@handler
def outer_handler(effect: Outer, k: K):
    return (yield Resume(k, None))


@do
def hand_to(event):
    yield Handed()


def pool_of(workers):
    return pool_handler


def with_pool(workers):
    pool = pool_of(workers)
    return Offered(handler=pool, hand=hand_to)


@do
def thread_base(compute: Offered, body):
    return (yield with_handlers([compute.handler], body))


@do
def thread_hands(compute: Offered, body):
    yield compute.hand("event")
    return (yield body)


@do
def thread_of():
    compute: Offered = yield Ask(Offered)
    return Thread(base=partial(thread_base, compute), outside=(outer_handler,))


@do
def hands_of():
    compute: Offered = yield Ask(Offered)
    return Thread(base=partial(thread_hands, compute))


@do
def quiet_thread_of():
    return Thread(base=partial(thread_hands, None))


def optional_of():
    return Optional(base=hand_to)


def made_of():
    return Made(base=hand_to)


def computed_default_of():
    return ComputedDefault(base=hand_to)


def twice_of(flag):
    if flag:
        return Twice(handler=pool_handler)
    return Twice(handler=outer_handler)
"""

CORE_PY = """\
from doeff import do, with_handlers

from {pkg}.effects import Computed, Outer
from {pkg}.records import Computed as ComputedDefault
from {pkg}.records import Made, Offered, Optional, Thread, Twice, Unbuilt


@do
def computing():
    yield Computed()


@do
def outer_effect():
    yield Outer()


@do
def places_the_handler(offered: Offered):
    return (yield with_handlers([offered.handler], computing()))


@do
def spreads_outside(thread: Thread):
    return (yield with_handlers([*thread.outside], outer_effect()))


@do
def spreads_default_outside(thread: Thread):
    return (yield with_handlers([*thread.outside], outer_effect()))


@do
def spreads_made_outside(thread: Made):
    return (yield with_handlers([*thread.outside], outer_effect()))


@do
def spreads_computed_outside(thread: ComputedDefault):
    return (yield with_handlers([*thread.outside], outer_effect()))


@do
def places_twice(x: Twice):
    return (yield with_handlers([x.handler], computing()))


@do
def places_unbuilt(x: Unbuilt):
    return (yield with_handlers([x.handler], computing()))


@do
def runs_base(thread: Thread):
    return (yield thread.base(computing()))
"""

TABLE = """\
"{pkg}.records:Offered" = "{pkg}.entry:with_pool"
"{pkg}.records:Thread" = "{pkg}.entry:thread_of"
"{pkg}.records:Made" = "{pkg}.entry:made_of"
"{pkg}.records:Computed" = "{pkg}.entry:computed_default_of"
"{pkg}.records:Twice" = "{pkg}.entry:twice_of"
"""

FILES = {
    "effects.py": EFFECTS_PY,
    "records.py": RECORDS_PY,
    "entry.py": ENTRY_PY,
    "core.py": CORE_PY,
}


@pytest.fixture
def pkg(make_package: Callable[[Mapping[str, str]], str]) -> str:
    return make_package(FILES)


def table_of(pkg: str, rows: str = TABLE) -> Sequence[PortBuilder]:
    """The table of ``rows`` as the analysis takes it (``port_builders=``)."""
    pairs = (line.split(" = ") for line in rows.replace("{pkg}", pkg).splitlines())
    return port_builders({key.strip('"'): value.strip('"') for key, value in pairs})


def covered(pkg: str, program: str, rows: str = TABLE):
    report = analyze_program(f"{pkg}.core:{program}", port_builders=table_of(pkg, rows))
    return check_coverage(report, [])


def gap_names(coverage) -> set[str]:
    return {gap.effect.__name__ for gap in coverage.gaps}


def open_places(coverage) -> int:
    """How many places stay open: an unknown handler or a place not followed."""
    return len(coverage.unknown_handlers) + len(coverage.unresolved)


# --------------------------------------------------------------------------- a field that is placed


def test_a_field_placed_in_a_handler_list_reads_as_the_handler_the_builder_put_there(pkg: str) -> None:
    """``with_handlers([offered.handler], computing())``: ``handler`` is ``pool`` in the one
    construction of ``Offered`` — a local of the builder bound to a call of a module-level function —
    so Computed is answered and nothing is left open."""
    coverage = covered(pkg, "places_the_handler")
    assert open_places(coverage) == 0
    assert gap_names(coverage) == set()


def test_a_field_spread_in_a_handler_list_reads_as_the_handlers_the_builder_put_there(pkg: str) -> None:
    """``with_handlers([*thread.outside], outer_effect())``: ``outside=(outer_handler,)`` in the one
    construction of ``Thread`` — Outer is answered by it."""
    coverage = covered(pkg, "spreads_outside")
    assert open_places(coverage) == 0
    assert gap_names(coverage) == set()


# --------------------------------------------------------------------------- a field left to its default


def test_a_field_the_construction_leaves_to_an_empty_tuple_reads_as_an_empty_list(pkg: str) -> None:
    """``Made`` / ``Thread`` built without ``outside`` hold the dataclass's ``()``: an empty handler
    list — nothing is open, and Outer is not answered (a gap, not an unread place)."""
    rows = TABLE.replace("thread_of", "quiet_thread_of")
    coverage = covered(pkg, "spreads_default_outside", rows)
    assert open_places(coverage) == 0
    assert gap_names(coverage) == {"Outer"}


# --------------------------------------------------------------------------- what stays unread


@pytest.mark.parametrize(
    "program",
    [
        "spreads_made_outside",  # ``default_factory``: not a static default
        "spreads_computed_outside",  # a default that is not a literal
        "places_twice",  # two constructions in the builder
        "places_unbuilt",  # the type has no row
    ],
)
def test_a_field_that_cannot_be_read_stays_open(pkg: str, program: str) -> None:
    coverage = covered(pkg, program)
    assert open_places(coverage) > 0


# --------------------------------------------------------------------------- an argument the caller wrote


def _report(pkg: str, program: str) -> ProgramEffects:
    return analyze_program(f"{pkg}.core:{program}", port_builders=table_of(pkg))


def test_a_value_the_builder_asked_for_is_read_by_the_annotation_of_the_parameter_it_binds(
    pkg: str,
) -> None:
    """``thread.base(computing())`` is ``thread_base(compute, computing())`` where ``compute`` is a
    local ``thread_of`` asked for (``compute: Offered = yield Ask(Offered)``): to the reader it is the
    caller's expression, and ``compute.handler`` in ``thread_base`` reads by the annotation of the
    parameter — the one construction of ``Offered`` — so Computed is answered."""
    coverage = covered(pkg, "runs_base")
    assert open_places(coverage) == 0
    assert gap_names(coverage) == set()


def test_a_field_call_of_a_bound_argument_reads_by_the_annotation_of_its_parameter(pkg: str) -> None:
    """``compute.hand("event")`` in ``thread_hands``: ``Offered.hand`` is ``hand_to`` in its builder."""
    rows = TABLE.replace("thread_of", "hands_of")
    report = analyze_program(f"{pkg}.core:runs_base", port_builders=table_of(pkg, rows))
    assert "Handed" in {t.__name__ for t in report.effect_types}
