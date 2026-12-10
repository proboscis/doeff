"""The delivery laws of the notice broker — the one place they are declared.

Every law is a program that drives a handler stack through public effects only and raises ``LawBroken`` when the
law does not hold. The same programs run against the in-memory broker and against a real Redis server, and a
handler broken in one way makes the matching law fail (doeff-events' tests do all three).

The laws of the upper layer (``notice_events_handler`` — what a business program relies on):

- ``law_subscription_precedes_the_body`` — the subscription begins before the program's first effect: what the
  program itself publishes first, it receives.
- ``law_start_is_told_after_the_subscription`` — ``SourceStarted`` is told only after the broker confirmed the
  subscription: a notice announced after the program received ``SourceStarted`` is received. (The program
  catches up from its records when it receives ``SourceStarted``; a notice between that read and a later
  subscription would be lost.)
- ``law_start_and_return_are_told_once`` — the program is told once that the source started and once every time
  the broker came back (``SourceResumed``), and — like the start — only after the subscription is in place again.

The laws of a sender the broker could not take a notice from (the receivers stay subscribed and connected —
ADR-DOE-EVENTS-002 R5):

- ``law_missed_notice_is_told_once_the_broker_is_back`` — ``Publish`` answers ``NoticeGapMarked`` instead of
  raising, and once the broker is back the receivers are told once that the channel has a gap (``SourceMissed``).
- ``law_gap_is_told_before_the_next_notice`` — when nobody tells the return, the next ``Publish`` that gets
  through tells the gap first.
- ``law_latest_state_wins_after_a_gap`` — a state that went away and came back ends as the latest one at a
  receiver that catches up from its records on ``SourceMissed``.
- ``law_gap_keeps_the_order_of_later_notices`` — a notice published at the return never arrives before the gap.
- ``law_gap_survives_a_second_cut`` — a gap not told because the broker went away again is told at the next return.
- ``law_unsure_send_is_told_as_a_gap`` — ``PublishGap(event)`` (the sender cannot tell whether what ``event``
  announces happened) sends no event and tells the receivers the channel's gap: at once while the broker takes
  sends, and once it is back when it does not.

The law of the lower layer (the broker's operations — what the upper layer relies on):

- ``law_notice_reaches_only_current_subscribers`` — a notice reaches whoever is subscribed when it is announced
  and the announcer learns how many that was; a notice announced before the subscription is never received.
- ``law_a_wait_for_a_word_is_answered_by_what_changes`` — ``AwaitHandover`` takes a word at once when no process
  that started before it holds, answers ``False`` when its seconds end with none, ``HandoverStillHeld`` when they end
  while such a process holds, and — waiting past them — ``True`` when that process leaves its word and ``False`` when
  it releases its hold without one.
- ``law_keeps_of_one_process_make_one_hold`` — ``KeepSending`` is counted per process token: the hold ends at the
  last ``ReleaseSending`` (or ``LeaveHandover`` naming the token), and a process that started later holds nothing
  a start waits behind.

What no law promises: a notice announced while a subscriber is not subscribed or not connected is not delivered
later. The program that needs it catches up once from its records on ``SourceStarted`` and ``SourceResumed``.
Kept channels (``NoticeRoute(kept=True)``) are the exception within one process: a reader goes on from where it
was after a lost connection and is handed again what it did not acknowledge (``tests/test_kept_notices_memory.py``
and the kept tests of ``tests/test_notice_laws_redis.py`` pin it on both brokers).

Upper-layer laws take an ``EventLawHarness`` (how to run a program as one process of the system, and how to take
the broker away and bring it back); the lower-layer laws take the prefix of the names they may use and run under
a lower-layer handler.
"""

import json
from collections.abc import Callable
from dataclasses import dataclass
from typing import TYPE_CHECKING, Final

from doeff_core_effects import Spawn, Wait

from doeff import Program, do
from doeff_events._effects.events import (
    Publish,
    PublishGap,
    SourceMissed,
    SourceResumed,
    SourceStalled,
    SourceStarted,
    WaitForEvent,
)
from doeff_events._effects.notices import (
    Announce,
    Announcement,
    AwaitHandover,
    HandoverStillHeld,
    HoldSending,
    KeepSending,
    LeaveHandover,
    NextAnnouncement,
    ReleaseSending,
    SubscribeChannels,
    TakeHandover,
)
from doeff_events._handlers.notice_events import (
    MarkGap,
    NoticeGapMarked,
    NoticeGapTold,
    NoticeRoute,
    NoticeSent,
)

