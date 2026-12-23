"""The sends of one wrapped body go to the broker at once, up to the wrapper's limit, and a gap still comes first.

Until 2026-12-23 every send of a body went through one exit, one at a time. On a machine where one send took about
0.3 s, 35 tasks publishing together waited 10.5 s for the last answer (agora's turn-host: a median of 10.6 s of every
turn start was that queue). Now (ADR-DOE-EVENTS-002 R5 / R7):

- a channel with no gap marked has no exit: its sends run together, on one channel as on many;
- the wrapper sends at most ``sends_at_once`` notices at a time (16 to 32, 16 unless told otherwise), so the broker
  client's pool of connections is not used up;
- a channel with a gap marked tells it first: every send of that channel that has not begun yet waits for the gap;
- a send that raises or is cancelled, running or queued, gives its place back.

Time is virtual: a layer under the wrapper makes each notice take ``SEND_SECONDS`` and counts how many are inside it.

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

from collections.abc import Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Final, final

import pytest
from doeff_core_effects import (
    Cancel,
    CompletePromise,
    CreatePromise,
    Gather,
    Promise,
    Spawn,
    Task,
    TaskCancelledError,
    Wait,
)
from doeff_events import (
    Announce,
    AwaitBrokerBack,
    BrokerUnreachable,
    Drop,
    EventBus,
    MarkGap,
    MemoryBroker,
    NoticeDropped,
    NoticeGapMarked,
    NoticeGapTold,
    NoticeRoute,
    NoticeSent,
    Publish,
    PublishGap,
    TakeHandover,
    cut_broker,
    memory_notice_handler,
    notice_events_handler,
    restore_broker,
    subscribed_event_handler,
)
from doeff_time import Delay, GetTime
from notice_law_support import T0, run_on_virtual_clock

from doeff import K, Pass, Program, Resume, do
from doeff import handler as program_handler

if TYPE_CHECKING:
    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

SEND_SECONDS: Final = 0.3
SENDS: Final = 35


@dataclass(frozen=True)
class Told:
    """An event of these tests: ``n`` tells it apart, ``channel`` is where it travels."""

    n: int
    channel: str = "one"


@dataclass(frozen=True)
class Stale:
    """An event whose route keeps nothing when the broker cannot take it."""

    n: int
    channel: str = "one"


def _routes(when_unsent: MarkGap | None = None) -> "tuple[NoticeRoute[object], ...]":
    """The routes of a body that only sends (the channel comes from the event)."""
    return (
        NoticeRoute(
            event_type=Told,
            wire_name="told",
            channel=lambda event: event.channel,
            encode=lambda event: str(event.n),
            decode=lambda body: Told(int(body)),
            when_unsent=when_unsent if when_unsent is not None else MarkGap(),
        ),
        NoticeRoute(
            event_type=Stale,
            wire_name="stale",
            channel=lambda event: event.channel,
            encode=lambda event: str(event.n),
            decode=lambda body: Stale(int(body)),
            when_unsent=Drop(),
        ),
    )


@final
class Line:
    """The line to the broker under the wrapper: how many notices are on it, the most there were, and what began and
    ended on it, in order (``("begin" | "end" | "refused", channel, body or "gap")``)."""

    __slots__ = ("_mut_away", "_mut_failing", "_mut_gap_seconds", "_mut_inside", "_mut_log", "_mut_peak", "_mut_waits")

    def __init__(self) -> None:
        """Start idle, with the broker taking everything."""
        self._mut_inside = 0
        self._mut_peak = 0
        self._mut_log: tuple[tuple[str, str, str], ...] = ()
        # The bodies the line refuses (as an unreachable broker) and the ones it raises for.
        self._mut_away: frozenset[str] = frozenset()
        self._mut_failing: frozenset[str] = frozenset()
        self._mut_gap_seconds = SEND_SECONDS
        # How many waits for the broker's return were asked.
        self._mut_waits = 0

    def noted(self, what: str, notice: Announce) -> None:
        """Write one line of the log."""
        self._mut_log = (*self._mut_log, (what, notice.channel, "gap" if notice.is_gap else notice.body))


def _takes_time(line: Line) -> "ProgramHandler":
    """The layer under the wrapper: each notice takes ``SEND_SECONDS`` and is then refused, failed or passed on."""

    @do
    def handler(effect: Announce, k: K) -> "EffectGenerator[object]":
        """Hold the notice on the line for its time."""
        line._mut_inside += 1
        line._mut_peak = max(line._mut_peak, line._mut_inside)
        line.noted("begin", effect)
        try:
            yield Delay(line._mut_gap_seconds if effect.is_gap else SEND_SECONDS)
        except Exception:
            line._mut_inside -= 1
            raise
        line._mut_inside -= 1
        name = "gap" if effect.is_gap else effect.body
        if name in line._mut_away:
            line.noted("refused", effect)
            return (yield Resume(k, BrokerUnreachable(f"no way for {name}")))
        if name in line._mut_failing:
            raise RuntimeError(f"the line broke for {name}")
        line.noted("end", effect)
        yield Pass(effect, k)
        return None

    return program_handler(handler)


def _return_told(line: Line, back: "Promise[None] | None" = None) -> "ProgramHandler":
    """The layer that answers the wait for the broker's return once ``back`` is completed (``None`` = never)."""

    @do
    def handler(effect: AwaitBrokerBack, k: K) -> "EffectGenerator[object]":
        """Count the wait and hold it."""
        line._mut_waits += 1
        promise: Promise[None] = back if back is not None else (yield CreatePromise())
        yield Wait(promise.future)
        return (yield Resume(k, None))

    return program_handler(handler)


