"""A handler a caller writes as an argument of a Program function, read where the callee places it.

``(host-turn (subscribed-event-handler bus …) …)``: the argument is a call of a handler factory, not a Program,
so the reader bound nothing to the parameter and ``(with-handlers [handed] …)`` in the callee was an unknown
handler.  A parameter annotated as something to call (``Callable``) is now bound to what the caller wrote — a
call of a function the caller's body can name, or a local it bound — and read there, as a handler builder's
parameter already is.  A call the reader cannot name stays unknown.  A parameter of any other type is bound as
before (an effect annotation keeps naming the effects), and a function handing its parameter on to itself again
still ends.
"""

from collections.abc import Callable, Mapping

import pytest
from doeff_effect_analyzer._handler_effects import check_coverage
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")

EFFECTS_PY = """\
from doeff import EffectBase


class Marked(EffectBase):
    pass


class Sent(EffectBase):
    pass
"""

HANDLERS_PY = """\
from doeff import K, Resume, handler

from {pkg}.effects import Marked


@handler
def marked_handler(effect: Marked, k: K):
    return (yield Resume(k, None))


def marked_for(name):
    return marked_handler


def wrapped(inner):
    return inner
"""

CORE_PY = """\
from collections.abc import Callable
from functools import partial
from typing import Annotated

from doeff import do, with_handlers

from {pkg}.effects import Marked, Sent
from {pkg}.handlers import marked_for, wrapped


@do
def emits_marked():
    yield Marked()


@do
def under(handed: Callable, body):
    return (yield with_handlers([handed], body))


@do
def under_annotated(handed: Annotated[Callable[..., object], "handed"], body):
    return (yield with_handlers([handed], body))


@do
def under_two(first: Callable, second: Callable, body):
    return (yield with_handlers([first, second], body))


@do
def relayed(handed: Callable, body):
    layers = partial(under, handed)
    return (yield layers(body))


@do
def passes_a_factory_call():
    return (yield under(marked_for("x"), emits_marked()))


@do
def passes_to_an_annotated_callable():
    return (yield under_annotated(marked_for("x"), emits_marked()))


@do
def passes_a_local():
    handed = marked_for("x")
    return (yield under(handed, emits_marked()))


@do
def passes_through_a_partial():
    return (yield relayed(marked_for("x"), emits_marked()))


@do
def passes_one_the_reader_cannot_name(pick):
    return (yield under_two(marked_for("x"), pick.make("y"), emits_marked()))


@do
def hands_itself_a_wrap(handed: Callable, left: int):
    if left:
        return (yield hands_itself_a_wrap(wrapped(handed), left - 1))
    return (yield with_handlers([handed], emits_marked()))


@do
def starts_the_recursion():
    return (yield hands_itself_a_wrap(marked_for("x"), 3))


def sent_for(name):
    return Sent()


@do
def performs(effect: Sent):
    yield effect


@do
def passes_an_effect_call():
    return (yield performs(sent_for("x")))


@do
def passes_an_effect_local():
    effect = sent_for("x")
    return (yield performs(effect))
"""

HY_CORE = """\
(require doeff-hy.macros [defk <-])
(import collections.abc [Callable])
(import types [NoneType])
(import doeff [Program with-handlers])
(import {pkg}.core [emits-marked])
(import {pkg}.handlers [marked-for])

(defk under-hy [handed body]
  {:pre [(: handed Callable) (: body Program)] :post [(: % NoneType)]}
  (<- answer (with-handlers [handed] body))
  answer)

(defk passes-hy []
  {:pre [] :post [(: % NoneType)]}
  (<- answer (under-hy (marked-for "x") (emits-marked)))
  answer)
"""

FILES = {
    "effects.py": EFFECTS_PY,
    "handlers.py": HANDLERS_PY,
    "core.py": CORE_PY,
    "hy_core.hy": HY_CORE,
}


@pytest.fixture
def pkg(make_package: Callable[[Mapping[str, str]], str]) -> str:
    return make_package(FILES)


def covered(target: str):
    return check_coverage(analyze_program(target), [])


def gap_names(coverage) -> set[str]:
    return {gap.effect.__name__ for gap in coverage.gaps}


@pytest.mark.parametrize(
    "program",
    [
        "core:passes_a_factory_call",
        "core:passes_to_an_annotated_callable",
        "core:passes_a_local",
        "core:passes_through_a_partial",
        "hy_core:passes_hy",
    ],
)
def test_a_handler_the_caller_wrote_for_a_callable_parameter_is_read_where_it_is_placed(
    pkg: str, program: str
) -> None:
    coverage = covered(f"{pkg}.{program}")
    assert coverage.unknown_handlers == ()
    assert coverage.unresolved == ()
    assert gap_names(coverage) == set()


def test_only_the_argument_the_reader_cannot_name_stays_unknown(pkg: str) -> None:
    """``pick.make("y")`` calls something of a parameter: that handler stays unknown, while the factory call
    beside it is read (it answers Marked)."""
    coverage = covered(f"{pkg}.core:passes_one_the_reader_cannot_name")
    assert coverage.unknown_handlers == ("second",)
    assert gap_names(coverage) == set()


def test_a_function_handing_its_parameter_on_to_itself_again_ends(pkg: str) -> None:
    """``hands_itself_a_wrap(wrapped(handed), …)`` writes the argument at one place in a scope bound from that
    place: it is bound once and then left unknown, so the reading ends."""
    coverage = covered(f"{pkg}.core:starts_the_recursion")
    assert coverage.unresolved == ()


@pytest.mark.parametrize("program", ["passes_an_effect_call", "passes_an_effect_local"])
def test_an_effect_annotated_parameter_still_names_its_effects(pkg: str, program: str) -> None:
    """A parameter annotated with an effect type is not bound to the expression: the annotation names what
    performing it performs, as before."""
    report = analyze_program(f"{pkg}.core:{program}")
    assert "Sent" in {t.__name__ for t in report.effect_types}
    assert report.residual.unresolved == ()