if TYPE_CHECKING:
    from doeff import EffectGenerator


class LawBroken(AssertionError):
    """A delivery law does not hold (the message names the law and what was seen)."""


def _require(holds: bool, law: str, seen: object) -> None:
    """Raise ``LawBroken`` naming ``law`` and what was seen, unless the law holds."""
    if not holds:
        raise LawBroken(f"{law}: {seen!r}")


@dataclass(frozen=True)
class LawNote:
    """The laws' notice."""

    text: str


@dataclass(frozen=True)
class LawState:
    """The laws' notice of a state: ``key`` is now ``value`` (the gap laws keep the same truth in their records)."""

    key: str
    value: str


def law_routes(prefix: str) -> "tuple[NoticeRoute[object], ...]":
    """The routes every process of an upper-layer law is built with: ``LawNote`` on the channel ``<prefix>:note``."""
    channel = f"{prefix}:note"
    return (
        NoticeRoute(
            event_type=LawNote,
            wire_name="law-note",
            channel=lambda _event: channel,
            encode=lambda event: event.text,
            decode=LawNote,
            when_unsent=MarkGap(),
            reads=(channel,),
        ),
        NoticeRoute(
            event_type=LawState,
            wire_name="law-state",
            channel=lambda _event: channel,
            encode=lambda event: json.dumps([event.key, event.value]),
            decode=lambda body: LawState(*json.loads(body)),
            when_unsent=MarkGap(),
            reads=(channel,),
        ),
    )


@dataclass(frozen=True)
class EventLawHarness:
    """How an upper-layer law reaches the system under test.

    ``as_party(source, event_types, body)`` = ``body`` run as one process: under a subscriber queue of its own
    that subscribes ``event_types``, and under ``notice_events_handler(source, law_routes(prefix), ...)`` on the
    shared broker.
    ``cut()`` / ``restore()`` = take the broker away from every process (its connections are lost), and bring
    it back.
    """

    as_party: Callable[[str, tuple[type, ...], Program[object]], Program[object]]
    cut: Callable[[], Program[None]]
    restore: Callable[[], Program[None]]


@do
def _own_note_arrives(law: str, text: str) -> "EffectGenerator[None]":
    """Publish a note and require that this process, being subscribed, was counted among its receivers and
    receives it. The count is checked first: with no subscription in place the wait would never be answered."""
    sent = yield Publish(LawNote(text))
    _require(isinstance(sent, NoticeSent) and sent.receivers >= 1, f"{law} (nobody was subscribed)", sent)
    note = yield WaitForEvent(LawNote)
    _require(note == LawNote(text), law, note)


@do
def law_subscription_precedes_the_body(harness: EventLawHarness) -> "EffectGenerator[None]":
    """What the program publishes as its first effect, it receives — the subscription was already there."""
    law = "subscription-precedes-the-body"
    yield harness.as_party("law-early", (LawNote,), _own_note_arrives(law, "mine"))


@do
def law_start_is_told_after_the_subscription(harness: EventLawHarness) -> "EffectGenerator[None]":
    """A notice announced after the program received ``SourceStarted`` is received."""
    law = "start-is-told-after-the-subscription"

    @do
    def publishes_after_the_start() -> "EffectGenerator[None]":
        """Wait for the start (where a program would catch up from its records), then publish and receive."""
        started = yield WaitForEvent(SourceStarted)
        _require(started == SourceStarted("law-starter"), law, started)
        yield _own_note_arrives(law, "after-start")

    yield harness.as_party("law-starter", (SourceStarted, LawNote), publishes_after_the_start())


