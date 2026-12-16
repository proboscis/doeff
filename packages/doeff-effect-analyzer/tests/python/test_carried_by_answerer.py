"""A carrier whose answering handler runs what it carries outside itself.

``RunOutside(program)`` asks ``run-apart-scheduled`` to run ``program`` (a Program or an effect) at the
site where it was applied, past the handlers inside it.  RunOutside declares that with
``__doeff_runs_carried_by_answerer__``: the closure check counts what it carries against the handlers
outside the handler that answers RunOutside, not where RunOutside was performed.  Before, what
RunOutside carried was counted nowhere — an effect no handler outside answered was no gap.
"""

import pytest
from doeff_effect_analyzer._handler_effects import analyze_handler, check_coverage
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("doeff")
pytest.importorskip("hy")

EFFECTS_PY = """\
from doeff import EffectBase


class Inner(EffectBase):
    pass
"""

HANDLERS_PY = """\
from doeff import do

from {pkg}.effects import Inner


def _installer(body):
    return body


def answers_inner():
    return do(_installer)


answers_inner.__doeff_handles__ = (Inner,)
answers_inner.__doeff_effects__ = ()
"""

PROGRAMS_PY = """\
from doeff import do
from doeff_core_effects import RunOutside

from {pkg}.effects import Inner


@do
def task():
    yield Inner()


@do
def carries_a_program():
    return (yield RunOutside(task()))


@do
def carries_an_effect():
    return (yield RunOutside(Inner()))
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package(
        {"effects.py": EFFECTS_PY, "handlers.py": HANDLERS_PY, "programs.py": PROGRAMS_PY}
    )


def _gaps(pkg: str, program: str, env_names: tuple[str, ...]) -> set[str]:
    core = pytest.importorskip("doeff_core_effects")
    handlers = {
        "apart": lambda: analyze_handler(core.run_apart_scheduled),
        "inner": lambda: analyze_handler(f"{pkg}.handlers:answers_inner"),
    }
    env = [handlers[name]() for name in env_names]
    coverage = check_coverage(analyze_program(f"{pkg}.programs:{program}"), env)
    return {gap.effect.__name__ for gap in coverage.gaps}


@pytest.mark.parametrize("program", ["carries_a_program", "carries_an_effect"])
def test_a_handler_inside_the_answerer_does_not_answer_what_runoutside_carries(
    pkg: str, program: str
) -> None:
    # env outermost first: run-apart-scheduled outside, the Inner handler inside it.  The carried
    # Program runs where run-apart-scheduled was applied, past the Inner handler: Inner is a gap.
    gaps = _gaps(pkg, program, ("apart", "inner"))
    assert "Inner" in gaps
    assert "RunOutside" not in gaps


@pytest.mark.parametrize("program", ["carries_a_program", "carries_an_effect"])
def test_a_handler_outside_the_answerer_answers_what_runoutside_carries(
    pkg: str, program: str
) -> None:
    # Counter-case: the Inner handler outside run-apart-scheduled answers what RunOutside carries.
    gaps = _gaps(pkg, program, ("inner", "apart"))
    assert "Inner" not in gaps
    assert "RunOutside" not in gaps


@pytest.mark.parametrize("program", ["carries_a_program", "carries_an_effect"])
def test_with_no_answerer_both_runoutside_and_what_it_carries_are_gaps(
    pkg: str, program: str
) -> None:
    # No handler answers RunOutside: nothing runs the carried Program, and it is not dropped either —
    # RunOutside and what it carries are both gaps, even with the Inner handler in the env.
    assert {"RunOutside", "Inner"} <= _gaps(pkg, program, ())
    assert {"RunOutside", "Inner"} <= _gaps(pkg, program, ("inner",))


def test_runoutside_declares_its_program_is_run_by_the_answerer() -> None:
    core = pytest.importorskip("doeff_core_effects")
    from doeff_core_effects._effects import runs_carried_by_answerer_of, runs_carried_of

    assert runs_carried_by_answerer_of(core.RunOutside) == frozenset({"program"})
    # Not also run where performed: the two declarations are two places, never both.
    assert runs_carried_of(core.RunOutside) == frozenset()
