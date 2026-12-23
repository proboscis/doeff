"""Events between processes: ``notice_events_handler`` wraps a business program so that its ``Publish`` and
``WaitForEvent`` reach other processes through a notice broker.

The business program keeps its shape — ``Publish(event)`` and ``WaitForEvent(types...)`` — and never names a
channel. Channels live in the arguments of this factory: the source's name and the routes (one ``NoticeRoute``
per event type).

Order of handlers (outer → inner)::

    subscribed_event_handler(bus, subscriber, types)   # the one that answers WaitForEvent
      → clock handler (GetTime / WaitWithin)           # only used while the broker is unreachable
        → broker_patience_handler(BrokerPatience(seconds))  # anywhere outside the wrapper: answers ReadBrokerPatience
          → memory_notice_handler(broker) | redis_notice_handler(url, timeout_seconds) → broker_back_by_retry(retry_seconds)
            → notice_events_handler(source, routes)
              → business program

What the wrapper does:

- Sending. ``Publish(event)`` of a routed type becomes ``Announce`` and answers ``NoticeSent(receivers)`` — the
  broker's count of subscribers that received it (``0`` = nobody was listening; the sender decides what that
  means). An unrouted type goes on to the outer handler (the bus inside the process) as before, without calling
  the wrapper: its handler around the body declares the Publish classes of its routed types only
  (``publish_effect_type``), and the waits only when it reads channels, so the VM skips it for every other effect
  (a wrapper costs no step for what it does not route).
- What the broker could not take (the one place a sender's failed notice is handled
  ADR-DOE-EVENTS-002 R5). ``Publish`` never raises for it; it answers one of a closed set: ``NoticeSent``, or,
  by the route's ``when_unsent``, ``NoticeGapMarked`` (``MarkGap`` — the channel is marked as having a gap) or
  ``NoticeDropped`` (``Drop`` — nothing is kept, for what is stale at once). What is kept is only the mark of a
  channel, never the event: a gap is told as one fixed notice on that channel (``Announce.gap``), which a reading
  wrapper turns into ``SourceMissed`` so its program catches up once from its records. A gap is told when the
  broker is back (one task waits for ``AwaitBrokerBack``), before the next ``Publish`` that gets through, and on
  the channels of ``MarkGap.start_channels`` when the sender starts (its previous process may have ended with a
  mark) — but on a start channel handed over (``MarkGap.hand_over``) where the previous process left word of a
  clean end: a body that ends normally with no mark leaves one word per such start channel with the broker
  (``LeaveHandover``), and a start that takes one (``TakeHandover``) tells no gap there. A process that winds its
  body down when asked to stop (a deploy's restart) so no longer makes every reader catch up; a process that fell,
  was cancelled, or ended holding a mark leaves nothing, and its next start tells the gap as before. A start that
  waits for the word (``MarkGap.hand_over_wait``) keeps waiting past its wait while the process before it still holds
  (``KeepSending`` — every wrapper that waits holds the channel for its process all along its body, and the broker
  keeps the hold): a process draining beside its successor has not ended, so there is nothing yet it ended holding.
  The wait itself is the broker's (``AwaitHandover``): it answers when a word is left, a hold ends or the wait runs
  out, never on an interval. While a channel has a
  gap marked, every ``Publish`` of that channel that has not begun waits until the gap is told, so nothing sent after
  a miss arrives before its gap; the other channels go on. The marks belong to one wrapped body and are bounded by the
  number of channels. When a ``Publish`` told the last gap, the task waiting for the return is stopped. When nothing can answer
  ``AwaitBrokerBack``, that task fails, the marks stay for the next ``Publish``, and the failure is raised when
  the body ends. When the body ends, the waiting task is stopped and the marks are gone.
- How many at once. The sends of different tasks go to the broker beside each other, on one channel as on many, at
  most ``sends_at_once`` of one wrapper at a time (the others queue, first come, first served). Their order of arrival
  is not promised: a reader tells an old notice by the version it carries, or reads its records. What one task
  publishes in turn keeps its order. (Every send went through one exit until 2026-12-23, and 35 tasks that published
  together on a busy machine waited 10.6 s for it.)
- What the sender cannot tell happened. ``PublishGap(event)`` marks the channel
  ``event`` would travel on, without sending ``event``, and tells the marks at once through the same exits
  (answers ``NoticeGapTold``). What the broker cannot take stays marked like the gap of a missed ``Publish``
  (answers ``NoticeGapMarked``); a ``Drop`` route keeps nothing (``NoticeDropped``). A sender uses it when the
  answer of a write did not come: the write may have landed, and its receivers would otherwise not learn of it
  before their next start.
- Receiving. Before the body runs, the wrapper subscribes the channels its routes read and — only after the
  broker confirmed the subscription — publishes ``SourceStarted`` on the bus. Then one task waits for notices
  and publishes each received event on the bus; the body receives them one at a time with ``WaitForEvent``, or
  all that have arrived at once with ``WaitForEvents`` (the wrapper does not answer either, it only adds
  ``SourceFailed`` to the wait like doeff-records' signal source).
  Every notice received is published; one that no route of this wrapper can decode fails the source by name.
- What is not delivered. A notice reaches the subscribers connected when it is announced. Notices announced
  before the subscription, or while the connection was lost, never arrive. The wrapper does not fill that gap:
  the program that names ``SourceStarted`` / ``SourceResumed`` in its subscription catches up once from its
  records each time it receives one — both are published only after the subscription is in place, so nothing
  announced after the program's catch-up read is missed.
- Kept routes (``NoticeRoute(kept=True)``). Their events are sent with
  ``Announce(kept=True)`` (the broker keeps each in the channel's log) and their channels are read as the reader
  named ``source``: the source acknowledges each notice once its event is on the bus (``AckAnnouncement``), and
  the broker's handler hands out again a notice not acknowledged in time, and goes on from where the reader was
  after a lost connection. A notice lost between the broker and the bus is therefore received later instead of
  never; an event may then arrive twice (the reader handles repeats as it handles a catch-up).
- Broker outages. When the wait for a notice answers ``BrokerUnreachable`` the source publishes
  ``SourceStalled``, waits for ``AwaitBrokerBack`` up to its patience (one ``WaitWithin`` — no retry on a
  timer), subscribes again, and after the broker confirmed publishes ``SourceResumed`` once. Past the patience
  it fails with ``NoticeSourceUnreachable`` (``SourceFailed`` reaches the body). The stall's start is one warning
  in the process's log. A broker unreachable at the first subscription is the same outage: ``SourceStalled``,
  then ``SourceResumed`` and ``SourceStarted`` once the subscription is confirmed. The patience is the
  composition's: the source asks ``ReadBrokerPatience`` when an outage begins (like doeff-records' sources ask
  theirs), and an outer ``broker_patience_handler`` answers it (no default — a composition that placed none falls at
  its first outage, naming the effect; the composition answers it from the same value as its other
  stores' patience, so no second copy of the seconds is kept beside the routes).
- Stopping. The source task and the task waiting for the return end by ``Cancel`` when the body ends; their waits
  have no time limit of their own. Then the subscription the source held is closed (``CloseSubscription``) — when
  the body ends normally, by an error, or by a cancel from outside — so a process that wraps body after body under
  one broker handler holds no subscription of a body that ended.
  A cancel can land while the answer of a ``Spawn`` (the task's handle) is still queued, and the scheduler then drops
  the answer: the spawner never learns the task it made. The source task ends by itself when the wrapper has ended
  (``_Reading``); the tasks that wait for the broker's return (the watcher of an outage, the one telling the gaps)
  do not begin before their spawner holds their handle (``_claimed_tasks``) — a wait for the return ends
  by nothing but a cancel.

The channels a wrapper reads are fixed when it is built (``_Plan.reads`` is the one place that holds them).
"""

