"""A start that waits for the word of a clean end (``MarkGap.hand_over_wait``) waits in the broker
(``AwaitHandover``) and holds its channel through the broker (``KeepSending``): nothing is asked again on an interval
(ADR-DOE-EVENTS-002 R3). On the in-memory broker and a virtual clock, the effects a wrapper performs and the clock
waits it causes do not grow with how long the body runs, and the fallbacks — a broker that goes away while the start
waits, a wait that runs out, a body that ends before the word came — each say so and tell the start gap.

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

from collections import Counter
from typing import TYPE_CHECKING

import pytest
from doeff_core_effects import CreatePromise, Spawn, Wait
from doeff_events import (
    AwaitHandover,
    EventBus,
    HandoverStillHeld,
    HoldSending,
    KeepSending,
    LeaveHandover,
    MarkGap,
    MemoryBroker,
    NoticeRoute,
    ReleaseSending,
    TakeHandover,
    cut_broker,
    memory_notice_handler,
    restore_broker,
    subscribed_event_handler,
)
from doeff_events._notice_laws import law_routes
from doeff_time import WaitWithin, WaitWithinEffect
from events_test_support import patient_notice_events
from notice_law_support import PATIENCE_SECONDS, PREFIX, run_on_virtual_clock

from doeff import K, Pass, Program, do
from doeff import handler as program_handler

if TYPE_CHECKING:
    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

CHANNEL = f"{PREFIX}:note"
SENDER = "law-sender"
# agora's wait (HANDOVER-WAIT-SECONDS): a cold start waits this long for a word nobody will leave.
WAIT = 480.0


def _waiting_routes() -> "tuple[NoticeRoute[object], ...]":
    """The law routes, each waiting ``WAIT`` seconds on the note channel for the word of a clean end."""
    return tuple(
        NoticeRoute(
            r.event_type,
            r.wire_name,
            r.channel,
            r.encode,
            r.decode,
            MarkGap(start_channels=(CHANNEL,), hand_over=True, hand_over_wait=WAIT),
        )
        for r in law_routes(PREFIX)
    )


def _counted(counts: "Counter[str]") -> "ProgramHandler":
    """Count the handover effects and the clock waits that pass this point, and pass them on."""

    @do
    def handler(
        effect: AwaitHandover | TakeHandover | HoldSending | KeepSending | ReleaseSending | LeaveHandover | WaitWithinEffect,
        k: K,
    ) -> "EffectGenerator[object]":
        counts[type(effect).__name__] += 1
        yield Pass(effect, k)
        return None

    return program_handler(handler)


def _sender(broker: MemoryBroker, body: "Program[object]", above: "Counter[str]", below: "Counter[str]") -> "Program[object]":
    """One process of the sender: ``above`` counts what the wrapper asks the broker, ``below`` what reaches the clock
    (the broker's own waits included)."""
    events = patient_notice_events(SENDER, _waiting_routes(), PATIENCE_SECONDS)
    stack = memory_notice_handler(broker)(_counted(above)(events(body)))
    return _counted(below)(subscribed_event_handler(EventBus(), SENDER)(stack))


@do
def _slept(seconds: float) -> "EffectGenerator[None]":
    never = yield CreatePromise()
    yield WaitWithin(never.future, seconds)


def _cold_start(seconds: float) -> "tuple[Counter[str], Counter[str]]":
    """Run a cold start (no previous process, no word) whose body runs ``seconds``; answer both counts."""
    above: Counter[str] = Counter()
    below: Counter[str] = Counter()
    run_on_virtual_clock(_sender(MemoryBroker(), _slept(seconds), above, below))
    return above, below


def test_a_cold_start_asks_the_broker_the_same_whether_its_body_runs_100_or_400_seconds() -> None:
    # Before: a 2 s re-take and a 10 s renewal ran all along the wait — about 50 and 10 more each per 100 s.
    short = _cold_start(100.0)
    long = _cold_start(400.0)
    assert short == long, (short, long)
    above, below = long
    assert above["HoldSending"] == 0, above
    assert above["TakeHandover"] == 0, above
    # One hold kept; the clean end leaves its word and ends the hold in one step (no release left to say).
    assert above["KeepSending"] == 1, above
    assert above["LeaveHandover"] == 1, above
    assert above["ReleaseSending"] == 0, above
    # One look at the start, one wait beside the body, one take at the end.
    assert above["AwaitHandover"] == 3, above
    # The body's own sleep and the broker's one wait for the word (until the body ended).
    assert below["WaitWithinEffect"] == 2, below


def test_a_cold_start_whose_wait_runs_out_tells_the_gap_once_with_one_clock_wait(caplog: pytest.LogCaptureFixture) -> None:
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        above, below = _cold_start(WAIT + 120.0)
    misses = [r.getMessage() for r in caplog.records if "no clean end was left" in r.getMessage()]
    assert len(misses) == 1, misses
    assert "none to take" in misses[0], misses
    assert above["AwaitHandover"] == 2, above
    assert above["HoldSending"] == 0, above
    assert below["WaitWithinEffect"] == 2, below


@do
def _previous_keeps_beside(seconds: float) -> "EffectGenerator[None]":
    # The previous process (another token, started first) holds the channel all along and ends cleanly after
    # ``seconds`` — longer than the wait.
    yield KeepSending(CHANNEL, SENDER, "previous-process", "", 1)
    yield _slept(seconds)
    yield LeaveHandover(CHANNEL, SENDER, "", "previous-process")
    yield _slept(1.0)


def test_a_start_behind_a_held_channel_wakes_only_when_it_ends(caplog: pytest.LogCaptureFixture) -> None:
    # The wait runs out while the previous process holds (said once), then the start waits on with no deadline and
    # takes the word the moment it is left: the clock is asked the same for a 600 s and a 1200 s drain.
    counts = []
    seen = 0
    for seconds in (600.0, 1200.0):
        above: Counter[str] = Counter()
        below: Counter[str] = Counter()
        with caplog.at_level("INFO", logger="doeff_events._handlers.notice_events"):
            run_on_virtual_clock(_sender(MemoryBroker(), _previous_keeps_beside(seconds), above, below))
        counts.append((above, below))
        records = caplog.records[seen:]
        seen = len(caplog.records)
        held = [r for r in records if "still sends" in r.getMessage()]
        assert len(held) == 1, held
        assert not [r for r in records if "no clean end was left" in r.getMessage()]
    assert counts[0] == counts[1], counts
    assert counts[1][1]["WaitWithinEffect"] == 3, counts[1]


@do
def _cut_while_waiting(broker: MemoryBroker) -> "EffectGenerator[None]":
    yield _slept(10.0)
    yield cut_broker(broker, "the test took the broker away")
    yield _slept(10.0)
    yield restore_broker(broker)
    yield _slept(10.0)


def test_a_broker_that_goes_away_while_a_start_waits_tells_the_gap_when_it_is_back(
    caplog: pytest.LogCaptureFixture,
) -> None:
    broker = MemoryBroker()
    above: Counter[str] = Counter()
    below: Counter[str] = Counter()
    with caplog.at_level("WARNING", logger="doeff_events._handlers.notice_events"):
        run_on_virtual_clock(_sender(broker, _cut_while_waiting(broker), above, below))
    misses = [r.getMessage() for r in caplog.records if "no clean end was left" in r.getMessage()]
    assert len(misses) == 1, misses
    assert "the broker is unreachable" in misses[0], misses
    # The gap was marked and told once the broker came back: the end left its word.
    taken = run_on_virtual_clock(memory_notice_handler(broker)(TakeHandover(CHANNEL, SENDER)))
    assert taken is True


@do
def _two_wrappers_of_one_process(broker: MemoryBroker) -> "EffectGenerator[object]":
    # Two wrappers of this process send as the same source: one ends, the other still runs — a later process (another
    # token) still waits behind this one's hold.
    first = yield Spawn(_sender(broker, _slept(5.0), Counter(), Counter()))
    second = yield Spawn(_sender(broker, _slept(50.0), Counter(), Counter()))
    yield Wait(first)
    yield _slept(1.0)
    held = yield AwaitHandover(CHANNEL, SENDER, "later-process", 0.0, "", 2**62)
    yield Wait(second)
    after = yield AwaitHandover(CHANNEL, SENDER, "later-process", 0.0, "", 2**62)
    return (held, after)


def test_the_wrappers_of_one_process_hold_a_channel_until_the_last_ends() -> None:
    broker = MemoryBroker()
    answers = run_on_virtual_clock(memory_notice_handler(broker)(_two_wrappers_of_one_process(broker)))
    assert isinstance(answers, tuple), answers
    held, after = answers
    assert isinstance(held, HandoverStillHeld), held
    # Both ended: the hold is gone, and the word the last clean end left is there to take.
    assert after is True, after