def _sender(
    line: Line, body: "Program[object]", back: "Promise[None] | None" = None, *, limit: int | None = None
) -> "Program[object]":
    """``body`` under a wrapper that only sends, over the line (``limit`` = its ``sends_at_once``, or the default)."""
    wrapper = (
        notice_events_handler("sender", _routes())
        if limit is None
        else notice_events_handler("sender", _routes(), sends_at_once=limit)
    )
    queue = subscribed_event_handler(EventBus(), "sender")
    return queue(memory_notice_handler(MemoryBroker())(_return_told(line, back)(_takes_time(line)(wrapper(body)))))


@do
def _seconds() -> "EffectGenerator[float]":
    """The virtual seconds since the test began."""
    now = yield GetTime()
    return (now - T0).total_seconds()


@do
def _published(event: object) -> "EffectGenerator[object]":
    """One task: publish ``event`` and answer what ``Publish`` answered."""
    return (yield Publish(event))


@do
def _together(events: "tuple[object, ...]") -> "EffectGenerator[tuple[object, ...]]":
    """Publish every event from a task of its own; answer their answers in the order of ``events``."""
    tasks: tuple[Task[object], ...] = ()
    for event in events:
        tasks = (*tasks, (yield Spawn(_published(event))))
    return tuple((yield Gather(*tasks)))


def _on_one_channel(n: int) -> Told:
    return Told(n)


def _on_its_own_channel(n: int) -> Told:
    return Told(n, channel=f"channel-{n}")


def _dropped_when_unsent(n: int) -> Stale:
    return Stale(n)


# --- how long, and how many at once ---------------------------------------------------------------------------------


@pytest.mark.parametrize("event_of", [_on_one_channel, _on_its_own_channel, _dropped_when_unsent])
def test_35_sends_take_three_rounds_and_never_more_than_16_at_once(event_of: Callable[[int], object]) -> None:
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        answers = yield _together(tuple(event_of(n) for n in range(SENDS)))
        return (answers, (yield _seconds()))

    answers, seconds = run_on_virtual_clock(_sender(line, body()))
    print(f"measured {event_of.__name__}: {SENDS} sends of {SEND_SECONDS} s took {seconds:.1f} s, at most {line._mut_peak} at once")
    assert all(isinstance(answer, NoticeSent) for answer in answers), answers
    assert (round(seconds, 6), line._mut_peak) == (0.9, 16)


@pytest.mark.parametrize("event_of", [_on_one_channel, _on_its_own_channel])
def test_the_limit_is_the_wrappers_argument(event_of: Callable[[int], object]) -> None:
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        yield _together(tuple(event_of(n) for n in range(SENDS)))
        return (yield _seconds())

    seconds = run_on_virtual_clock(_sender(line, body(), limit=32))
    assert (round(seconds, 6), line._mut_peak) == (0.6, 32)


