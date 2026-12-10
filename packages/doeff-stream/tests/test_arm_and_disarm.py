"""``Arm`` / ``Disarm``: a step sets and takes back a deadline of its fold without a ``Run``.

- The deadline of an ``Arm`` comes back to the step as ``TimerFired(tag)`` at its instant, and no run end comes with
  it (no task was started).
- A ``Disarm`` keeps its ``TimerFired`` from coming.
- Two folds on one bus and one timer handler, arming the same tag: each gets its own deadline only.
- Each of the three for a plain step and for a step that answers a Program.
- A deadline the step took back (``Disarm``) or set again (``Arm`` of a tag still set) never reaches the step through
  its old ``TimerFired``, even one that already sat in the fold's queue; the new deadline rings once, at its own instant.
- The fold refuses an ``Arm`` without ``timers()`` among its sources, and disarms the deadlines still set when it ends.
- The replay carries ``Arm`` / ``Disarm`` in its effects and tells the tags still set.
"""

from collections.abc import Callable
from dataclasses import dataclass
from datetime import datetime, timedelta

import pytest
from doeff_core_effects import Spawn, Wait
from doeff_events import (
    ArmedTimers,
    EventBus,
    Publish,
    TimerFired,
    subscribed_event_handler,
    timer_handler,
)
from doeff_stream import (
    Answered,
    Arm,
    Clocked,
    Disarm,
    Finish,
    Inputs,
    Next,
    Run,
    merge,
    subscribe,
    timers,
)
from doeff_time import Delay, GetTime
from stream_test_support import T0, Kick, folded, on_bus, replay, run_on_sim, simulate_fold

from doeff import Program, do

Seen = tuple[object, ...]
Step = Callable[[Seen, object], "Next[Seen] | Program[Next[Seen]]"]


def as_program(step: Callable[[Seen, object], Next[Seen]]) -> Step:
    """``step`` as a step that answers a Program composing another Program (the shape of a defk reducer)."""

    @do
    def answer(seen: Seen, event: object):
        return step(seen, event)

    @do
    def program_step(seen: Seen, event: object):
        return (yield answer(seen, event))

    return program_step


def plain(step: Callable[[Seen, object], Next[Seen]]) -> Step:
    return step


SHAPES = pytest.mark.parametrize("shaped", [plain, as_program], ids=["plain", "program"])

INPUTS = merge(subscribe(Kick), timers())


@do
def _then_time(body: Program[object]):
    """``body``'s value and the clock's time once it answered."""
    value = yield body
    return value, (yield GetTime())


@dataclass(frozen=True)
class _Kicked:
    """What the fold answered, and the time it answered at."""

    value: object
    at: datetime


def _kicked_with_time(step: Step, inputs: Inputs) -> _Kicked:
    """``kicked``, and the time the fold answered at."""

    @do
    def kick_then():
        task = yield Spawn(folded(step, (), inputs))
        yield Delay(1.0)
        yield Publish(Kick())
        return (yield Wait(task))

    answered = run_on_sim(on_bus(EventBus(), "host", inputs, _then_time(kick_then())))
    assert isinstance(answered, tuple)
    value, at = answered
    assert isinstance(at, datetime)
    return _Kicked(value, at)