import logging
import os
import uuid
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime
from functools import partial
from typing import TYPE_CHECKING, Final, Generic, TypeVar, Union, final

from doeff_core_effects import (
    Cancel,
    CompletePromise,
    CreatePromise,
    Promise,
    Race,
    ShieldEnter,
    ShieldExit,
    Spawn,
    Task,
    TaskCancelledError,
    Wait,
    shielded,
)
from doeff_time import GetTime, GetTimeEffect, WaitWithin, WaitWithinEffect

from doeff import K, Pass, Program, Resume, ResumeThrow, do
from doeff import handler as _program_handler
from doeff_events._effects.events import (
    GapAnswer,
    NoticeDropped,
    NoticeSent,
    Publish,
    PublishAnswer,
    PublishEffect,
    PublishGapEffect,
    SourceFailed,
    SourceMissed,
    SourceResumed,
    SourceStalled,
    SourceStarted,
    WaitForEventEffect,
    WaitForEventsEffect,
    publish_effect_type,
)
from doeff_events._effects.notices import (
    _GAP_NOTICE,
    AckAnnouncement,
    Announce,
    Announcement,
    AwaitBrokerBack,
    AwaitHandover,
    BrokerPatience,
    BrokerUnreachable,
    ChannelSubscription,
    CloseSubscription,
    HandoverStillHeld,
    KeepSending,
    LeaveHandover,
    NextAnnouncement,
    ReadBrokerPatience,
    ReleaseSending,
    SubscribeChannels,
    TakeHandover,
)
from doeff_events._handlers._claimed_tasks import KeptHandle, let_begin, notice_site, spawn_held
from doeff_events._handlers._notice_sends import (
    NoticeSends,
    gap_told_now,
    gaps_told,
    marked_gaps_told,
    sent_or_marked,
)
from doeff_events._handlers._send_gate import SendGate, through
from doeff_events._handlers._stopped_tasks import stop_task, stop_tasks

if TYPE_CHECKING:
    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

_E = TypeVar("_E")
_T = TypeVar("_T")

_logger = logging.getLogger(__name__)


@dataclass(frozen=True)
class MarkGap:
    """``when_unsent`` of a route whose missed events matter: the channel is marked as having a gap, and the gap is
    told (``SourceMissed`` at the receivers, who catch up from their records). ``start_channels`` = the channels
    to tell a gap on when the sender starts, for what its previous process may have ended holding. ``hand_over`` =
    the start gap is skipped after a clean end: a body that ends normally with no mark leaves word on its start
    channels (``LeaveHandover``) and the next start that takes it (``TakeHandover``) tells no gap there — the broker
    handler under the wrapper must answer both (the memory and Redis handlers do). Off by default, so a broker that
    does not know them (a test's own answerer of ``Announce``) keeps working; a channel is handed over only when
    every route that names it as a start channel says so. ``hand_over_wait`` = how many seconds a start that finds
    no word waits for one before it tells the gap: a process that starts before its previous one has ended (a host
    that drains its work beside its successor) finds the word only when the previous one ends. The body runs while
    the start waits; a body that ends before the word came leaves no word itself. The longest wait of the routes
    that name a channel holds there. The wait is counted from when no other process holds the channel any more
    (``KeepSending``): a wrapper with a wait holds the channel for its process all along its body, so a previous process
    that drains longer than the wait is waited for until it ends or its hold runs out (``SENDING_HOLD_SECONDS`` after it
    died, on Redis)."""

    start_channels: tuple[str, ...] = ()
    hand_over: bool = False
    hand_over_wait: float = 0.0

    def __post_init__(self) -> None:
        if self.hand_over_wait < 0:
            raise ValueError(f"MarkGap.hand_over_wait must not be negative: {self.hand_over_wait!r}")
        if self.hand_over_wait > 0 and not self.hand_over:
            raise ValueError("MarkGap.hand_over_wait waits for a word of a clean end: it needs hand_over=True")


@dataclass(frozen=True)
class Drop:
    """``when_unsent`` of a route whose events are stale at once: a missed event is not kept and nothing is told."""


WhenUnsent = MarkGap | Drop
"""What a route does with an event the broker could not take (a closed choice, written on every route)."""


@dataclass(frozen=True)
class NoticeRoute(Generic[_E]):
    """How one event type travels through the broker (one row of the route table).

    ``event_type`` = the type a program publishes and waits for.
    ``wire_name`` = the name that tells this type apart on the wire (several types may share a channel).
    ``channel`` = the channel an event is sent to, decided from the event's value.
    ``encode`` = event → text (JSON by convention). ``decode`` = text → event.
    ``when_unsent`` = what is done with an event the broker could not take (``MarkGap`` or ``Drop``).
    ``reads`` = the channels this side receives the type from; ``()`` = this side only sends.
    ``kept`` = the type travels on kept channels (``Announce(kept=True)``): the broker keeps each event in the
    channel's log, and a reader that did not handle one is handed it again (the module's notes). Every side of a
    channel names the same ``kept`` — a sender that does not would send where its readers never look.
    """

    event_type: type[_E]
    wire_name: str
    channel: Callable[[_E], str]
    encode: Callable[[_E], str]
    decode: Callable[[str], _E]
    when_unsent: WhenUnsent
    reads: tuple[str, ...] = ()
    kept: bool = False


SENDS_AT_ONCE: Final = 16
"""How many notices one wrapper has on their way to the broker at most, unless its factory is told otherwise."""

_SENDS_AT_ONCE_MOST: Final = 32
"""The most a factory may be told: the wrappers of a process share the broker client's pool of connections (redis-py
allows 100 by default), and a send that finds the pool full falls (``BrokerConnectionsExhausted``)."""


@final
@dataclass(eq=False, slots=True)
class _AwaitedWords:
    """The start channels still waiting for the word of a clean end (``MarkGap.hand_over_wait``): not marked yet, not
    handed over either."""

    _mut_starts: "tuple[_StartChannel, ...]" = field(default=(), init=False)

    def expect(self, starts: "tuple[_StartChannel, ...]") -> None:
        """Note the channels before the task that waits for them is made."""
        self._mut_starts = starts

    def answered(self, start: "_StartChannel") -> None:
        """Take off a channel whose wait is over."""
        self._mut_starts = tuple(other for other in self._mut_starts if other != start)

    def taken(self) -> "tuple[_StartChannel, ...]":
        """Take off every channel still waiting, for the body's end to settle."""
        starts, self._mut_starts = self._mut_starts, ()
        return starts