@do
def law_start_and_return_are_told_once(harness: EventLawHarness) -> "EffectGenerator[None]":
    """``SourceStarted`` once at the start; after an outage ``SourceResumed`` once, with the subscription back."""
    law = "start-and-return-are-told-once"
    told = (SourceStarted, SourceStalled, SourceResumed)

    @do
    def rides_an_outage() -> "EffectGenerator[tuple[object, ...]]":
        """Wait for the start, lose the broker, get it back, and list what was told until the next note."""
        started = yield WaitForEvent(SourceStarted)
        yield harness.cut()
        stalled: SourceStalled = yield WaitForEvent(SourceStalled)
        yield harness.restore()
        # Nothing else can tell the program that it is subscribed again: if the return is never told, this wait
        # is never answered (under a virtual clock the scheduler ends the run as a dead end).
        resumed = yield WaitForEvent(SourceResumed)
        sent = yield Publish(LawNote("after-return"))
        _require(isinstance(sent, NoticeSent) and sent.receivers >= 1, f"{law} (resumed before subscribed)", sent)
        heard: tuple[object, ...] = (started, SourceStalled(stalled.source, "", stalled.since), resumed)
        while True:
            came = yield WaitForEvent(*told, LawNote)
            if isinstance(came, LawNote):
                return heard
            heard = (*heard, came)

    heard = yield harness.as_party("law-rider", (*told, LawNote), rides_an_outage())
    kinds = tuple(type(event) for event in heard)
    _require(kinds == (SourceStarted, SourceStalled, SourceResumed), law, heard)
    _require(all(event.source == "law-rider" for event in heard), law, heard)


@do
def law_notice_reaches_only_current_subscribers(prefix: str) -> "EffectGenerator[None]":
    """A notice announced before the subscription has no receiver and is never received; one announced after it
    has one receiver and is received."""
    law = "notice-reaches-only-current-subscribers"
    channel = f"{prefix}:heard"
    early = yield Announce(channel, "law", "early")
    _require(early == 0, f"{law} (receivers before the subscription)", early)
    subscription = yield SubscribeChannels((channel,))
    late = yield Announce(channel, "law", "late")
    _require(late == 1, f"{law} (receivers after the subscription)", late)
    heard: Announcement = yield NextAnnouncement(subscription)
    _require(heard == Announcement(channel, "law", "late"), law, heard)


@do
def law_clean_ends_are_taken_once_each(prefix: str) -> "EffectGenerator[None]":
    """Every word of a clean end left for a channel and source is taken by exactly one start: two words left, two
    takes answer ``True`` and the third ``False``; a word left for another source or channel is not taken."""
    law = "clean-ends-are-taken-once-each"
    channel = f"{prefix}:handed"
    source = f"{prefix}-sender"
    none_yet = yield TakeHandover(channel, source)
    _require(none_yet is False, f"{law} (before any word)", none_yet)
    for _ in range(2):
        left = yield LeaveHandover(channel, source)
        _require(left is None, f"{law} (leaving a word)", left)
    other = yield LeaveHandover(f"{prefix}:elsewhere", source)
    _require(other is None, f"{law} (leaving a word on another channel)", other)
    taken = (
        (yield TakeHandover(channel, source)),
        (yield TakeHandover(channel, source)),
        (yield TakeHandover(channel, source)),
        (yield TakeHandover(channel, f"{prefix}-another-sender")),
    )
    _require(taken == (True, True, False, False), law, taken)


@do
def law_a_hold_tells_another_process_apart(prefix: str) -> "EffectGenerator[None]":
    """A hold of a sending process answers whether another process (another token) holds the same channel and
    source: not the first hold, not its own renewal, but another token's; a hold of another holder stays apart."""
    law = "a-hold-tells-another-process-apart"
    channel = f"{prefix}:held"
    source = f"{prefix}-sender"
    held = (
        (yield HoldSending(channel, source, "first", 30.0)),
        (yield HoldSending(channel, source, "first", 30.0)),
        (yield HoldSending(channel, source, "second", 30.0)),
        (yield HoldSending(channel, source, "third", 30.0, "another-holder")),
    )
    _require(held == (False, False, True, False), law, held)


@do
def law_a_hold_counts_only_processes_started_before(prefix: str) -> "EffectGenerator[None]":
    """A hold that names when its process started (``started_ms``) counts only the other processes that started no
    later: the newest of three sees the two before it, the middle one sees only the oldest, the oldest none — so the
    starts take the words of clean ends in their order. A hold with no start (0) counts and is counted both ways."""
    law = "a-hold-counts-only-processes-started-before"
    channel = f"{prefix}:ordered"
    source = f"{prefix}-sender"
    held = (
        (yield HoldSending(channel, source, "newest", 30.0, "", 3000)),
        (yield HoldSending(channel, source, "middle", 30.0, "", 2000)),
        (yield HoldSending(channel, source, "oldest", 30.0, "", 1000)),
        (yield HoldSending(channel, source, "middle", 30.0, "", 2000)),
        (yield HoldSending(channel, source, "newest", 30.0, "", 3000)),
        (yield HoldSending(channel, source, "unknown", 30.0)),
    )
    _require(held == (False, False, False, True, True, True), law, held)