@pytest.mark.parametrize("limit", [0, 15, 33, 100, True, 16.0])
def test_a_limit_outside_16_to_32_is_refused_when_the_wrapper_is_built(limit: object) -> None:
    with pytest.raises((TypeError, ValueError), match="sends_at_once"):
        notice_events_handler("sender", _routes(), sends_at_once=limit)


def test_what_one_task_publishes_in_turn_leaves_in_that_order() -> None:
    # Readers that take the last value they received (agora's host reports) rest on this: only the sends of
    # different tasks lost their order.
    line = Line()

    @do
    def body() -> "EffectGenerator[None]":
        others = yield Spawn(_together(tuple(Told(100 + n) for n in range(SENDS))))
        for n in range(10):
            yield Publish(Told(n))
        yield Wait(others)

    run_on_virtual_clock(_sender(line, body()))
    own = tuple(name for what, _, name in line._mut_log if what == "end" and int(name) < 100)
    assert own == tuple(str(n) for n in range(10)), own


# --- a place is always given back ------------------------------------------------------------------------------------


@do
def _refusing_to_fall(event: object) -> "EffectGenerator[str]":
    """One task: publish ``event`` and answer how it ended (a raise is told, not raised)."""
    try:
        yield Publish(event)
    except TaskCancelledError:
        raise
    except RuntimeError as error:
        return str(error)
    return "sent"


@do
def _afterwards(line: Line) -> "EffectGenerator[tuple[float, int]]":
    """Publish ``SENDS`` more together: how long they took and the most at once (all places are free ⇔ 0.9 s, 16)."""
    began = yield _seconds()
    line._mut_peak = 0
    yield _together(tuple(Told(1000 + n) for n in range(SENDS)))
    return (round((yield _seconds()) - began, 6), line._mut_peak)


def test_sends_that_raise_give_their_places_back() -> None:
    line = Line()
    line._mut_failing = frozenset(str(n) for n in range(SENDS))

    @do
    def body() -> "EffectGenerator[object]":
        tasks: tuple[Task[str], ...] = ()
        for n in range(SENDS):
            tasks = (*tasks, (yield Spawn(_refusing_to_fall(Told(n)))))
        fell = tuple((yield Gather(*tasks)))
        return (fell, (yield _afterwards(line)))

    fell, after = run_on_virtual_clock(_sender(line, body()))
    assert fell == tuple(f"the line broke for {n}" for n in range(SENDS)), fell
    assert after == (0.9, 16), after


@pytest.mark.parametrize("cancelled", [range(16), range(16, SENDS), range(SENDS)], ids=["running", "queued", "both"])
def test_cancelled_sends_give_their_places_back(cancelled: range) -> None:
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        tasks: tuple[Task[object], ...] = ()
        for n in range(SENDS):
            tasks = (*tasks, (yield Spawn(_published(Told(n)))))
        yield Delay(SEND_SECONDS / 2)
        for n in cancelled:
            yield Cancel(tasks[n])
        for n, task in enumerate(tasks):
            if n not in cancelled:
                assert isinstance((yield Wait(task)), NoticeSent), n
        return (yield _afterwards(line))

    assert run_on_virtual_clock(_sender(line, body())) == (0.9, 16)
    assert line._mut_inside == 0


def test_a_send_cancelled_as_it_is_handed_a_place_hands_it_on() -> None:
    # The cancel lands in the same instant the places are handed over (the first 16 end at 0.3 s).
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        tasks: tuple[Task[object], ...] = ()
        for n in range(SENDS):
            tasks = (*tasks, (yield Spawn(_published(Told(n)))))
        yield Wait(tasks[0])
        for task in tasks[16:]:
            yield Cancel(task)
        yield Delay(1.0)
        return (yield _afterwards(line))

    assert run_on_virtual_clock(_sender(line, body())) == (0.9, 16)


# --- a gap comes first on its channel --------------------------------------------------------------------------------


def _began_between(line: Line, channel: str) -> tuple[str, ...]:
    """The notices of ``channel`` that began after its first refusal and before a gap notice of it was taken."""
    log = tuple((what, name) for what, where, name in line._mut_log if where == channel)
    refused = next(at for at, (what, _) in enumerate(log) if what == "refused")
    told = next(at for at, line_ in enumerate(log) if line_ == ("end", "gap"))
    return tuple(name for what, name in log[refused:told] if what == "begin" and name != "gap")