@final
@dataclass(eq=False, slots=True)
class _Holds:
    """The start channels a body holds for its process (``KeepSending``) and has not released yet."""

    _mut_channels: tuple[str, ...] = field(default=(), init=False)

    def began(self, channel: str) -> None:
        """Note that ``channel`` is held."""
        self._mut_channels = (*self._mut_channels, channel)

    def ended(self, channel: str) -> None:
        """Note that the hold of ``channel`` ended."""
        self._mut_channels = tuple(held for held in self._mut_channels if held != channel)

    def has(self, channel: str) -> bool:
        """Whether ``channel`` is held."""
        return channel in self._mut_channels

    def taken(self) -> tuple[str, ...]:
        """Take off every channel still held, for the caller to release."""
        channels, self._mut_channels = self._mut_channels, ()
        return channels


@final
@dataclass(frozen=True, eq=False, slots=True)
class _Handover:
    """What one wrapped body keeps on its start channels for the words of clean ends (``MarkGap.hand_over``)."""

    words: _AwaitedWords = field(default_factory=_AwaitedWords, init=False)
    # The task that waits for ``words`` (the body's end stops it).
    waiter: KeptHandle = field(default_factory=KeptHandle, init=False)
    holds: _Holds = field(default_factory=_Holds, init=False)


@final
class _Reading:
    """The subscription the source holds right now — what the wrapper closes when the body ends. ``None`` = none:
    the wrapper reads nothing, or the source gave a dead subscription up and the broker has not confirmed the
    next one yet. ``_mut_ended`` = the wrapper is closing for good: its source, if it still runs, is nobody's any more
    (a cancel that lands before the wrapper holds the source task's handle leaves the source beside the wrapper, which
    can then neither stop it nor tell it apart from a source that lost its connection). ``_mut_source_error`` records
    an unexpected exit of the source task (external cancel or early return while ``_mut_ended`` is ``False``) so the
    wrapper distinguishes it from its own cancellation."""

    __slots__ = ("_mut_ended", "_mut_held", "_mut_source_error")

    def __init__(self, held: ChannelSubscription | None) -> None:
        """Start holding the first subscription (``None`` for a wrapper that reads nothing)."""
        self._mut_held = held
        self._mut_ended = False
        self._mut_source_error: Exception | None = None


class NoticeSourceUnreachable(RuntimeError):
    """The broker did not come back within the patience the composition answered (``ReadBrokerPatience``) — the
    process falls and its restart starts over."""


class UnroutedNotice(LookupError):
    """A notice arrived on a channel this source reads, with a wire name none of its routes for that channel
    knows. It is not dropped silently: the source fails and names it."""


class NoticeSourceStopped(RuntimeError):
    """The source task ended while the wrapped body was still running (an unexpected normal return or an external
    cancel, not the wrapper stopping it) — the body is stopped so it never runs on without its source."""


@dataclass(frozen=True)
class _StartChannel:
    """A channel a sender tells a gap on when it starts (``MarkGap.start_channels``); ``kept`` = a route that names it
    is a kept route, so its gap notice goes to the channel's log too; ``hand_over`` = every route that names it hands
    it over (``MarkGap.hand_over``); ``wait`` = the longest ``MarkGap.hand_over_wait`` of those routes."""

    channel: str
    kept: bool
    hand_over: bool
    wait: float = 0.0


@dataclass(frozen=True)
class _ReadChannels:
    """The channels one wrapper reads (first-seen order, no repeats): fixed when it is built."""

    names: tuple[str, ...]
    # Those of them that are kept channels (read from their log).
    kept: tuple[str, ...]

    def subscribing(self, reader: str) -> SubscribeChannels:
        """The subscription of these channels (the kept ones are read as the reader named ``reader``)."""
        return SubscribeChannels(self.names, kept=self.kept, reader=reader if self.kept else None)

    def answered(self) -> tuple[type[object], ...]:
        """The waits of the body that a wrapper reading these channels answers. One that reads nothing has no source
        whose failure could end the body's wait: the waits go outward as they are, without it (``()``)."""
        return (WaitForEventEffect, WaitForEventsEffect) if self.names else ()


@dataclass(frozen=True)
class _Plan:
    """What one wrapper carries for whom, checked: who it speaks as to the broker (``source``, and ``holder`` for the
    words of clean ends), the routes of its events and the channels they are read from. The patience is not part of it:
    the source asks it when the broker goes away (``_asked_patience``). Neither is how many notices leave at once: that
    is the gate's (``_run``)."""

    source: str
    # The name the words of clean ends are kept under besides the source (``notice_events_handler``'s
    # ``hand_over_holder`` — "" = the source's alone).
    holder: str
    routes: tuple[NoticeRoute[object], ...]
    reads: _ReadChannels

    def answered(self) -> tuple[type[object], ...]:
        """The effect classes the handler around the body answers (``()`` = none). ``PublishGap`` has one class for
        every event type: a wrapper with routes answers it, passing on the types it does not route."""
        if not self.routes:
            return self.reads.answered()
        published = tuple(publish_effect_type(route.event_type) for route in self.routes)
        return (*published, PublishGapEffect, *self.reads.answered())

    def start_channels(self) -> tuple[_StartChannel, ...]:
        """The start channels of the ``MarkGap`` routes (first-seen order, no repeats — routes that share a channel
        tell and hand over one gap there)."""
        found: dict[str, _StartChannel] = {}
        for route in self.routes:
            if isinstance(route.when_unsent, MarkGap):
                for channel in route.when_unsent.start_channels:
                    seen = found.get(channel)
                    found[channel] = (
                        _StartChannel(
                            channel, route.kept, route.when_unsent.hand_over, route.when_unsent.hand_over_wait
                        )
                        if seen is None
                        else _StartChannel(
                            channel,
                            seen.kept or route.kept,
                            seen.hand_over and route.when_unsent.hand_over,
                            max(seen.wait, route.when_unsent.hand_over_wait),
                        )
                    )
        return tuple(found.values())

    def route_of(self, event: object) -> NoticeRoute[object] | None:
        """The route an event is sent by (by its exact type), or ``None`` for an event that stays in the process."""
        return next((route for route in self.routes if type(event) is route.event_type), None)

    def decoded(self, notice: Announcement) -> object:
        """The event of a received notice, by the route that reads its channel under its wire name; a gap notice
        on a channel this source reads is ``SourceMissed``."""
        if notice.is_gap and notice.channel in self.reads.names:
            return SourceMissed(source=self.source, channel=notice.channel)
        route = next(
            (known for known in self.routes if known.wire_name == notice.name and notice.channel in known.reads),
            None,
        )
        if route is None:
            raise UnroutedNotice(
                f"source {self.source!r}: no route reads the notice {notice.name!r} from channel {notice.channel!r}"
            )
        return route.decode(notice.body)


