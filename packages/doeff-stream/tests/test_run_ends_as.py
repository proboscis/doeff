"""``Run(…, ends_as=…)``: the end of a run is published as the ``RunEnded`` subclass the step names.

A handler of the fold's wait that picks the next event by its type (a priority level of the queue) can take the ends of
chosen runs ahead of the events queued before them only if their bus event has a type of its own. Counterexamples
these checks name: a runtime that publishes every end as ``RunEnded`` whatever the run named (the runner's and the
watcher's end are plain ``RunEnded``); a runtime that does not read a subclass as the run's end (the step never gets
the end of a run with ``ends_as`` and the fold waits for it forever); a ``Run`` that takes a type its end is never
published as.
"""

from dataclasses import dataclass
from datetime import timedelta

import pytest
from doeff_core_effects import Cancel, Spawn, TaskCancelledError, TaskPriority
from doeff_events import ArmTimer, EventBus, Publish, TimerFired, WaitForEvents
from doeff_stream import Answered, Cancelled, CancelRun, Finish, Next, Run, merge, subscribe, timers
from doeff_stream._fold import _reported, _watch_cancelled
from doeff_stream._source import RunEnded
from stream_test_support import T0, Kick, Started, forever, on_bus, run_on_sim, simulate_fold

from doeff import do

QUIET = "quiet"


@dataclass(frozen=True)
class UrgentEnded(RunEnded):
    """The end of a run the step wants taken ahead of the queue."""


@do
def answers(value: object):
    return value


@do
def starts_then_waits(key: str):
    yield Publish(Started(key))
    return (yield forever())


def test_a_runner_publishes_its_end_as_the_named_type() -> None:
    origin = object()
    mark = object()

    @do
    def program():
        yield _reported(origin, mark, "r", answers(5), UrgentEnded)
        return (yield WaitForEvents(RunEnded, Started))

    (ended,) = run_on_sim(on_bus(EventBus(), "host", merge(subscribe(Started)), program()))
    assert type(ended) is UrgentEnded
    assert ended.mark is mark
    assert ended.end == Answered("r", 5)


def test_the_watcher_of_a_cancelled_run_publishes_its_end_as_the_named_type() -> None:
    origin = object()
    mark = object()

    @do
    def program():
        runner = yield Spawn(starts_then_waits("r"), priority=TaskPriority.IDLE)
        yield Cancel(runner)
        yield _watch_cancelled(origin, mark, "r", runner, UrgentEnded)
        return (yield WaitForEvents(RunEnded, Started))

    (ended,) = run_on_sim(on_bus(EventBus(), "host", merge(subscribe(Started)), program()))
    assert type(ended) is UrgentEnded
    assert isinstance(ended.end.error, TaskCancelledError)


def _recording(first_effects: tuple, expected_ends: int):
    def step(seen: tuple, event: object) -> Next[tuple]:
        seen = (*seen, event)
        if len(seen) == 1:
            return Next(seen, first_effects)
        if isinstance(event, Started):
            return Next(seen, (CancelRun(event.key),))
        if isinstance(event, TimerFired) and event.tag == QUIET:
            return Next(seen, (Finish(seen),))
        ends = [e for e in seen if isinstance(e, Answered | Cancelled)]
        if isinstance(event, Answered | Cancelled) and len(ends) == expected_ends:
            return Next(seen, (Run(QUIET, ArmTimer(QUIET, T0 + timedelta(hours=1))),))
        return Next(seen)

    return step


def test_the_step_gets_one_end_of_a_run_with_a_named_end_type() -> None:
    # The fold reads the subclass as the run's end: one Answered for the run that answers, one Cancelled for the
    # run the step cancels once it started — no end is lost and none comes twice.
    runs = (Run("a", answers(3), ends_as=UrgentEnded), Run("c", starts_then_waits("c"), ends_as=UrgentEnded))
    seen = simulate_fold(
        _recording(runs, 2), (), merge(subscribe(Kick, Started), timers()), events=(Kick(),), start_time=T0
    )
    ends = [e for e in seen if isinstance(e, Answered | Cancelled) and e.key != QUIET]
    assert sorted(ends, key=lambda e: e.key) == [Answered("a", 3), Cancelled("c")]


@pytest.mark.parametrize("wrong", [Answered, int, "RunEnded", object()])
def test_a_run_refuses_an_end_type_that_is_not_a_run_ended(wrong: object) -> None:
    with pytest.raises(TypeError, match="ends_as"):
        Run("r", answers(1), ends_as=wrong)