# The waits of the handover laws: short, so the laws run on a real server's wall clock as well as on a virtual one.
_SHORT_WAIT: Final = 0.2


@do
def law_a_wait_for_a_word_is_answered_by_what_changes(prefix: str) -> "EffectGenerator[None]":
    """``AwaitHandover`` answers by the words and the holds of the processes that started no later: it takes a word
    at once when none of them holds, answers ``False`` when its seconds end with no word, ``HandoverStillHeld`` when
    they end while one of them holds, and, waiting past them (``past_held``), ``True`` once that process leaves its
    word naming its token and ``False`` once it releases its hold without one."""
    law = "a-wait-for-a-word-is-answered-by-what-changes"
    channel = f"{prefix}:awaited"
    source = f"{prefix}-sender"
    none = yield AwaitHandover(channel, source, "new", _SHORT_WAIT, "", 2000)
    _require(none is False, f"{law} (no word, no hold)", none)
    yield LeaveHandover(channel, source)
    at_once = yield AwaitHandover(channel, source, "new", _SHORT_WAIT, "", 2000)
    _require(at_once is True, f"{law} (a word already left)", at_once)
    kept = yield KeepSending(channel, source, "previous", "", 1000)
    _require(kept is None, f"{law} (keeping the previous process's hold)", kept)
    held = yield AwaitHandover(channel, source, "new", _SHORT_WAIT, "", 2000)
    _require(isinstance(held, HandoverStillHeld), f"{law} (the previous process still holds)", held)
    waiting = yield Spawn(AwaitHandover(channel, source, "new", 0.0, "", 2000, True))
    yield LeaveHandover(channel, source, "", "previous")
    left = yield Wait(waiting)
    _require(left is True, f"{law} (the previous process left its word)", left)
    yield KeepSending(channel, source, "previous", "", 1000)
    waiting = yield Spawn(AwaitHandover(channel, source, "new", 0.0, "", 2000, True))
    yield ReleaseSending(channel, source, "previous")
    released = yield Wait(waiting)
    _require(released is False, f"{law} (the previous process released its hold without a word)", released)


@do
def law_keeps_of_one_process_make_one_hold(prefix: str) -> "EffectGenerator[None]":
    """Keeps of one process token are counted: its hold ends at its last ``ReleaseSending``; a hold of a process
    that started after the waiting one (or of another holder) is not waited behind."""
    law = "keeps-of-one-process-make-one-hold"
    channel = f"{prefix}:kept"
    source = f"{prefix}-sender"
    yield KeepSending(channel, source, "previous", "", 1000)
    yield KeepSending(channel, source, "previous", "", 1000)
    yield ReleaseSending(channel, source, "previous")
    still = yield AwaitHandover(channel, source, "new", 0.0, "", 2000)
    _require(isinstance(still, HandoverStillHeld), f"{law} (one keep is left)", still)
    yield ReleaseSending(channel, source, "previous")
    ended = yield AwaitHandover(channel, source, "new", 0.0, "", 2000)
    _require(ended is False, f"{law} (the last keep released)", ended)
    yield KeepSending(channel, source, "later", "", 3000)
    yield KeepSending(channel, source, "elsewhere", "another-holder", 1000)
    yield LeaveHandover(channel, source)
    taken = yield AwaitHandover(channel, source, "new", _SHORT_WAIT, "", 2000)
    _require(taken is True, f"{law} (a later process and another holder are not waited behind)", taken)
    yield ReleaseSending(channel, source, "later")
    yield ReleaseSending(channel, source, "elsewhere", "another-holder")