def _checked_limit(source: str, sends_at_once: int) -> int:
    """``sends_at_once`` if a factory may be told it, else an error that names what is wrong."""
    if type(sends_at_once) is not int:
        raise TypeError(f"notice_events_handler({source!r}): sends_at_once must be an int, got {sends_at_once!r}")
    if not SENDS_AT_ONCE <= sends_at_once <= _SENDS_AT_ONCE_MOST:
        raise ValueError(
            f"notice_events_handler({source!r}): sends_at_once must be {SENDS_AT_ONCE} to {_SENDS_AT_ONCE_MOST}, "
            f"got {sends_at_once!r}"
        )
    return sends_at_once


def _checked_plan(source: str, routes: tuple[NoticeRoute[object], ...], hand_over_holder: str = "") -> _Plan:
    """Check the factory's arguments once, when the handler is built, and name what is wrong."""
    if not isinstance(source, str) or not source:
        raise ValueError("notice_events_handler: source must be a non-empty string")
    if not isinstance(hand_over_holder, str):
        raise TypeError(f"notice_events_handler({source!r}): hand_over_holder must be a string, got {hand_over_holder!r}")
    for route in routes:
        if not isinstance(route, NoticeRoute):
            raise TypeError(f"notice_events_handler: routes must be NoticeRoute values, got {route!r}")
        if not isinstance(route.when_unsent, MarkGap | Drop):
            raise TypeError(
                f"notice_events_handler: the route {route.wire_name!r} must say what is done with an event the broker "
                f"could not take (when_unsent = MarkGap(...) or Drop()), got {route.when_unsent!r}"
            )
        if route.wire_name == _GAP_NOTICE:
            raise ValueError(f"notice_events_handler: the wire name {_GAP_NOTICE!r} is the gap notice's own")
    types = tuple(route.event_type for route in routes)
    names = tuple(route.wire_name for route in routes)
    if len(set(types)) != len(types) or len(set(names)) != len(names):
        raise ValueError(f"notice_events_handler({source!r}): an event type or a wire name is routed twice")
    channels = tuple(dict.fromkeys(name for route in routes for name in route.reads))
    kept = tuple(dict.fromkeys(name for route in routes if route.kept for name in route.reads))
    plain = frozenset(name for route in routes if not route.kept for name in route.reads)
    if plain & frozenset(kept):
        raise ValueError(
            f"notice_events_handler({source!r}): the channels {sorted(plain & frozenset(kept))!r} are read both as kept "
            "channels and as Pub/Sub channels — every route of a channel names the same kept"
        )
    return _Plan(source=source, holder=hand_over_holder, routes=routes, reads=_ReadChannels(channels, kept))


@do
def _asked_patience(plan: _Plan) -> "EffectGenerator[float]":
    """Ask the composition how long this wrapper's source waits for an unreachable broker (seconds)."""
    answer: object = yield ReadBrokerPatience()
    if not isinstance(answer, BrokerPatience):
        raise TypeError(
            f"notice_events_handler({plan.source!r}): ReadBrokerPatience must be answered with a BrokerPatience, "
            f"got {answer!r}"
        )
    return float(answer.seconds)


@do
def _back_announced(promise: Promise[bool]) -> "EffectGenerator[None]":
    """The watcher task: wait for the broker's return and complete ``promise`` (the source waits on the promise
    with a deadline; the watcher itself has none)."""
    yield AwaitBrokerBack()
    yield CompletePromise(promise, True)


@do
def _came_back_within(source: str, seconds: float) -> "EffectGenerator[bool]":
    """Wait for the broker's return for at most ``seconds`` (True = it is back). One watcher task receives the
    answer of ``AwaitBrokerBack`` and one ``WaitWithin`` waits for it — nothing is retried on a timer."""
    if seconds <= 0:
        return False
    promise: Promise[bool] = yield CreatePromise()
    watching = _back_announced(promise)
    held = yield spawn_held(watching, notice_site(watching, source))
    watcher = held.task
    # The stop effects run on an exception and on the normal end, not in ``finally``: yielding inside the
    # GeneratorExit of a discarded process is an error (the same reason as doeff-records' came-back-within).
    try:
        yield let_begin(held)
        came = yield WaitWithin(promise.future, seconds)
    except Exception:
        yield stop_task(watcher)
        raise
    failed = yield stop_task(watcher)
    if failed is not None:
        # Nobody could tell whether the broker is back (for example no handler answers AwaitBrokerBack).
        raise failed
    return came is not None


@do
def _subscribed_after_outage(plan: _Plan, first: BrokerUnreachable) -> "EffectGenerator[ChannelSubscription]":
    """Get past a broker outage without falling: ask the composition's patience (``ReadBrokerPatience`` — once per
    outage, at its start), publish ``SourceStalled``, wait for the broker's return up to the patience (counted from the
    first failure), and subscribe again. Each new attempt follows an answer of
    ``AwaitBrokerBack`` — not a timer. Answers the new, confirmed subscription; past the patience raises
    ``NoticeSourceUnreachable``."""
    # Asked here, at the stall, like doeff-records' sources ask theirs: a composition with no answer falls naming the
    # question when its broker first goes away.
    patience: float = yield _asked_patience(plan)
    since: datetime = yield GetTime()
    # Nothing else is seen until the broker is back or the patience is over: the stall's start is one line in the
    # process's log (a full pool of connections stalled a source silently for 900 s).
    _logger.warning(
        "notice source %r stalled: the broker is unreachable (%s); waiting up to %s s for its return",
        plan.source,
        first.detail,
        patience,
    )
    yield Publish(SourceStalled(source=plan.source, detail=first.detail, since=since))
    answer: ChannelSubscription | BrokerUnreachable = first
    while isinstance(answer, BrokerUnreachable):
        now: datetime = yield GetTime()
        back = yield _came_back_within(plan.source, patience - (now - since).total_seconds())
        if not back:
            raise NoticeSourceUnreachable(
                f"source {plan.source!r}: the notice broker did not come back within {patience} s: {answer.detail}"
            )
        answer = yield plan.reads.subscribing(plan.source)
    return answer


@do
def _first_subscription(plan: _Plan) -> "EffectGenerator[ChannelSubscription]":
    """Subscribe the channels before the body runs; a broker that is unreachable at the start is waited for like
    any outage, and its end is told like any outage's: ``SourceResumed`` once the broker confirmed the new
    subscription (``SourceStalled`` promises it — a program that keeps the stalled sources until their return
    would otherwise hold this one as stalled until the process ends). Answers once the
    broker confirmed the subscription."""
    answer = yield plan.reads.subscribing(plan.source)
    if isinstance(answer, BrokerUnreachable):
        answer = yield _subscribed_after_outage(plan, answer)
        yield Publish(SourceResumed(source=plan.source))
    return answer