def test_every_send_not_begun_yet_waits_for_the_gap_of_its_channel() -> None:
    # 16 sends run and 19 queue for a place when the first of them is refused: the queued ones came before the
    # refusal, but none of them begins before the gap was told — and then they go together, not one by one.
    line = Line()
    line._mut_away = frozenset({"0"})

    @do
    def body() -> "EffectGenerator[object]":
        answers = yield _together(tuple(Told(n) for n in range(SENDS)))
        return (answers, (yield _seconds()))

    answers, seconds = run_on_virtual_clock(_sender(line, body()))
    assert isinstance(answers[0], NoticeGapMarked), answers[0]
    assert all(isinstance(answer, NoticeSent) for answer in answers[1:]), answers
    assert _began_between(line, "one") == ()
    assert line._mut_peak == 16
    assert round(seconds, 6) == 1.2, "the first round, the gap, and two rounds of the 19 left"


def test_a_channel_telling_its_gap_does_not_hold_the_other_channels() -> None:
    line = Line()
    line._mut_away = frozenset({"0"})
    line._mut_gap_seconds = 5.0

    @do
    def timed(event: Told) -> "EffectGenerator[float]":
        yield Publish(event)
        return (yield _seconds())

    @do
    def body() -> "EffectGenerator[object]":
        yield Publish(Told(0, "held"))
        behind = yield Spawn(timed(Told(1, "held")))
        yield Delay(0.1)
        beside = yield Spawn(timed(Told(2, "free")))
        return ((yield Wait(behind)), (yield Wait(beside)))

    behind, beside = run_on_virtual_clock(_sender(line, body()))
    assert (round(behind, 6), round(beside, 6)) == (5.6, 0.7)
    assert _began_between(line, "held") == ()


def test_a_gap_asked_while_one_is_being_told_is_told_again() -> None:
    # The gap on its way may reach the readers before the write the second PublishGap is about: it does not cover it.
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        first = yield Spawn(_asks_a_gap(Told(1)))
        yield Delay(SEND_SECONDS / 2)
        second = yield Spawn(_asks_a_gap(Told(2)))
        return tuple((yield Gather(first, second)))

    @do
    def _asks_a_gap(event: Told) -> "EffectGenerator[object]":
        return (yield PublishGap(event))

    assert run_on_virtual_clock(_sender(line, body())) == (NoticeGapTold("one"), NoticeGapTold("one"))
    assert tuple(what for what, _, _ in line._mut_log) == ("begin", "end", "begin", "end"), line._mut_log


def test_a_publish_on_another_channel_tells_the_gaps_nobody_is_telling() -> None:
    # The broker's return is never told here: a mark is not left until its own channel is used again.
    line = Line()
    line._mut_away = frozenset({"0"})

    @do
    def body() -> "EffectGenerator[None]":
        yield Publish(Told(0, "quiet"))
        yield Publish(Told(1, "busy"))

    run_on_virtual_clock(_sender(line, body()))
    assert tuple(entry for entry in line._mut_log if entry[0] == "end") == (("end", "quiet", "gap"), ("end", "busy", "1"))


def test_sends_refused_together_leave_one_task_waiting_for_the_return() -> None:
    line = Line()
    line._mut_away = frozenset({*(str(n) for n in range(SENDS)), "gap"})

    @do
    def body() -> "EffectGenerator[object]":
        back: Promise[None] = yield CreatePromise()

        @do
        def sends() -> "EffectGenerator[object]":
            answers = yield _together(tuple(Told(n, f"channel-{n % 5}") for n in range(SENDS)))
            yield Delay(1.0)
            waits = line._mut_waits
            line._mut_away = frozenset()
            yield CompletePromise(back, None)
            yield Delay(5.0)
            return (answers, waits, line._mut_waits)

        return (yield _sender(line, sends(), back))

    answers, before, after = run_on_virtual_clock(body())
    assert all(isinstance(answer, NoticeGapMarked) for answer in answers), answers
    assert (before, after) == (1, 1)
    told = tuple(channel for what, channel, name in line._mut_log if (what, name) == ("end", "gap"))
    assert sorted(told) == [f"channel-{n}" for n in range(5)], told