@dataclass(frozen=True)
class GapLawHarness:
    """How a gap law reaches the system under test: the broker is taken from the sending side only, and the
    receivers stay subscribed and connected.

    ``as_party`` = like ``EventLawHarness.as_party``. ``channel`` = the channel ``law_routes`` sends on.
    ``cut()`` = refuse every send. ``reopen()`` = take sends again without telling anyone waiting for the return.
    ``restore()`` = take sends again and tell everyone waiting. ``flap()`` = tell everyone waiting while sends are
    still refused (the broker went away again at once).
    """

    as_party: Callable[[str, tuple[type, ...], Program[object]], Program[object]]
    channel: str
    cut: Callable[[], Program[None]]
    reopen: Callable[[], Program[None]]
    restore: Callable[[], Program[None]]
    flap: Callable[[], Program[None]]


@do
def _heard_until_end(*types: type) -> "EffectGenerator[tuple[object, ...]]":
    """Publish the end note and list what arrives of ``types`` until it does (everything published earlier has
    arrived by then — the broker keeps one sender's order)."""
    yield Publish(LawNote("end"))
    heard: tuple[object, ...] = ()
    while True:
        came = yield WaitForEvent(*types, LawNote)
        if came == LawNote("end"):
            return heard
        heard = (*heard, came)


@do
def law_missed_notice_is_told_once_the_broker_is_back(harness: GapLawHarness) -> "EffectGenerator[None]":
    """A notice the broker could not take is not raised in the program: ``Publish`` answers ``NoticeGapMarked``.
    Once the broker is back, a subscriber that stayed connected is told once that the channel has a gap
    (``SourceMissed``)."""
    law = "missed-notice-is-told-once-the-broker-is-back"

    @do
    def misses_one() -> "EffectGenerator[None]":
        """Publish while sends are refused, bring the broker back, and list what arrives."""
        yield harness.cut()
        answer = yield Publish(LawNote("lost"))
        _require(isinstance(answer, NoticeGapMarked), f"{law} (answer while unreachable)", answer)
        yield harness.restore()
        # Nothing is published before the gap is heard: only the return can tell it (without it, this wait is
        # never answered).
        told = yield WaitForEvent(SourceMissed, LawNote)
        _require(told == SourceMissed("law-gap", harness.channel), law, told)
        heard = yield _heard_until_end(SourceMissed)
        _require(heard == (), f"{law} (told more than once)", heard)

    yield harness.as_party("law-gap", (SourceMissed, LawNote), misses_one())


@do
def law_gap_is_told_before_the_next_notice(harness: GapLawHarness) -> "EffectGenerator[None]":
    """Nobody tells the sender that the broker is back, but the next ``Publish`` gets through: the gap is told
    first, then the notice."""
    law = "gap-is-told-before-the-next-notice"

    @do
    def sends_after_a_silent_return() -> "EffectGenerator[None]":
        """Miss a notice, let sends through without telling the return, and publish the next one."""
        yield harness.cut()
        yield Publish(LawNote("lost"))
        yield harness.reopen()
        sent = yield Publish(LawNote("next"))
        _require(isinstance(sent, NoticeSent), f"{law} (answer after the return)", sent)
        heard = yield _heard_until_end(SourceMissed)
        _require(heard == (SourceMissed("law-next", harness.channel), LawNote("next")), law, heard)

    yield harness.as_party("law-next", (SourceMissed, LawNote), sends_after_a_silent_return())


@do
def law_latest_state_wins_after_a_gap(harness: GapLawHarness) -> "EffectGenerator[None]":
    """A worker-like state goes away and comes back with nothing else to tell the two apart: ``a`` is published
    ``gone`` while sends are refused, then ``here`` after the return. A receiver that applies each state it hears
    and catches up from the records on ``SourceMissed`` ends with ``here``."""
    law = "latest-state-wins-after-a-gap"
    records = {"a": "here"}

    @do
    def goes_and_comes_back() -> "EffectGenerator[None]":
        """Publish ``gone`` into the outage and ``here`` after it, keeping the records as the truth."""
        yield harness.cut()
        records["a"] = "gone"
        yield Publish(LawState("a", "gone"))
        records["a"] = "here"
        yield harness.restore()
        yield Publish(LawState("a", "here"))
        view = {"a": "unknown"}
        for came in (yield _heard_until_end(SourceMissed, LawState)):
            if isinstance(came, SourceMissed):
                view = dict(records)
            else:
                view[came.key] = came.value
        _require(view == {"a": "here"}, law, view)

    yield harness.as_party("law-latest", (SourceMissed, LawState, LawNote), goes_and_comes_back())