@do
def _read_notices(plan: _Plan, subscription: ChannelSubscription, reading: _Reading) -> "EffectGenerator[None]":
    """The source task: wait for the next notice and publish its event on the bus. When the connection is lost,
    give the dead subscription up, get past the outage, and tell ``SourceResumed`` — after the new subscription
    is confirmed. ``reading`` follows the subscription it holds. It ends only by ``Cancel`` (the wait has no time
    limit — the cancel ends it), by failing, or by itself when the wrapper has ended (``reading._mut_ended``: the
    wrapper's cancel reached it before it held this task's handle, so the cancel could not stop it — it ends here,
    and a subscription closed by the wrapper is not read as a broker that went away)."""
    current = subscription
    while True:
        if reading._mut_ended:
            return None
        notice = yield NextAnnouncement(current)
        if reading._mut_ended:
            return None
        if isinstance(notice, BrokerUnreachable):
            yield CloseSubscription(current)
            reading._mut_held = None
            current = yield _subscribed_after_outage(plan, notice)
            if reading._mut_ended:
                # The wrapper ended while this source waited for the broker: nobody will close what it just made.
                yield CloseSubscription(current)
                return None
            reading._mut_held = current
            yield Publish(SourceResumed(source=plan.source))
        else:
            yield Publish(plan.decoded(notice))
            if notice.receipt:
                # A kept channel's notice is acknowledged once it is on the bus: one that never got here (the task
                # stopped, or it was lost on the way up) is handed out again by the broker's handler.
                yield AckAnnouncement(current, notice)


@do
def _subscription_closed(reading: _Reading) -> "EffectGenerator[None]":
    """Close the subscription the stopped source held, if it held one (once — it is then held by nobody), and mark
    the wrapper ended so that a source this wrapper could not stop ends itself."""
    reading._mut_ended = True
    held, reading._mut_held = reading._mut_held, None
    if held is not None:
        # Shielded: it runs on a cancelled wrapper's way out too, where waits raise again.
        yield shielded(CloseSubscription(held))


@do
def _failure_announced(
    source: str, reading: _Reading, program: "Program[None]"
) -> "EffectGenerator[None]":
    """The body of the source task: if it falls, is cancelled externally while the wrapper is still running, or
    returns while the wrapper is still running, publish ``SourceFailed`` with its error first (so a body waiting on
    the bus receives it too) and fail the task so ``_run``'s ``Race`` stops the body immediately even when the body
    is busy or holds its own subscriber queue."""
    try:
        yield program
    except TaskCancelledError as error:
        if reading._mut_ended:
            raise
        stopped = NoticeSourceStopped(
            f"source {source!r}: the notice source task was cancelled while the body was still running"
        )
        reading._mut_source_error = stopped
        yield shielded(Publish(SourceFailed(source=source, error=stopped)))
        raise stopped from error
    except Exception as error:
        yield Publish(SourceFailed(source=source, error=error))
        raise
    if not reading._mut_ended:
        stopped = NoticeSourceStopped(
            f"source {source!r}: the notice source task returned while the body was still running"
        )
        reading._mut_source_error = stopped
        yield Publish(SourceFailed(source=source, error=stopped))
        raise stopped


@do
def _announced(route: NoticeRoute[object], channel: str, event: object) -> "EffectGenerator[int | BrokerUnreachable]":
    """Announce one event as its route writes it, answering what the broker answered."""
    receivers: int | BrokerUnreachable = yield Announce(
        channel, route.wire_name, route.encode(event), kept=route.kept
    )
    return receivers


@do
def _sent_or_dropped(
    places: SendGate, announcing: "Program[int | BrokerUnreachable]"
) -> "EffectGenerator[PublishAnswer]":
    """Send one event whose miss is not kept, answering ``NoticeSent`` or ``NoticeDropped``. It waits for a place only,
    never for a gap."""
    receivers = yield through(places, announcing)
    if isinstance(receivers, BrokerUnreachable):
        return NoticeDropped(detail=receivers.detail)
    return NoticeSent(receivers)


@do
def _sent(sends: NoticeSends, route: NoticeRoute[object], event: object) -> "EffectGenerator[PublishAnswer]":
    """Send one routed event, answering by what its route does with a miss (``when_unsent``). Sends of different tasks
    run beside each other, up to ``sends_at_once``, and are not promised to arrive in the order they came; what one task
    publishes in turn leaves in that order (each ``Publish`` answers once the broker took it)."""
    channel = route.channel(event)
    announcing = _announced(route, channel, event)
    match route.when_unsent:
        case Drop():
            answer: PublishAnswer = yield _sent_or_dropped(sends.places, announcing)
        case MarkGap():
            answer = yield sent_or_marked(sends, channel, route.kept, announcing)
    return answer


@do
def _gap_published(sends: NoticeSends, route: NoticeRoute[object], event: object) -> "EffectGenerator[GapAnswer]":
    """Tell the gap of ``event``'s channel (``PublishGap``), answering by what its route does with a miss
    (``when_unsent``): the channel is marked like a missed send and told now, or nothing is kept (``Drop``)."""
    match route.when_unsent:
        case Drop():
            return NoticeDropped(detail=f"the route {route.wire_name!r} drops what it misses: no gap is kept")
        case MarkGap():
            answer: GapAnswer = yield gap_told_now(sends, route.channel(event), route.kept)
            return answer


def _foreign_failure(plan: _Plan, wanted: tuple[type[object], ...], came: object) -> bool:
    """Whether ``came`` is a failure of another source on the same bus that the body did not ask for (it asks for
    failures by naming ``SourceFailed``) — such a failure is not this body's, and the wait drops it."""
    return isinstance(came, SourceFailed) and came.source != plan.source and SourceFailed not in wanted


def _own_failure(plan: _Plan, came: object) -> SourceFailed | None:
    """``came`` if it is the failure of this wrapper's source (the body's wait ends with its error), else ``None``."""
    return came if isinstance(came, SourceFailed) and came.source == plan.source else None


def _body_handler(plan: _Plan, sends: NoticeSends) -> "ProgramHandler":
    """The handler around the body: sends routed ``Publish`` (marking what the broker cannot take) and passes
    ``WaitForEvent`` / ``WaitForEvents`` outward with ``SourceFailed`` added, so that a failure of this wrapper's
    source ends the body's wait with its error. Its effect annotation is ``plan.answered()`` (read per closure by the
    VM), so it is not called for an unrouted ``Publish``, nor for a wait when the wrapper reads nothing; the clauses
    below still pass such an effect on if it comes."""
    answered = Union[plan.answered()]  # noqa: UP007 — the VM's filter needs a union of the runtime classes

    @do
    def handler(effect: answered, k: K) -> "EffectGenerator[object]":  # pyright: ignore[reportInvalidTypeForm] — a union of the per-type Publish classes chosen when the wrapper is built (doeff_vm._effect_types reads it per closure)
        """Translate one effect of the body (see ``_body_handler``)."""
        match effect:
            case PublishEffect(event=event):
                route = plan.route_of(event)
                if route is None:
                    yield Pass(effect, k)
                    return None
                answer = yield _sent(sends, route, event)
                return (yield Resume(k, answer))
            case PublishGapEffect(event=event):
                route = plan.route_of(event)
                if route is None:
                    yield Pass(effect, k)
                    return None
                told = yield _gap_published(sends, route, event)
                return (yield Resume(k, told))
            case WaitForEventEffect(event_types=wanted):
                came = yield WaitForEventEffect((*wanted, SourceFailed))
                while _foreign_failure(plan, wanted, came):
                    came = yield WaitForEventEffect((*wanted, SourceFailed))
                failure = _own_failure(plan, came)
                if failure is not None:
                    return (yield ResumeThrow(k, failure.error))
                return (yield Resume(k, came))
            case WaitForEventsEffect(event_types=wanted):
                kept: tuple[object, ...] = ()
                # Wait again while every event that came was another source's failure the body did not ask for.
                while not kept:
                    came_all: tuple[object, ...] = yield WaitForEventsEffect((*wanted, SourceFailed))
                    failure = next((own for came in came_all if (own := _own_failure(plan, came)) is not None), None)
                    if failure is not None:
                        return (yield ResumeThrow(k, failure.error))
                    kept = tuple(came for came in came_all if not _foreign_failure(plan, wanted, came))
                return (yield Resume(k, kept))

    return _program_handler(handler)


