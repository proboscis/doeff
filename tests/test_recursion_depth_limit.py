"""A program that keeps calling itself ends by name while a step budget is armed.

Such a program wakes no task, so the step budget never sees it, and its frames are on the heap, so
Python's recursion limit does not either: before this limit it grew until the process was out of
memory. ``arm_step_budget`` arms the limit together with the budget. A second limit, on the fibers a
run holds at a time, ends the runaways that never nest deep on one fiber.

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
    CompletePromise,
    CreatePromise,
    Gather,
    LiveFibersExceeded,
    Promise,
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
    DEFAULT_LIVE_FIBERS,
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
        budget = arm_step_budget(LIMIT_STEPS)
        assert budget.recursion_depth == DEFAULT_RECURSION_DEPTH == 100_000
        assert budget.live_fibers == DEFAULT_LIVE_FIBERS == 200_000
    finally:
        disarm_step_budget()


def test_a_limit_that_is_not_positive_is_refused() -> None:
    with pytest.raises(ValueError, match="recursion depth must be a positive number"):
        arm_step_budget(LIMIT_STEPS, recursion_depth=0)
    with pytest.raises(ValueError, match="live fibers must be a positive number"):
        arm_step_budget(LIMIT_STEPS, live_fibers=0)


def test_an_extension_without_the_limit_refuses_the_whole_budget(monkeypatch: pytest.MonkeyPatch) -> None:
    """Neither limit is armed: a budget that silently lacks one would let the run it is for go on."""
    monkeypatch.delattr(scheduler_module.native, "_set_run_limits")
    with pytest.raises(ImportError, match="rebuild the Rust extension"):
        arm_step_budget(LIMIT_STEPS)
    assert scheduler_module._armed_step_budget is None


ENDLESS = textwrap.dedent(
    """
    import resource, sys
    from doeff import EffectBase, K, do, handler, run, with_handlers
    from doeff_core_effects import LiveFibersExceeded, RecursionDepthExceeded
    from doeff_core_effects._scheduler import arm_step_budget

    @do
    def endless(level):
        return (yield endless(level + 1))

    class Never(EffectBase[int]):
        pass

    @handler
    def never(effect: Never, k: K):
        yield effect

    @do
    def endless_under_handlers(level):
        return (yield with_handlers([never], endless_under_handlers(level + 1)))

    arm_step_budget(3_400_000)
    try:
        run({program}(0))
    except (LiveFibersExceeded, RecursionDepthExceeded) as error:
        print(str(error))
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    print(peak // 1024 if sys.platform != "darwin" else peak // 1024**2)
    """
)


@pytest.mark.parametrize(
    ("program", "limit"), [("endless", "limit 100000"), ("endless_under_handlers", "limit 200000")]
)
def test_an_endless_recursion_ends_before_it_fills_the_memory(program: str, limit: str) -> None:
    """At the default limit, writing the error included, the process stays under 700 MiB."""
    script = ENDLESS.replace("{program}", program)
    answer = subprocess.run([sys.executable, "-c", script], capture_output=True, text=True, timeout=120, check=True)
    message, peak_mib = answer.stdout.splitlines()
    assert f"{limit}, innermost call {program} at" in message, message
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


LIVE_FIBERS = 200
# Where the programs below start: 250 levels hold at least 250 fibers. The invariant checks these tests run under
# walk every fiber at every step, so more levels would only make the tests slow.
START = BOTTOM - 250


@pytest.fixture
def few_fibers() -> Iterator[None]:
    """At most ``LIVE_FIBERS`` fibers at a time, and frames nested as deep as any recursion here goes."""
    arm_step_budget(LIMIT_STEPS, recursion_depth=10 * BOTTOM, live_fibers=LIVE_FIBERS)
    yield
    disarm_step_budget()


class Unused(EffectBase[int]):
    """No program performs it: its handler only stands between two levels."""


@handler
def _unused(effect: Unused, k: K):
    yield effect


@do
def _down_under_handlers(level: int):
    """Each level installs a handler for the level below, so no fiber holds more than a few frames."""
    if level == BOTTOM:
        return level
    return (yield with_handlers([_unused], _down_under_handlers(level + 1)))


@do
def _down_under_try_each(level: int):
    """Each level catches with ``Try``, which reinstalls the handlers around the level below."""
    if level == BOTTOM:
        return level
    return (yield Try(_down_under_try_each(level + 1))).value


@do
def _tasks_held_at_once(level: int):
    """Every task waits on one promise, so all of them are held until the last one completes it."""
    promise = yield CreatePromise()
    tasks = []
    for _ in range(level, BOTTOM):
        tasks.append((yield Spawn(_wait_for(promise))))
    tasks.append((yield Spawn(_complete(promise))))
    yield Gather(*tasks)
    return BOTTOM


@do
def _wait_for(promise: Promise[int]):
    return (yield Wait(promise.future))


@do
def _complete(promise: Promise[int]):
    yield CompletePromise(promise, BOTTOM)


# Each program with the file of the innermost call where it passes the limit. ``Try`` runs its program inside
# doeff's own handler, and a task that is only starting is in no call yet.
THIS_FILE = Path(__file__).name
HOLDING_FIBERS: dict[Callable[[int], Program], str | None] = {
    _down_under_handlers: THIS_FILE,
    _down_under_try_each: "_handlers.py",
    _tasks_held_at_once: None,
    _through_a_handler: THIS_FILE,
}


@pytest.mark.parametrize(
    ("program", "file"), HOLDING_FIBERS.items(), ids=[program.__name__ for program in HOLDING_FIBERS]
)
@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_run_that_holds_too_many_fibers_ends_by_name(
    implementation: SchedulerImplementation, program: Callable[[int], Program], file: str | None, few_fibers: None
) -> None:
    with pytest.raises(LiveFibersExceeded) as raised:
        _run(program(START), implementation)
    error = raised.value
    assert error.limit == LIVE_FIBERS
    assert error.live > LIVE_FIBERS
    assert (error.place and Path(error.place[1]).name) == file, error.place
    where = "" if error.place is None else f", innermost call {error.place[0]} at {error.place[1]}:{error.place[2]}"
    assert str(error).startswith(
        f"live fibers exceeded: {error.live} fibers held at a time, limit {LIVE_FIBERS}{where} (a program that"
    )


@pytest.mark.parametrize("program", HOLDING_FIBERS, ids=lambda program: program.__name__)
@pytest.mark.parametrize("implementation", IMPLEMENTATIONS)
def test_a_run_that_holds_few_fibers_finishes(
    implementation: SchedulerImplementation, program: Callable[[int], Program], few_fibers: None
) -> None:
    assert _run(program(BOTTOM - 20), implementation) == BOTTOM


@do
def _handlers_one_after_another():
    for _ in range(3 * LIVE_FIBERS):
        yield with_handlers([_unused], _down(BOTTOM))
    return BOTTOM


def test_fibers_that_were_freed_are_not_counted(few_fibers: None) -> None:
    """The run installs three times the limit in all and holds a few at a time."""
    assert run(_handlers_one_after_another()) == BOTTOM


def test_a_run_after_too_many_fibers_is_judged_afresh(few_fibers: None) -> None:
    with pytest.raises(LiveFibersExceeded):
        run(_down_under_handlers(START))
    assert run(_down_under_handlers(BOTTOM - 20)) == BOTTOM


def test_a_disarmed_budget_limits_no_fibers(few_fibers: None) -> None:
    disarm_step_budget()
    assert run(_down_under_handlers(START)) == BOTTOM