def test_a_drop_route_goes_out_beside_a_gap() -> None:
    line = Line()
    line._mut_away = frozenset({"0", "7"})
    line._mut_gap_seconds = 5.0

    @do
    def body() -> "EffectGenerator[object]":
        yield Publish(Told(0))
        behind = yield Spawn(_published(Told(1)))
        yield Delay(0.1)
        dropped = yield Publish(Stale(7))
        at = yield _seconds()
        yield Wait(behind)
        return (dropped, at)

    dropped, at = run_on_virtual_clock(_sender(line, body()))
    assert isinstance(dropped, NoticeDropped), dropped
    assert round(at, 6) == 0.7


def test_nothing_is_kept_of_a_channel_whose_gap_was_told() -> None:
    # What a told gap leaves behind would show: a later send would tell it again or wait for an exit, and the body's
    # end would leave no word of a clean end (one is left only by a body that holds no mark).
    line = Line()
    line._mut_away = frozenset({"0"})
    routes = _routes(MarkGap(start_channels=("one",), hand_over=True))

    @do
    def body() -> "EffectGenerator[object]":
        missed = yield Publish(Told(0))
        yield _together(tuple(Told(n, f"channel-{n % 3}" if n % 2 else "one") for n in range(1, SENDS)))
        gaps = tuple(channel for what, channel, name in line._mut_log if (what, name) == ("end", "gap"))
        line._mut_log = ()
        after = yield _afterwards(line)
        again = tuple(channel for _, channel, name in line._mut_log if name == "gap")
        return (isinstance(missed, NoticeGapMarked), gaps, after, again)

    @do
    def ended() -> "EffectGenerator[object]":
        seen = yield notice_events_handler("sender", routes)(body())
        return (seen, (yield TakeHandover("one", "sender")))

    under = memory_notice_handler(MemoryBroker())(_return_told(line)(_takes_time(line)(ended())))
    seen, left = run_on_virtual_clock(subscribed_event_handler(EventBus(), "sender")(under))
    # The start gap (no word was there to take), then the gap of the miss.
    assert seen == (True, ("one", "one"), (0.9, 16), ()), seen
    assert left is True


def test_telling_a_gap_does_not_stop_the_wait_for_the_word_of_the_previous_process() -> None:
    # Two waits run beside the body: one for the broker's return, one for the word of a clean end on a start channel.
    # A Publish that told the last gap stops the first only; the start gap is still told when no word comes.
    line = Line()
    line._mut_away = frozenset({"0"})
    broker = MemoryBroker()
    routes = _routes(MarkGap(start_channels=("start",), hand_over=True, hand_over_wait=10.0))

    @do
    def body() -> "EffectGenerator[object]":
        yield Publish(Told(0))
        yield Publish(Told(1))
        yield Delay(20.0)
        return tuple(channel for what, channel, name in line._mut_log if (what, name) == ("end", "gap"))

    under = _return_told(line)(_takes_time(line)(notice_events_handler("sender", routes)(body())))
    told = run_on_virtual_clock(subscribed_event_handler(EventBus(), "sender")(memory_notice_handler(broker)(under)))
    assert told == ("one", "start")


def test_the_in_memory_broker_cut_and_restored_tells_each_channel_one_gap() -> None:
    # The whole path on the in-memory broker's own outage (its return is told by the broker, not by a layer).
    broker = MemoryBroker()
    line = Line()

    @do
    def body() -> "EffectGenerator[object]":
        yield cut_broker(broker, "cut")
        lost = yield _together(tuple(Told(n, f"channel-{n % 4}") for n in range(SENDS)))
        yield restore_broker(broker)
        yield Delay(10.0)
        sent = yield _together(tuple(Told(100 + n, f"channel-{n % 4}") for n in range(SENDS)))
        return (lost, sent)

    under = _takes_time(line)(notice_events_handler("sender", _routes())(body()))
    lost, sent = run_on_virtual_clock(subscribed_event_handler(EventBus(), "sender")(memory_notice_handler(broker)(under)))
    assert all(isinstance(answer, NoticeGapMarked) for answer in lost), lost
    assert all(isinstance(answer, NoticeSent) for answer in sent), sent
    assert line._mut_peak <= 16