def _waiting_starts(plan: _Plan) -> tuple[_StartChannel, ...]:
    """The start channels that wait for the word of a clean end (``MarkGap.hand_over_wait``)."""
    return tuple(start for start in plan.start_channels() if start.hand_over and start.wait > 0)


@do
def _body_started(plan: _Plan) -> "EffectGenerator[int]":
    """When the body starts, in ms since the epoch (``KeepSending.started_ms``), or 0 when no start channel waits. Only
    a start that waits asks the clock (the clock handler is needed then anyway — ``_handover_awaited``)."""
    if not _waiting_starts(plan):
        return 0
    started: datetime = yield GetTime()
    return max(1, round(started.timestamp() * 1000))


@do
def _started_gaps_told(
    plan: _Plan, started_ms: int, sends: NoticeSends, handover: _Handover
) -> "EffectGenerator[None]":
    """Tell a gap on every start channel of the routes (what the previous process may have ended holding), but on
    one whose word of a clean end is taken (``TakeHandover`` — the previous process ended with nothing unsent there);
    what the broker cannot take stays marked for the return or the next ``Publish``. A start channel that waits for
    the word (``MarkGap.hand_over_wait``) is held for this process (``KeepSending``) and looked at once in the broker
    (``AwaitHandover`` with no wait — the word is taken at once when no process started before this one still sends);
    the ones that find none are waited for by one task beside the body (``_handover_awaited``)."""
    handed: tuple[str, ...] = ()
    awaited: tuple[_StartChannel, ...] = ()
    waiting = _waiting_starts(plan)
    if waiting:
        yield _sending_kept(plan, started_ms, handover.holds, waiting)
    for start in plan.start_channels():
        if start in waiting:
            found = yield _handover_answer(plan, started_ms, start.channel, 0.0)
            if found is True:
                handed = (*handed, start.channel)
            else:
                # The previous process may still be ending beside this one: its word is waited for (the body runs).
                awaited = (*awaited, start)
            continue
        taken = (yield TakeHandover(start.channel, plan.source, plan.holder)) if start.hand_over else False
        if taken is True:
            handed = (*handed, start.channel)
        else:
            if start.hand_over:
                _missed_warning(plan, start.channel, taken)
            sends.gaps.mark(start.channel, start.kept)
    if handed:
        _logger.info(
            "source %r: the previous process ended with nothing unsent on %s: no start gap told there",
            plan.source,
            ", ".join(handed),
        )
    if sends.gaps.marked():
        yield marked_gaps_told(sends)
    if awaited:
        handover.words.expect(awaited)
        waiting = _handover_awaited(plan, started_ms, sends, handover, awaited)
        held = yield spawn_held(waiting, notice_site(waiting, plan.source))
        handover.waiter.keep(held)
        yield let_begin(held)


def _missed_warning(plan: _Plan, channel: str, taken: "bool | HandoverStillHeld | BrokerUnreachable") -> None:
    """A miss on a hand-over channel makes every reader there read again: the one line names the process, so the
    start that found no clean end (and so the end that left none) can be found in the logs."""
    _logger.warning(
        "source %r (pid %d): no clean end was left on %s (%s): a start gap is told there",
        plan.source,
        os.getpid(),
        channel,
        "the broker is unreachable" if isinstance(taken, BrokerUnreachable) else "none to take",
    )


# The part of this process's token that tells it from an earlier process that had the same pid (``KeepSending``).
_TOKEN_TAIL: Final = uuid.uuid4().hex[:12]


def _process_token() -> str:
    """This process's token for its holds (``KeepSending.token``): the wrappers of one process share it, so one does
    not wait for the hold of another in the same process, and their keeps make one hold."""
    return f"{os.getpid()}-{_TOKEN_TAIL}"


@do
def _sending_kept(
    plan: _Plan, started_ms: int, holds: _Holds, waiting: tuple[_StartChannel, ...]
) -> "EffectGenerator[None]":
    """Hold every start channel that waits for a word for this process until its body ends (``KeepSending`` — the
    broker keeps it; nothing here renews it): a successor that starts meanwhile waits for this process to end instead
    of telling a gap. A broker that cannot be reached now is said once per channel: the Redis handler writes the hold
    at its next renewal, and the end releases it all the same."""
    for start in waiting:
        kept = yield KeepSending(start.channel, plan.source, _process_token(), plan.holder, started_ms)
        holds.began(start.channel)
        if isinstance(kept, BrokerUnreachable):
            _logger.warning(
                "source %r (pid %d): the broker did not take the hold on %s (%s): a successor that starts now does "
                "not wait for this process",
                plan.source,
                os.getpid(),
                start.channel,
                kept,
            )


@do
def _holds_released(plan: _Plan, holds: _Holds) -> "EffectGenerator[None]":
    """Release the holds of this body that are still kept (``ReleaseSending`` — the ones a word of a clean end did not
    end)."""
    for channel in holds.taken():
        yield ReleaseSending(channel, plan.source, _process_token(), plan.holder)


@do
def _handover_answer(
    plan: _Plan, started_ms: int, channel: str, seconds: float, past_held: bool = False
) -> "EffectGenerator[bool | HandoverStillHeld | BrokerUnreachable]":
    """Wait in the broker for the word of a clean end on ``channel`` for ``seconds`` (``AwaitHandover``) and take it."""
    answer = yield AwaitHandover(
        channel, plan.source, _process_token(), seconds, plan.holder, started_ms, past_held
    )
    return answer