@do
def law_gap_keeps_the_order_of_later_notices(harness: GapLawHarness) -> "EffectGenerator[None]":
    """A notice published right after the return, while the gap may still be being told, never arrives before
    the gap: every ``LawNote`` heard comes after a ``SourceMissed``."""
    law = "gap-keeps-the-order-of-later-notices"

    @do
    def publishes_at_the_return() -> "EffectGenerator[None]":
        """Miss a notice, bring the broker back, and publish at once."""
        yield harness.cut()
        yield Publish(LawNote("lost"))
        yield harness.restore()
        yield Publish(LawNote("right-after"))
        heard = yield _heard_until_end(SourceMissed)
        _require(bool(heard) and isinstance(heard[0], SourceMissed), law, heard)
        _require(LawNote("lost") not in heard, f"{law} (a missed notice arrived)", heard)

    yield harness.as_party("law-order", (SourceMissed, LawNote), publishes_at_the_return())


@do
def law_gap_survives_a_second_cut(harness: GapLawHarness) -> "EffectGenerator[None]":
    """The broker comes back and goes away at once, before the gap could be told: the gap is kept and told at
    the next return."""
    law = "gap-survives-a-second-cut"

    @do
    def misses_through_a_flap() -> "EffectGenerator[None]":
        """Miss a notice, let the return be told while sends are still refused, then bring the broker back."""
        yield harness.cut()
        yield Publish(LawNote("lost"))
        yield harness.flap()
        yield harness.restore()
        heard = yield _heard_until_end(SourceMissed)
        _require(heard == (SourceMissed("law-flap", harness.channel),), law, heard)

    yield harness.as_party("law-flap", (SourceMissed, LawNote), misses_through_a_flap())


@do
def law_unsure_send_is_told_as_a_gap(harness: GapLawHarness) -> "EffectGenerator[None]":
    """A sender that cannot tell whether what an event announces happened (its write's answer did not come)
    publishes ``PublishGap(event)``: the event itself never arrives, and a subscriber that stayed connected is told
    the channel's gap (``SourceMissed``) — at once while the broker takes sends (``NoticeGapTold``), and once the
    broker is back when it does not (``NoticeGapMarked``)."""
    law = "unsure-send-is-told-as-a-gap"

    @do
    def unsure_twice() -> "EffectGenerator[None]":
        """Publish a gap while sends go through, then one while they are refused, and list what arrives."""
        told = yield PublishGap(LawNote("maybe"))
        _require(told == NoticeGapTold(harness.channel), f"{law} (answer while the broker takes sends)", told)
        heard = yield _heard_until_end(SourceMissed)
        _require(heard == (SourceMissed("law-unsure", harness.channel),), f"{law} (told at once)", heard)
        yield harness.cut()
        marked = yield PublishGap(LawNote("maybe-again"))
        _require(isinstance(marked, NoticeGapMarked), f"{law} (answer while unreachable)", marked)
        yield harness.restore()
        heard = yield _heard_until_end(SourceMissed)
        _require(heard == (SourceMissed("law-unsure", harness.channel),), f"{law} (told after the return)", heard)

    yield harness.as_party("law-unsure", (SourceMissed, LawNote), unsure_twice())


EVENT_LAWS: Final = (
    law_subscription_precedes_the_body,
    law_start_is_told_after_the_subscription,
    law_start_and_return_are_told_once,
)
"""The upper-layer laws (each takes an ``EventLawHarness``)."""

GAP_LAWS: Final = (
    law_missed_notice_is_told_once_the_broker_is_back,
    law_gap_is_told_before_the_next_notice,
    law_latest_state_wins_after_a_gap,
    law_gap_keeps_the_order_of_later_notices,
    law_gap_survives_a_second_cut,
    law_unsure_send_is_told_as_a_gap,
)
"""The laws of a sender the broker could not take a notice from (each takes a ``GapLawHarness``)."""

BROKER_LAWS: Final = (
    law_notice_reaches_only_current_subscribers,
    law_clean_ends_are_taken_once_each,
    law_a_hold_tells_another_process_apart,
    law_a_hold_counts_only_processes_started_before,
    law_a_wait_for_a_word_is_answered_by_what_changes,
    law_keeps_of_one_process_make_one_hold,
)
"""The lower-layer laws (each takes the prefix of the names it may use)."""
