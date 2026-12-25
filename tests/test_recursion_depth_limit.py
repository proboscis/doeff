"""A program that keeps calling itself ends by name while a step budget is armed.

Such a program wakes no task, so the step budget never sees it, and its frames are on the heap, so
Python's recursion limit does not either: before this limit it grew until the process was out of
memory. ``arm_step_budget`` arms the limit together with the budget.

The recursions below stop on their own at ``BOTTOM``, past the limit the tests arm, so a VM that
ignores the limit fails these tests by finishing instead of filling the memory.
"""

from __future__ import annotations

import subprocess
import sys
import textwrap
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest
from doeff_core_effects import (
    RecursionDepthExceeded,
    SchedulerImplementation,
    Spawn,
    Try,
    Wait,
    scheduled,
    try_handler,
)
from doeff_core_effects import _scheduler as scheduler_module
from doeff_core_effects._scheduler import (
    DEFAULT_RECURSION_DEPTH,
    StepBudget,
    arm_step_budget,
    disarm_step_budget,
)

from doeff import EffectBase, K, Program, Resume, do, handler, run, with_handlers

IMPLEMENTATIONS: list[SchedulerImplementation] = ["python", "rust"]

LIMIT_STEPS = 100_000_000
DEPTH = 2_000
BOTTOM = 10_000


@do
def _down(level: int):
    if level == BOTTOM:
        return level
    return (yield _down(level + 1))


@do
def _down_catching(level: int):
    """Every level catches whatever the level below raises and goes on."""
    if level == BOTTOM:
        return level
    try:
        return (yield _down_catching(level + 1))
    except BaseException:
        return level


@do
def _down_under_try(level: int):
    return (yield Try(_down(level)))


@do
def _down_in_a_task(level: int):
    task = yield Spawn(_down(level))
    return (yield Wait(task))


@do
def _ping(level: int):
    if level == BOTTOM:
        return level
    return (yield _pong(level + 1))


@do
def _pong(level: int):
    return (yield _ping(level))


RECURSIONS: list[Callable[[int], Program]] = [
    _down,
    _down_catching,
    _down_under_try,
    _down_in_a_task,
    _ping,
]


class Descend(EffectBase[int]):
    """Go one level further down: its handler runs the next level."""

    def __init__(self, level: int) -> None:
        super().__init__()
        self.level = level


def _run(program: Program, implementation: SchedulerImplementation) -> object:
    return run(try_handler(scheduled(program, implementation=implementation)))


@pytest.fixture
def armed() -> Iterator[Callable[[int], StepBudget]]:
    yield lambda depth: arm_step_budget(LIMIT_STEPS, recursion_depth=depth)
    disarm_step_budget()


@pytest.mark.parametrize("recursion", RECURSIONS, ids=lambda recursion: recursion.__name__)
@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_recursion_past_the_limit_ends_the_run_by_name(
    implementation: SchedulerImplementation,
    recursion: Callable[[int], Program],
    armed: Callable[[int], StepBudget],
) -> None:
    armed(DEPTH)
    with pytest.raises(RecursionDepthExceeded) as raised:
        _run(recursion(0), implementation)
    error = raised.value
    assert (error.depth, error.limit) == (DEPTH + 1, DEPTH)
    assert error.place is not None
    function, file, line = error.place
    assert Path(file).name == Path(__file__).name, error.place
    assert str(error) == (
        f"recursion depth exceeded: {DEPTH + 1} program frames nested without returning, "
        f"limit {DEPTH}, innermost call {function} at {file}:{line}"
    )


def test_the_innermost_call_is_the_recursing_function(armed: Callable[[int], StepBudget]) -> None:
    armed(DEPTH)
    with pytest.raises(RecursionDepthExceeded) as raised:
        run(_down(0))
    assert raised.value.place is not None
    assert raised.value.place[0].endswith("_down"), raised.value.place


@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_recursion_within_the_limit_finishes(
    implementation: SchedulerImplementation, armed: Callable[[int], StepBudget]
) -> None:
    armed(DEPTH)
    assert _run(_down(BOTTOM - DEPTH // 2), implementation) == BOTTOM


def test_a_run_after_the_error_is_judged_afresh(armed: Callable[[int], StepBudget]) -> None:
    armed(DEPTH)
    with pytest.raises(RecursionDepthExceeded):
        run(_down(0))
    assert run(_down(BOTTOM - 10)) == BOTTOM


def test_a_disarmed_budget_limits_no_recursion(armed: Callable[[int], StepBudget]) -> None:
    armed(DEPTH)
    disarm_step_budget()
    assert run(_down(0)) == BOTTOM


def test_the_limit_is_armed_without_being_asked_for() -> None:
    try:
        assert arm_step_budget(LIMIT_STEPS).recursion_depth == DEFAULT_RECURSION_DEPTH == 100_000
    finally:
        disarm_step_budget()


def test_a_depth_that_is_not_positive_is_refused() -> None:
    with pytest.raises(ValueError, match="recursion depth must be a positive number"):
        arm_step_budget(LIMIT_STEPS, recursion_depth=0)


def test_an_extension_without_the_limit_refuses_the_whole_budget(monkeypatch: pytest.MonkeyPatch) -> None:
    """Neither limit is armed: a budget that silently lacks one would let the run it is for go on."""
    monkeypatch.delattr(scheduler_module.native, "_set_recursion_depth_limit")
    with pytest.raises(ImportError, match="rebuild the Rust extension"):
        arm_step_budget(LIMIT_STEPS)
    assert scheduler_module._armed_step_budget is None


ENDLESS = textwrap.dedent(
    """
    import resource, sys
    from doeff import do, run
    from doeff_core_effects import RecursionDepthExceeded
    from doeff_core_effects._scheduler import arm_step_budget

    @do
    def endless(level):
        return (yield endless(level + 1))

    arm_step_budget(3_400_000)
    try:
        run(endless(0))
    except RecursionDepthExceeded as error:
        print(str(error))
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    print(peak // 1024 if sys.platform != "darwin" else peak // 1024**2)
    """
)


def test_an_endless_recursion_ends_before_it_fills_the_memory() -> None:
    """At the default limit, writing the error included, the process stays under 700 MiB."""
    answer = subprocess.run([sys.executable, "-c", ENDLESS], capture_output=True, text=True, timeout=120, check=True)
    message, peak_mib = answer.stdout.splitlines()
    assert "limit 100000, innermost call" in message, message
    assert int(peak_mib) <= 700, answer.stdout


@handler
def _descending(effect: Descend, k: K):
    return (yield Resume(k, (yield _through_a_handler(effect.level + 1))))


@do
def _through_a_handler(level: int):
    """Each level runs under a handler of its own, so each level is on fibers of its own."""
    if level == BOTTOM:
        return level
    return (yield with_handlers([_descending], _descend(level)))


@do
def _descend(level: int):
    return (yield Descend(level))


def test_a_recursion_through_handlers_ends_by_name(armed: Callable[[int], StepBudget]) -> None:
    armed(DEPTH)
    with pytest.raises(RecursionDepthExceeded):
        run(_through_a_handler(0))