@do
def _handover_awaited(
    plan: _Plan, started_ms: int, sends: NoticeSends, handover: _Handover, awaited: tuple[_StartChannel, ...]
) -> "EffectGenerator[None]":
    """The task beside the body that waits for the word of a clean end on the start channels that found none
    (``MarkGap.hand_over_wait``): one ``AwaitHandover`` per channel, which the broker answers when a word is left, a
    hold before this one ends or the wait runs out — never on an interval (ADR-DOE-EVENTS-002 R3). A channel whose
    word is taken tells no gap; one whose wait ran out while the process before still holds it says so once and waits
    on until that process ends; one where none came is marked and its gap told. The channels are waited for one after
    the other, each up to its own wait counted from this task's start. Stopped with the body: what it still waits for
    then is settled by the end (``_awaited_settled``)."""
    since: datetime = yield GetTime()
    for start in awaited:
        now: datetime = yield GetTime()
        waited = (now - since).total_seconds()
        answer = yield _handover_answer(plan, started_ms, start.channel, max(0.0, start.wait - waited))
        if isinstance(answer, HandoverStillHeld):
            _logger.info(
                "source %r (pid %d): the previous process still sends on %s after %.0f s: "
                "its clean end is waited for while it holds",
                plan.source,
                os.getpid(),
                start.channel,
                start.wait,
            )
            answer = yield _handover_answer(plan, started_ms, start.channel, 0.0, past_held=True)
        handover.words.answered(start)
        if answer is True:
            _logger.info(
                "source %r: the previous process ended with nothing unsent on %s after this one started: "
                "no start gap told there",
                plan.source,
                start.channel,
            )
            continue
        _missed_warning(plan, start.channel, answer)
        sends.gaps.mark(start.channel, start.kept)
        yield marked_gaps_told(sends)
    handover.waiter.forget()


@final
class _BodyDone(Generic[_T]):
    """Marker distinguishing a wrapped body's normal return value from a source task's return in ``Race``."""

    __slots__ = ("value",)

    def __init__(self, value: _T) -> None:
        self.value = value


@do
def _run_body(program: "Program[_T]") -> "EffectGenerator[_BodyDone[_T]]":
    """Run ``program`` and wrap its return value in ``_BodyDone`` so ``Race`` tells body completion apart from source exit."""
    return _BodyDone((yield program))


@do
def _run(plan: _Plan, sends_at_once: int, body: "Program[_T]") -> "EffectGenerator[_T]":
    """Begin the subscription, tell the start once it is confirmed, tell the start gaps, run the source task beside
    the body raced with ``Race`` (so any source failure, unexpected return, or external cancel stops the body at once
    even when the body is busy or holds its own subscriber queue, and a cancel from outside still stops both), and
    when either ends stop the other and the task waiting for the return, then close the subscription the source held
    (a process that wraps body after body holds one subscription at a time, not one per body). A wrapper that only
    sends has no source: nothing to subscribe, no body task to spawn, nothing to tell but its start gaps.
    ``sends_at_once`` = how many notices this body has on their way to the broker at most."""
    sends = NoticeSends(plan.source, SendGate(sends_at_once))
    handover = _Handover()
    first: ChannelSubscription | None = None
    if plan.reads.names:
        first = yield _first_subscription(plan)
    reading = _Reading(first)
    source: tuple[Task[object], ...] = ()
    body_tasks: tuple[Task[object], ...] = ()
    # The stop runs on an exception and on the normal end, not in ``finally`` (see ``_came_back_within``). It covers
    # everything after the subscription, so a cancel that lands while the start is told also closes it.
    try:
        if first is not None:
            yield Publish(SourceStarted(source=plan.source))
            reader: Task[object] = yield Spawn(
                _failure_announced(plan.source, reading, _read_notices(plan, first, reading))
            )
            source = (reader,)
        started_ms: int = yield _body_started(plan)
        yield _started_gaps_told(plan, started_ms, sends, handover)
        # A wrapper with no route answers nothing around the body (the source alone is enough).
        wrapped = _body_handler(plan, sends)(body) if plan.answered() else body
        if source:
            # Named by the body as it was given: ``wrapped`` and ``_run_body`` are the same for every body.
            held_body = yield spawn_held(_run_body(wrapped), notice_site(body, plan.source))
            body_task = held_body.task
            body_tasks = (body_task,)
            yield let_begin(held_body)
            winner = yield Race(body_task, source[0])
            if not isinstance(winner, _BodyDone):
                raise NoticeSourceStopped(
                    f"source {plan.source!r}: the notice source ended while the body was still running"
                )
            answer: _T = winner.value
        else:
            answer = yield wrapped
    except Exception as error:
        reading._mut_ended = True
        _told_no_handover(plan, error)
        yield stop_tasks((*body_tasks, *source, *sends.return_wait.running(), *handover.waiter.running()))
        yield _holds_released(plan, handover.holds)
        yield _subscription_closed(reading)
        if isinstance(error, TaskCancelledError) and reading._mut_source_error is not None:
            raise reading._mut_source_error from error
        raise
    reading._mut_ended = True
    failed = yield stop_tasks((*source, *sends.return_wait.running(), *handover.waiter.running()))
    yield _subscription_closed(reading)
    earlier = sends.failure.error()
    failed = earlier if earlier is not None else failed
    if failed is not None:
        # A task fell while the body did not wait: the failure is not dropped.
        yield _holds_released(plan, handover.holds)
        raise failed
    yielded: tuple[str, ...] = yield _awaited_settled(plan, started_ms, sends, handover.words)
    yield _handover_left(plan, sends, handover.holds, yielded)
    yield _holds_released(plan, handover.holds)
    return answer


@do
def _awaited_settled(
    plan: _Plan, started_ms: int, sends: NoticeSends, words: _AwaitedWords
) -> "EffectGenerator[tuple[str, ...]]":
    """At a normal end, settle the start channels still waiting for the word of a clean end: take it once more
    (``AwaitHandover`` with no wait), and tell the gap where none came — a body shorter than the wait still tells what
    its previous process may have ended holding. What the broker refuses stays marked (so the end leaves no word
    there). A channel that a process started before this one still holds is not settled here: that process still
    sends and will leave its own word, so this end tells no gap there and leaves no word of its own
    (``_handover_left``) — a standby that ends beside the process it waited for must not tell a gap nor add a second
    word. Answers those channels."""
    yielded: tuple[str, ...] = ()
    for start in words.taken():
        taken = yield _handover_answer(plan, started_ms, start.channel, 0.0)
        if taken is True:
            continue
        if isinstance(taken, HandoverStillHeld):
            # No word yet: a process started before this one that still holds the channel leaves its own word later.
            yielded = (*yielded, start.channel)
            _logger.info(
                "source %r (pid %d): ends while the previous process holds %s with no word left yet: "
                "no gap told and no word left there (the previous process leaves its own)",
                plan.source,
                os.getpid(),
                start.channel,
            )
        else:
            _missed_warning(plan, start.channel, taken)
            sends.gaps.mark(start.channel, start.kept)
    yield gaps_told(sends)
    return yielded