@SHAPES
def test_the_deadline_of_an_arm_comes_back_as_timer_fired(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        seen = (*seen, event)
        match event:
            case Kick():
                return Next(seen, (Arm("deadline", T0 + timedelta(minutes=5)),))
            case TimerFired(tag="deadline"):
                return Next(seen, (Finish(seen),))
            case _:
                return Next(seen)

    kicked = _kicked_with_time(shaped(step), INPUTS)
    # No run end among the inputs: the deadline was set without a task.
    assert kicked.value == (Kick(), TimerFired("deadline"))
    assert kicked.at == T0 + timedelta(minutes=5)


@SHAPES
def test_a_disarmed_deadline_does_not_come(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        seen = (*seen, event)
        match event:
            case Kick():
                return Next(
                    seen,
                    (
                        Arm("late", T0 + timedelta(minutes=5)),
                        Arm("early", T0 + timedelta(minutes=1)),
                    ),
                )
            case TimerFired(tag="early"):
                return Next(seen, (Disarm("late"), Arm("end", T0 + timedelta(minutes=10))))
            case TimerFired(tag="end"):
                return Next(seen, (Finish(seen),))
            case _:
                return Next(seen)

    assert simulate_fold(shaped(step), (), INPUTS, events=(Kick(),), start_time=T0) == (
        Kick(),
        TimerFired("early"),
        TimerFired("end"),
    )


@SHAPES
def test_the_deadline_of_another_fold_does_not_reach_the_step(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    # Both folds arm the tag "end" in the one timer handler: each gets its own deadline, at its own instant.
    def ending_at(minutes: int) -> Callable[[Seen, object], Next[Seen]]:
        def step(seen: Seen, event: object) -> Next[Seen]:
            seen = (*seen, event)
            match event:
                case Kick():
                    return Next(seen, (Arm("end", T0 + timedelta(minutes=minutes)),))
                case TimerFired(tag="end"):
                    return Next(seen, (Finish(seen),))
                case _:
                    return Next(seen)

        return step

    bus = EventBus()

    @do
    def both():
        first = yield Spawn(
            subscribed_event_handler(bus, "first", INPUTS.event_types)(
                _then_time(folded(shaped(ending_at(5)), (), INPUTS))
            )
        )
        second = yield Spawn(
            subscribed_event_handler(bus, "second", INPUTS.event_types)(
                _then_time(folded(shaped(ending_at(10)), (), INPUTS))
            )
        )
        yield Delay(1.0)
        yield Publish(Kick())
        return ((yield Wait(first)), (yield Wait(second)))

    publisher = subscribed_event_handler(bus, "publisher")
    assert run_on_sim(publisher(timer_handler()(both()))) == (
        ((Kick(), TimerFired("end")), T0 + timedelta(minutes=5)),
        ((Kick(), TimerFired("end")), T0 + timedelta(minutes=10)),
    )


@do
def _sleeping():
    """A program that takes two virtual minutes: the fold, running it inline, takes no input meanwhile, so a deadline
    due inside it is fired onto the bus and waits in the fold's queue."""
    yield Delay(120.0)


@do
def _poking():
    """A program (a spawned run) that publishes one ``Kick`` ten seconds after it starts."""
    yield Delay(10.0)
    yield Publish(Kick())


@SHAPES
def test_a_deadline_that_fired_into_the_queue_does_not_reach_a_step_that_disarmed_it(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        seen = (*seen, event)
        match event:
            case Kick():
                return Next(
                    seen, (Arm("t", T0 + timedelta(minutes=1)), Run("sleep", _sleeping(), inline=True))
                )
            case Answered():  # the deadline "t" fired meanwhile: its TimerFired waits in the queue
                return Next(seen, (Disarm("t"), Arm("end", T0 + timedelta(minutes=10))))
            case TimerFired(tag="end"):
                return Next(seen, (Finish(seen),))
            case _:
                return Next(seen)

    assert simulate_fold(shaped(step), (), INPUTS, events=(Kick(),), start_time=T0) == (
        Kick(),
        Answered("sleep", None),
        TimerFired("end"),
    )


@SHAPES
def test_the_old_deadline_of_a_tag_set_again_does_not_reach_the_step(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        match event:
            case Clocked(input=Kick()):
                return Next(
                    (*seen, event),
                    (Arm("t", T0 + timedelta(minutes=1)), Run("sleep", _sleeping(), inline=True)),
                )
            case Clocked(input=Answered()):  # the first "t" fired meanwhile; set the tag again
                return Next((*seen, event), (Arm("t", T0 + timedelta(minutes=10)),))
            case Clocked(input=TimerFired(tag="t")):
                return Next((*seen, event), (Arm("end", T0 + timedelta(minutes=20)),))
            case Clocked(input=TimerFired(tag="end")):
                return Next((*seen, event), (Finish((*seen, event)),))
            case _:
                return Next((*seen, event))

    seen = simulate_fold(shaped(step), (), INPUTS, events=(Kick(),), start_time=T0, clocked=True)
    assert isinstance(seen, tuple)
    # The new deadline reaches the step once, at its own instant; the old one never.
    assert [(e.at, e.input) for e in seen if isinstance(e, Clocked)] == [
        (T0, Kick()),
        (T0 + timedelta(minutes=2), Answered("sleep", None)),
        (T0 + timedelta(minutes=10), TimerFired("t")),
        (T0 + timedelta(minutes=20), TimerFired("end")),
    ]


@SHAPES
def test_a_disarm_after_a_tag_was_set_again_keeps_the_new_deadline_from_ringing(
    shaped: Callable[[Callable[[Seen, object], Next[Seen]]], Step],
) -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        seen = (*seen, event)
        match event:
            case Kick() if seen.count(Kick()) == 1:
                return Next(
                    seen, (Arm("t", T0 + timedelta(minutes=1)), Run("sleep", _sleeping(), inline=True))
                )
            case Answered(key="sleep"):  # the first "t" fired meanwhile; set the tag again, and get a second Kick
                return Next(seen, (Arm("t", T0 + timedelta(minutes=10)), Run("poke", _poking())))
            case Kick():  # after the old "t" sat in the queue: the step takes the new deadline back
                return Next(seen, (Disarm("t"), Arm("end", T0 + timedelta(minutes=20))))
            case TimerFired(tag="end"):
                return Next(seen, (Finish(seen),))
            case _:
                return Next(seen)

    seen = simulate_fold(shaped(step), (), INPUTS, events=(Kick(),), start_time=T0)
    assert isinstance(seen, tuple)
    assert not [event for event in seen if event == TimerFired("t")]
    assert seen[-1] == TimerFired("end")


def test_an_arm_without_timers_among_the_sources_is_refused() -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        return Next(seen, (Arm("deadline", T0 + timedelta(minutes=5)),))

    with pytest.raises(ValueError, match="without timers"):
        simulate_fold(step, (), merge(subscribe(Kick)), events=(Kick(),), start_time=T0)


def test_the_fold_disarms_the_deadlines_still_set_when_it_ends() -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        return Next(
            seen,
            (Arm("left", T0 + timedelta(minutes=5)), Disarm("never-armed"), Finish("done")),
        )

    @do
    def kick_then_list():
        task = yield Spawn(folded(step, (), INPUTS))
        yield Delay(1.0)
        yield Publish(Kick())
        value = yield Wait(task)
        return value, (yield ArmedTimers())

    assert run_on_sim(on_bus(EventBus(), "host", INPUTS, kick_then_list())) == ("done", ())


def test_an_arm_takes_a_timezone_aware_datetime() -> None:
    with pytest.raises(ValueError, match="timezone-aware"):
        Arm("deadline", datetime(2026, 1, 1))  # noqa: DTZ001 — the naive datetime under test
    with pytest.raises(TypeError, match="takes a datetime"):
        Arm("deadline", 5)  # type: ignore[arg-type]  # the check under test


def test_replay_carries_arm_and_disarm_and_tells_the_tags_still_set() -> None:
    def step(seen: Seen, event: object) -> Next[Seen]:
        match event:
            case Kick():
                return Next(
                    seen,
                    (Arm("a", T0 + timedelta(minutes=1)), Arm("b", T0 + timedelta(minutes=2))),
                )
            case TimerFired(tag="a"):
                return Next(seen, (Disarm("b"), Arm("c", T0 + timedelta(minutes=3))))
            case _:
                return Next(seen)

    trace = replay(step, (), [Kick(), TimerFired("a")])
    assert trace.effects == (
        Arm("a", T0 + timedelta(minutes=1)),
        Arm("b", T0 + timedelta(minutes=2)),
        Disarm("b"),
        Arm("c", T0 + timedelta(minutes=3)),
    )
    assert trace.armed == frozenset({"c"})
    assert replay(step, (), [Kick()]).armed == frozenset({"a", "b"})
