"""The start gap of a sender is told only when its previous process may have ended holding a gap: a wrapped body that
ends normally with no mark leaves word of the clean end (``LeaveHandover``), and the next start of the same source
takes it (``TakeHandover``) instead of telling the gap. A body that fails, or ends holding a mark, leaves nothing.
All on the in-memory broker and a virtual clock (the Redis handler's forgetting of old words is kept by the broker law
``law_clean_ends_are_taken_once_each`` and the key's expiry).

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

from typing import TYPE_CHECKING

import pytest
from doeff_core_effects import CompletePromise, CreatePromise, Spawn, Wait
from doeff_time import WaitWithin
from doeff_events import (
    EventBus,
    HoldSending,
    LeaveHandover,
    MarkGap,
    MemoryBroker,
    NoticeGapMarked,
    NoticeRoute,
    Publish,
    SourceMissed,
    SourceStarted,
    TakeHandover,
    WaitForEvent,
    cut_broker,
    memory_notice_handler,
    notice_events_handler,
    subscribed_event_handler,
)
from doeff_events._effects.notices import SENDING_HOLD_SECONDS, SENDING_RENEW_SECONDS
from doeff_events._notice_laws import LawNote, law_routes
from events_test_support import patient_notice_events
from notice_law_support import PATIENCE_SECONDS, PREFIX, run_on_virtual_clock

from doeff import Program, Pure, do

if TYPE_CHECKING:
    from doeff import EffectGenerator

CHANNEL = f"{PREFIX}:note"
SENDER = "law-sender"


def _starting_routes() -> "tuple[NoticeRoute[object], ...]":
    """The law routes, each telling a gap on the note channel when its sender starts (two routes share the channel:
    one gap and one word per channel, not per route)."""
    return tuple(
        NoticeRoute(
            r.event_type,
            r.wire_name,
            r.channel,
            r.encode,
            r.decode,
            MarkGap(start_channels=(CHANNEL,), hand_over=True),
        )
        for r in law_routes(PREFIX)
    )


def _sender(broker: MemoryBroker, body: "Program[object]") -> "Program[object]":
    """One process of the sender: its own bus, the shared broker, the wrapper with start channels around ``body``."""
    events = patient_notice_events(SENDER, _starting_routes(), PATIENCE_SECONDS)
    handler = memory_notice_handler(broker)
    return subscribed_event_handler(EventBus(), SENDER)(handler(events(body)))


def _reader(broker: MemoryBroker, body: "Program[object]") -> "Program[object]":
    """A reader of the note channel, as a process of its own."""
    events = patient_notice_events("law-reader", law_routes(PREFIX), PATIENCE_SECONDS)
    queue = subscribed_event_handler(EventBus(), "law-reader", (SourceStarted, SourceMissed, LawNote))
    return queue(memory_notice_handler(broker)(events(body)))


@do
def _first_heard_after_restart(broker: MemoryBroker, restarted: "Program[object]") -> "EffectGenerator[object]":
    """Start a reader, then the restarted sender (which publishes the end note): answer the first thing the reader
    hears — ``SourceMissed`` when the sender told a start gap, the end note when it did not."""
    ready = yield CreatePromise()

    @do
    def reads() -> "EffectGenerator[object]":
        yield WaitForEvent(SourceStarted)
        yield CompletePromise(ready, None)
        return (yield WaitForEvent(SourceMissed, LawNote))

    reader = yield Spawn(_reader(broker, reads()))
    yield Wait(ready.future)
    yield restarted
    return (yield Wait(reader))


@do
def _ends_note() -> "EffectGenerator[None]":
    yield Publish(LawNote("end"))


def test_a_start_after_a_clean_end_tells_no_gap() -> None:
    # The previous process's body returned with nothing marked: it left word, and the next start takes it.
    broker = MemoryBroker()
    run_on_virtual_clock(_sender(broker, Pure(None)))
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, _sender(broker, _ends_note())))
    assert heard == LawNote("end")


def test_only_one_start_skips_the_gap_per_clean_end() -> None:
    # One word per clean end: the first start takes it, the second (nothing ended cleanly before it) tells the gap.
    broker = MemoryBroker()
    run_on_virtual_clock(_sender(broker, Pure(None)))
    run_on_virtual_clock(_sender(broker, Pure(None)))
    taken = run_on_virtual_clock(memory_notice_handler(broker)(_takes_twice()))
    assert taken == (True, False)


@do
def _takes_twice() -> "EffectGenerator[tuple[object, object]]":
    # The second clean end above left one word again: take it, then find none.
    return ((yield TakeHandover(CHANNEL, SENDER)), (yield TakeHandover(CHANNEL, SENDER)))


def test_a_start_after_a_failed_body_tells_the_gap() -> None:
    # A body that raised may have ended between its write and its notice: it leaves nothing.
    broker = MemoryBroker()

    @do
    def falls() -> "EffectGenerator[None]":
        yield Pure(None)
        raise RuntimeError("the process fell")

    with pytest.raises(RuntimeError, match="the process fell"):
        run_on_virtual_clock(_sender(broker, falls()))
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, _sender(broker, _ends_note())))
    assert heard == SourceMissed("law-reader", CHANNEL)


def test_a_body_that_fails_says_in_one_warning_that_it_leaves_no_clean_end(caplog: pytest.LogCaptureFixture) -> None:
    # A source that ends by an exception (a cancel from outside included) names itself and the error's type in one
    # line, so a gap told at the next start can be told apart from a clean end that was left and lost.
    broker = MemoryBroker()

    @do
    def falls() -> "EffectGenerator[None]":
        yield Pure(None)
        raise RuntimeError("the process fell")

    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"), pytest.raises(RuntimeError):
        run_on_virtual_clock(_sender(broker, falls()))
    ends = [r.getMessage() for r in caplog.records if "no clean end is left" in r.getMessage()]
    assert len(ends) == 1, ends
    assert repr(SENDER) in ends[0] and "RuntimeError" in ends[0] and CHANNEL in ends[0], ends


def test_a_body_that_ends_holding_a_mark_leaves_no_word() -> None:
    # The broker refused a send and was not back before the body ended: the gap is not told, so nothing is left.
    broker = MemoryBroker()

    @do
    def loses_a_send() -> "EffectGenerator[None]":
        yield cut_broker(broker, "the broker went away")
        sent = yield Publish(LawNote("lost"))
        assert isinstance(sent, NoticeGapMarked), sent

    run_on_virtual_clock(_sender(broker, loses_a_send()))
    from doeff_events import restore_broker

    run_on_virtual_clock(restore_broker(broker))
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, _sender(broker, _ends_note())))
    assert heard == SourceMissed("law-reader", CHANNEL)


def test_a_route_that_does_not_hand_over_tells_the_gap_after_a_clean_end_and_asks_the_broker_nothing_new() -> None:
    # Without MarkGap.hand_over the start gap is told on every start, and neither LeaveHandover nor TakeHandover is
    # asked — a test's own answerer of Announce that knows neither keeps working.
    broker = MemoryBroker()
    plain = tuple(
        NoticeRoute(
            r.event_type,
            r.wire_name,
            r.channel,
            r.encode,
            r.decode,
            MarkGap(start_channels=(CHANNEL,)),
        )
        for r in law_routes(PREFIX)
    )
    asked: list[object] = []

    @do
    def refuses_handover(effect: LeaveHandover | TakeHandover, k) -> "EffectGenerator[object]":
        asked.append(effect)
        raise AssertionError(f"a route that does not hand over asked {effect!r}")
        yield

    from doeff import handler as program_handler

    def plain_sender(body: "Program[object]") -> "Program[object]":
        events = patient_notice_events(SENDER, plain, PATIENCE_SECONDS)
        return subscribed_event_handler(EventBus(), SENDER)(
            memory_notice_handler(broker)(program_handler(refuses_handover)(events(body)))
        )

    run_on_virtual_clock(plain_sender(Pure(None)))
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, plain_sender(_ends_note())))
    assert heard == SourceMissed("law-reader", CHANNEL)
    assert asked == []


def test_a_start_that_finds_no_clean_end_names_itself_in_one_warning(caplog: pytest.LogCaptureFixture) -> None:
    # Every miss makes every reader of the channel read again: the start that missed says so in one warning line that
    # names the source and the process, so the restart behind a gap can be found in the logs of the jobs.
    broker = MemoryBroker()
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        run_on_virtual_clock(_sender(broker, Pure(None)))
    misses = [r.getMessage() for r in caplog.records if "no clean end was left" in r.getMessage()]
    assert len(misses) == 1, misses
    assert repr(SENDER) in misses[0] and CHANNEL in misses[0] and "none to take" in misses[0], misses


def test_a_start_that_takes_a_clean_end_warns_nothing(caplog: pytest.LogCaptureFixture) -> None:
    broker = MemoryBroker()
    run_on_virtual_clock(_sender(broker, Pure(None)))
    before = len(caplog.records)
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        run_on_virtual_clock(_sender(broker, Pure(None)))
    assert [r.getMessage() for r in caplog.records[before:]] == []


def _waiting_routes(wait: float) -> "tuple[NoticeRoute[object], ...]":
    """The starting routes, each waiting ``wait`` seconds for the word of a clean end before telling the gap."""
    return tuple(
        NoticeRoute(
            r.event_type,
            r.wire_name,
            r.channel,
            r.encode,
            r.decode,
            MarkGap(start_channels=(CHANNEL,), hand_over=True, hand_over_wait=wait),
        )
        for r in law_routes(PREFIX)
    )


def _waiting_sender(broker: MemoryBroker, body: "Program[object]", wait: float) -> "Program[object]":
    """One process of the sender whose start waits ``wait`` seconds for the word of its previous process."""
    events = patient_notice_events(SENDER, _waiting_routes(wait), PATIENCE_SECONDS)
    return subscribed_event_handler(EventBus(), SENDER)(memory_notice_handler(broker)(events(body)))


@do
def _slept(seconds: float) -> "EffectGenerator[None]":
    never = yield CreatePromise()
    yield WaitWithin(never.future, seconds)


@do
def _previous_ends_beside(after: float, then: float) -> "EffectGenerator[None]":
    # The body of the new process: the previous one ends cleanly ``after`` seconds into it (its word is left), and
    # the new one publishes its end note ``then`` seconds later.
    yield _slept(after)
    yield LeaveHandover(CHANNEL, SENDER)
    yield _slept(then)
    yield Publish(LawNote("end"))


def test_a_start_that_waits_takes_the_word_left_by_a_previous_process_still_ending() -> None:
    # A host that drains beside its successor ends a few seconds after the successor started: the successor waits
    # for its word and tells no gap.
    broker = MemoryBroker()
    restarted = _waiting_sender(broker, _previous_ends_beside(5.0, 5.0), 30.0)
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, restarted))
    assert heard == LawNote("end")


def test_a_start_whose_wait_runs_out_tells_the_gap_and_names_itself(caplog: pytest.LogCaptureFixture) -> None:
    broker = MemoryBroker()
    restarted = _waiting_sender(broker, _previous_ends_beside(40.0, 1.0), 30.0)
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        heard = run_on_virtual_clock(_first_heard_after_restart(broker, restarted))
    assert heard == SourceMissed("law-reader", CHANNEL)
    misses = [r.getMessage() for r in caplog.records if "no clean end was left" in r.getMessage()]
    assert len(misses) == 1 and repr(SENDER) in misses[0], misses


def test_a_body_shorter_than_the_wait_tells_the_gap_at_its_end(caplog: pytest.LogCaptureFixture) -> None:
    # No word came before the body ended: the end takes once more, tells the gap (with its one warning), and having
    # told it, leaves its own word of a clean end.
    broker = MemoryBroker()
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        run_on_virtual_clock(_waiting_sender(broker, _slept(1.0), 30.0))
    misses = [r.getMessage() for r in caplog.records if "no clean end was left" in r.getMessage()]
    assert len(misses) == 1, misses
    taken = run_on_virtual_clock(memory_notice_handler(broker)(_takes_twice()))
    assert taken == (True, False)


def test_a_wait_without_hand_over_is_refused() -> None:
    with pytest.raises(ValueError, match="hand_over"):
        MarkGap(start_channels=(CHANNEL,), hand_over_wait=5.0)


def _held_sender(broker: MemoryBroker, body: "Program[object]", holder: str) -> "Program[object]":
    """One process of the sender that names ``holder`` for its words of clean ends (another job sending as the same
    source)."""
    events = patient_notice_events(SENDER, _starting_routes(), PATIENCE_SECONDS, hand_over_holder=holder)
    handler = memory_notice_handler(broker)
    return subscribed_event_handler(EventBus(), SENDER)(handler(events(body)))


def test_a_clean_end_of_one_holder_is_not_taken_by_another_holder_of_the_same_source() -> None:
    # Two jobs send as one source: job a ended cleanly, job b starts. b does not take a's word (it tells its gap),
    # and a's next start still finds the word a left.
    broker = MemoryBroker()
    run_on_virtual_clock(_held_sender(broker, Pure(None), "job-a"))
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, _held_sender(broker, _ends_note(), "job-b")))
    assert isinstance(heard, SourceMissed)
    heard_again = run_on_virtual_clock(_first_heard_after_restart(broker, _held_sender(broker, _ends_note(), "job-a")))
    assert heard_again == LawNote("end")


@do
def _takes_by_holder() -> "EffectGenerator[tuple[object, object, object]]":
    return (
        (yield TakeHandover(CHANNEL, SENDER)),
        (yield TakeHandover(CHANNEL, SENDER, "job-b")),
        (yield TakeHandover(CHANNEL, SENDER, "job-a")),
    )


def test_words_are_counted_per_holder() -> None:
    # A word left under a holder is not the word of no holder, nor of another holder.
    broker = MemoryBroker()
    run_on_virtual_clock(_held_sender(broker, Pure(None), "job-a"))
    taken = run_on_virtual_clock(memory_notice_handler(broker)(_takes_by_holder()))
    assert taken == (False, False, True)


def test_a_holder_that_is_not_text_is_refused() -> None:
    with pytest.raises(TypeError, match="hand_over_holder"):
        notice_events_handler(SENDER, _starting_routes(), hand_over_holder=None)  # type: ignore[arg-type]
    with pytest.raises(TypeError, match="LeaveHandover.holder"):
        LeaveHandover(CHANNEL, SENDER, 3)  # type: ignore[arg-type]


def test_the_redis_key_of_a_holder_keeps_the_key_of_no_holder() -> None:
    # Words left before holders were named stay readable: "" keeps the old key, a holder adds "@<holder>".
    from doeff_events._handlers.redis_notices import _handover_key

    assert _handover_key("turn", "writer") == "doeff-events:handover:writer:turn"
    assert _handover_key("turn", "writer", "job-a") == "doeff-events:handover:writer:turn@job-a"


def test_the_redis_handler_leaves_and_takes_under_its_holder_when_the_effect_names_none() -> None:
    # The composition names its job once on the Redis handler; an effect's own holder wins over it.
    from doeff_events._handlers.redis_notices import _held

    assert _held(LeaveHandover(CHANNEL, SENDER), "job-a") == LeaveHandover(CHANNEL, SENDER, "job-a")
    assert _held(TakeHandover(CHANNEL, SENDER), "job-a") == TakeHandover(CHANNEL, SENDER, "job-a")
    assert _held(TakeHandover(CHANNEL, SENDER, "job-b"), "job-a") == TakeHandover(CHANNEL, SENDER, "job-b")
    assert _held(TakeHandover(CHANNEL, SENDER), "") == TakeHandover(CHANNEL, SENDER)


def test_a_redis_holder_that_is_not_text_is_refused() -> None:
    from doeff_events import redis_notice_handler

    with pytest.raises(TypeError, match="handover_holder"):
        redis_notice_handler("redis://x:6379/0", 1.0, handover_holder=None)  # type: ignore[arg-type]


@do
def _previous_holds_beside(renewals: int, leaves: bool, then: float) -> "EffectGenerator[None]":
    # The body of the new process: the previous one (another process token) still sends beside it and renews its hold
    # every ``SENDING_RENEW_SECONDS`` ``renewals`` times — longer than the new one's wait — then ends: cleanly
    # (its word is left) when ``leaves``, else it dies and its hold runs out. The new one publishes its end note
    # ``then`` seconds after the previous one ended.
    for _ in range(renewals):
        yield HoldSending(CHANNEL, SENDER, "previous-process", SENDING_HOLD_SECONDS)
        yield _slept(SENDING_RENEW_SECONDS)
    if leaves:
        yield LeaveHandover(CHANNEL, SENDER)
    yield _slept(then)
    yield Publish(LawNote("end"))


def test_a_start_keeps_waiting_while_the_previous_process_still_holds_past_the_wait(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # A host that drains beside its successor for 100 s, longer than the 30 s wait: the successor waits until the
    # previous one leaves its word, tells no gap, and says once that it waits for a previous process still sending.
    broker = MemoryBroker()
    restarted = _waiting_sender(broker, _previous_holds_beside(10, True, 5.0), 30.0)
    with caplog.at_level("INFO", logger="doeff_events._handlers.notice_events"):
        heard = run_on_virtual_clock(_first_heard_after_restart(broker, restarted))
    assert heard == LawNote("end")
    held = [r.getMessage() for r in caplog.records if "still sends" in r.getMessage()]
    assert len(held) == 1, held
    assert repr(SENDER) in held[0], held
    assert not [r for r in caplog.records if "no clean end was left" in r.getMessage()]


def test_a_start_tells_the_gap_once_the_hold_of_a_previous_process_that_died_runs_out() -> None:
    # The previous process stops renewing without leaving a word (it died): once its hold ran out, the start that
    # waited past its wait tells the gap before the new body's end note.
    broker = MemoryBroker()
    restarted = _waiting_sender(
        broker, _previous_holds_beside(10, False, SENDING_HOLD_SECONDS + 10.0), 30.0
    )
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, restarted))
    assert heard == SourceMissed("law-reader", CHANNEL)


@do
def _two_before_hold_beside() -> "EffectGenerator[None]":
    # The body of the newest of three processes: the oldest (started at 1 ms) and the middle one (2 ms — it waits
    # for the oldest's word) still send beside it. The oldest ends cleanly after 20 s and the middle one takes its
    # word (the body fails if it finds none); the middle one ends cleanly 60 s later; the newest publishes
    # its end note 5 s after that.
    for step in range(9):
        if step < 2:
            yield HoldSending(CHANNEL, SENDER, "oldest-process", SENDING_HOLD_SECONDS, "", 1)
        yield HoldSending(CHANNEL, SENDER, "middle-process", SENDING_HOLD_SECONDS, "", 2)
        if step == 2:
            yield LeaveHandover(CHANNEL, SENDER)  # the oldest ended cleanly
        if step == 5:
            # The oldest's hold ran out: the middle one sees no process before it and takes the word.
            middle_took = yield TakeHandover(CHANNEL, SENDER)
            if middle_took is not True:
                raise AssertionError(f"the middle process found no word of the oldest: {middle_took!r}")
        yield _slept(SENDING_RENEW_SECONDS)
    yield LeaveHandover(CHANNEL, SENDER)  # the middle one ended cleanly
    yield _slept(5.0)
    yield Publish(LawNote("end"))


def test_three_processes_beside_each_other_take_the_words_in_the_order_they_started() -> None:
    # Production (2026-12-06 22:12–22:36): three hosts of one machine ran beside each other — one draining, one
    # waiting for its word, one started 8 minutes later. The newest took the word the oldest left, and the one in
    # the middle, finding none, told a start gap at its end. Now the newest waits for every process that started
    # before it: the middle one takes the oldest's word, the newest the middle one's, and no gap is told.
    broker = MemoryBroker()
    restarted = _waiting_sender(broker, _two_before_hold_beside(), 30.0)
    heard = run_on_virtual_clock(_first_heard_after_restart(broker, restarted))
    assert heard == LawNote("end")


@do
def _ends_while_the_previous_holds() -> "EffectGenerator[None]":
    # The body of a standby process: the previous one (another process token) still sends beside it and renews its
    # hold for a while, and the standby ends while that hold is still in force (the previous one has left no word).
    for _ in range(4):
        yield HoldSending(CHANNEL, SENDER, "previous-process", SENDING_HOLD_SECONDS)
        yield _slept(SENDING_RENEW_SECONDS)
    yield HoldSending(CHANNEL, SENDER, "previous-process", SENDING_HOLD_SECONDS)


@do
def _previous_leaves() -> "EffectGenerator[None]":
    # The previous process ends cleanly after the standby ended: its word is left.
    yield LeaveHandover(CHANNEL, SENDER)


def test_a_standby_that_ends_while_the_previous_process_still_sends_tells_no_gap_and_leaves_no_word(
    caplog: pytest.LogCaptureFixture,
) -> None:
    # Production (2026-12-07 06:15:38 and 06:40:33 UTC): a standby host started beside the one that still sent,
    # waited for its word past the wait, and ended first — its end told a start gap on the channel (every reader
    # read again) and left a second word. Now the end leaves the channel to the process that still sends: no gap,
    # no word; the one word there afterwards is the previous process's own.
    broker = MemoryBroker()
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        run_on_virtual_clock(_waiting_sender(broker, _ends_while_the_previous_holds(), 30.0))
    assert not [r for r in caplog.records if "no clean end was left" in r.getMessage()]
    run_on_virtual_clock(memory_notice_handler(broker)(_previous_leaves()))
    taken = run_on_virtual_clock(memory_notice_handler(broker)(_takes_twice()))
    assert taken == (True, False)


@do
def _holds() -> "EffectGenerator[tuple[object, ...]]":
    first = yield HoldSending(CHANNEL, SENDER, "a", 30.0)
    again = yield HoldSending(CHANNEL, SENDER, "a", 30.0)
    other = yield HoldSending(CHANNEL, SENDER, "b", 30.0)
    elsewhere = yield HoldSending(CHANNEL, SENDER, "c", 30.0, "job-b")
    yield _slept(31.0)
    ran_out = yield HoldSending(CHANNEL, SENDER, "b", 30.0)
    return (first, again, other, elsewhere, ran_out)


def test_a_hold_answers_whether_another_process_holds_until_its_hold_runs_out() -> None:
    # The same token is not another process; another token is, until its hold ran out; another holder is apart.
    taken = run_on_virtual_clock(memory_notice_handler(MemoryBroker())(_holds()))
    assert taken == (False, False, True, False, False)


def test_the_redis_key_of_the_holds_follows_the_key_of_the_words() -> None:
    from doeff_events._handlers.redis_notices import _sending_key

    assert _sending_key("turn", "writer") == "doeff-events:sending:writer:turn"
    assert _sending_key("turn", "writer", "job-a") == "doeff-events:sending:writer:turn@job-a"


def test_a_hold_that_is_not_positive_is_refused() -> None:
    with pytest.raises(ValueError, match=r"HoldSending\.seconds"):
        HoldSending(CHANNEL, SENDER, "a", 0.0)