@do
def _handover_left(
    plan: _Plan, sends: NoticeSends, holds: _Holds, yielded: tuple[str, ...]
) -> "EffectGenerator[None]":
    """At a normal end with no gap left marked, leave word of the clean end on every start channel
    (``LeaveHandover``), so the next start there tells no gap. A channel still marked has a gap not told: nothing is
    left anywhere, and the next start tells it. What the broker cannot take is not left either (the same). ``yielded``
    = the channels a process started before this one still holds (``_awaited_settled``): it leaves the word there."""
    unsure = sends.gaps.marked()
    if unsure:
        handing = tuple(start.channel for start in plan.start_channels() if start.hand_over)
        if handing:
            _logger.warning(
                "source %r (pid %d): ends with a gap still marked or a clean end still awaited on %s: "
                "no clean end is left on %s",
                plan.source,
                os.getpid(),
                ", ".join(sorted(unsure)),
                ", ".join(handing),
            )
    else:
        for start in plan.start_channels():
            if not start.hand_over or start.channel in yielded:
                continue
            # A channel this process holds ends its hold in the same step (the successor waiting behind it goes on).
            held = holds.has(start.channel)
            token = _process_token() if held else ""
            left = yield LeaveHandover(start.channel, plan.source, plan.holder, token)
            if held and not isinstance(left, BrokerUnreachable):
                holds.ended(start.channel)
            if isinstance(left, BrokerUnreachable):
                _logger.warning(
                    "source %r (pid %d): the broker did not take the clean end on %s (%s): the next start there tells a gap",
                    plan.source,
                    os.getpid(),
                    start.channel,
                    left,
                )
                break


def _told_no_handover(plan: _Plan, error: BaseException) -> None:
    """Log that a source ending by ``error`` (a cancel from outside included) leaves no clean end on the start
    channels it hands over, so the next start there waits for a word and then tells a gap — the line that tells such
    a gap apart from one whose clean end was left and lost."""
    handing = tuple(start.channel for start in plan.start_channels() if start.hand_over)
    if handing:
        _logger.warning(
            "source %r (pid %d): ends by %s: no clean end is left on %s",
            plan.source,
            os.getpid(),
            type(error).__name__,
            ", ".join(handing),
        )


# Bare Program (Program[Any, Any]): a partial cannot carry the body's result type to its call; the factory's ProgramHandler does.
class _BodyWrapper(partial["Program"]):
    """A function that wraps a body, marked so that Hy's ``with-handlers`` applies it to the body as it is."""

    _doeff_is_handler_fn = True


def notice_events_handler(
    source: str, routes: tuple[NoticeRoute[object], ...], *, hand_over_holder: str = "", sends_at_once: int = SENDS_AT_ONCE
) -> "ProgramHandler":
    """Build the wrapper that carries a body's events through the notice broker.

    ``source`` = this process's name for its source: the ``source`` of the ``SourceStarted`` / ``SourceStalled`` /
    ``SourceResumed`` / ``SourceFailed`` it publishes.
    ``routes`` = one ``NoticeRoute`` per event type that travels through the broker.
    ``hand_over_holder`` = the name the words of clean ends of routes that hand their start channels over
    (``MarkGap.hand_over``) are left and taken under, besides ``source`` (``LeaveHandover.holder``): processes that
    share a source but stop and start apart (separate jobs that send as one writer) each name themselves, so one
    does not take the word the other left. "" (the default) = the words are the source's alone, shared by every
    process sending as it.
    ``sends_at_once`` = how many notices of the body are on their way to the broker at most (16 to 32): the sends of
    different tasks go together, and each holds one connection of the broker client's pool, which the wrappers of a
    process share.

    How long the source waits for an unreachable broker is the composition's answer: its source asks
    ``ReadBrokerPatience`` when the broker goes away, and the composition answers it with ``broker_patience_handler``
    outside the wrapper (no default — the composition chooses it in one place, for every wrapper it places).

    The arguments are checked here; the subscription begins at the head of the wrapped body, before the body's
    first effect.
    """
    return _BodyWrapper(_run, _checked_plan(source, routes, hand_over_holder), _checked_limit(source, sends_at_once))


def broker_patience_handler(patience: BrokerPatience) -> "ProgramHandler":
    """Build the handler that answers ``ReadBrokerPatience`` with ``patience`` — the composition's one answer of how
    long every notice source under it waits for an unreachable broker. Placed anywhere outside the wrappers it
    answers for (the question passes through the broker handlers and the clock)."""
    if not isinstance(patience, BrokerPatience):
        raise TypeError(f"broker_patience_handler: patience must be a BrokerPatience, got {patience!r}")

    @do
    def handler(effect: ReadBrokerPatience, k: K) -> "EffectGenerator[object]":
        """Answer the composition's patience."""
        return (yield Resume(k, patience))

    return _program_handler(handler)


# Every effect one wrapper performs around the body: the subscription and the wait for notices (``SubscribeChannels``,
# ``NextAnnouncement``, ``AckAnnouncement`` of a kept channel's notice, ``CloseSubscription``), sending a routed
# event (``Announce``), taking and leaving the word of a clean end on the start channels (``TakeHandover``,
# ``LeaveHandover``), holding them while it sends (``KeepSending`` / ``ReleaseSending``) and waiting in the broker for
# the word of a previous process (``AwaitHandover``), what the source task publishes
# on the bus (``PublishEffect`` — the received events and ``SourceStarted`` / ``SourceStalled`` / ``SourceResumed`` /
# ``SourceFailed``), getting past an outage (``ReadBrokerPatience`` asked when an outage begins,
# ``AwaitBrokerBack``, ``GetTimeEffect``, ``WaitWithinEffect``, the watcher task's ``CreatePromise`` /
# ``CompletePromise``), running and stopping its tasks (``Spawn``, ``Cancel``, ``Wait``), and the ``shielded``
# cleanup waits (``ShieldEnter``, ``ShieldExit``).
# The body's own ``WaitForEvent`` and its unrouted ``Publish`` go outward as the body's effects and are not counted.
# ``tests/test_notice_events_closure.py`` checks that this is what the wrapper really performs.
NOTICE_EVENTS_EFFECTS = (
    SubscribeChannels,
    NextAnnouncement,
    AckAnnouncement,
    CloseSubscription,
    Announce,
    TakeHandover,
    LeaveHandover,
    KeepSending,
    ReleaseSending,
    AwaitHandover,
    PublishEffect,
    ReadBrokerPatience,
    AwaitBrokerBack,
    GetTimeEffect,
    WaitWithinEffect,
    CreatePromise,
    CompletePromise,
    Spawn,
    Cancel,
    Wait,
    Race,
    ShieldEnter,
    ShieldExit,
)

# The declaration doeff-effect-analyzer reads for a body wrapper (it cannot read inside the factory): the wrapper
# closes nothing for the handlers outside it (``__doeff_handles__ = ()`` — a routed ``Publish`` becomes ``Announce``,
# everything else the body performs goes outward) and performs ``NOTICE_EVENTS_EFFECTS`` around the body.
notice_events_handler.__doeff_handles__ = ()
notice_events_handler.__doeff_effects__ = NOTICE_EVENTS_EFFECTS

# The same declaration for the answer of the patience (the handler is made inside the factory): it closes
# ``ReadBrokerPatience`` and performs nothing.
broker_patience_handler.__doeff_handles__ = (ReadBrokerPatience,)
broker_patience_handler.__doeff_effects__ = ()
