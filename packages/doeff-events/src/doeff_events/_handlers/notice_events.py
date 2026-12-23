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
  do not begin before their spawner holds their handle (``_spawned`` / ``_claimed``) — a wait for the return ends
  by nothing but a cancel.

The channels a wrapper reads are fixed when it is built (``_Plan.channels`` is the one place that holds them).
"""

import logging
import os
import uuid
from collections.abc import Callable
from dataclasses import dataclass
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
    NoticeGapMarked,
    NoticeGapTold,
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
class _Gate:
    """A gate that at most ``limit`` sends are inside of at a time; the others queue, first come, first served. The two
    uses: the wrapper's places for notices on their way (``sends_at_once``), and a channel's exit while its gap is told
    (``limit`` 1). ``take`` and ``leave`` perform no effect, so a send that finds a place costs no scheduler step."""

    __slots__ = ("_mut_queued", "_mut_taken", "limit")

    def __init__(self, limit: int) -> None:
        """Start with every place free."""
        self.limit = limit
        self._mut_taken = 0
        self._mut_queued: tuple[Promise[None], ...] = ()

    def take(self) -> bool:
        """Take a place if one is free (``False`` = none is)."""
        if self._mut_taken >= self.limit:
            return False
        self._mut_taken += 1
        return True

    def leave(self) -> Promise[None] | None:
        """Give a place back: to the first who queues (its promise, which the caller completes), or free (``None``)."""
        if not self._mut_queued:
            self._mut_taken -= 1
            return None
        turn, self._mut_queued = self._mut_queued[0], self._mut_queued[1:]
        return turn

    def queue(self, turn: Promise[None]) -> None:
        """Queue behind everyone who queues already."""
        self._mut_queued = (*self._mut_queued, turn)

    def unqueue(self, turn: Promise[None]) -> bool:
        """Leave the queue (``False`` = ``turn`` was not in it: it was handed a place already)."""
        left = tuple(queued for queued in self._mut_queued if queued is not turn)
        found = len(left) != len(self._mut_queued)
        self._mut_queued = left
        return found


@final
class _ChannelGap:
    """What is kept of one channel while it has a gap not told yet, or its gap is being told: how many times it was
    marked since the last gap told there (0 = nothing left to tell), whether it is a kept channel (its gap notice goes
    to the channel's log too), and the exit the ones who tell its gap take, one at a time."""

    __slots__ = ("_mut_kept", "_mut_marks", "exit")

    def __init__(self) -> None:
        """Start with nothing to tell and the exit free."""
        self.exit = _Gate(1)
        self._mut_marks = 0
        self._mut_kept = False


@final
class _ReturnWait:
    """The one task waiting for the broker's return (``None`` = it is being spawned)."""

    __slots__ = ("_mut_task",)

    def __init__(self) -> None:
        """Start before the task is made."""
        self._mut_task: Task[object] | None = None


@final
class _Gaps:
    """What one wrapped body keeps for its sends: the places of the notices on their way to the broker, the channels
    with a gap not told yet (first-marked order; a channel with nothing to tell is not in it), the wait for the
    broker's return (``None`` = none), the error of a waiting task that failed
    (raised when the body ends), and the start channels still waiting for the word of a clean end
    (``MarkGap.hand_over_wait`` — not marked yet, not handed over either) with the task that waits for them, and the
    start channels this body ends without settling because a process started before it still sends there.

    Locks are taken in one order: a channel's exit, then a place. Nobody holding a place waits for an exit, and nobody
    holds two exits, so the sends cannot wait for each other in a ring."""

    __slots__ = (
        "_mut_awaited",
        "_mut_awaiter",
        "_mut_channels",
        "_mut_failure",
        "_mut_holds",
        "_mut_return_wait",
        "_mut_started_ms",
        "_mut_yielded",
        "places",
    )

    def __init__(self, sends_at_once: int) -> None:
        """Start with no gap and every place free."""
        self.places = _Gate(sends_at_once)
        self._mut_channels: dict[str, _ChannelGap] = {}
        self._mut_return_wait: _ReturnWait | None = None
        self._mut_failure: Exception | None = None
        self._mut_awaited: tuple[_StartChannel, ...] = ()
        self._mut_awaiter: Task[object] | None = None
        # The start channels this body holds for its process (``KeepSending``) and has not released yet.
        self._mut_holds: tuple[str, ...] = ()
        # When the body started (ms since the epoch — ``KeepSending.started_ms``; 0 = not started yet).
        self._mut_started_ms = 0
        # The start channels left to a process started before this one that still sends there at this body's end
        # (``_awaited_settled``): no gap is told and no word is left there.
        self._mut_yielded: tuple[str, ...] = ()

    def mark(self, channel: str, kept: bool) -> None:
        """Mark ``channel`` as having a gap (the entries are bounded by the channels); ``kept`` = it is a kept
        channel. A mark made while a gap notice of the channel is on its way is counted apart: that notice may reach
        the readers before what this mark is about, so it does not tell it."""
        gap = self._mut_channels.get(channel)
        if gap is None:
            gap = _ChannelGap()
            self._mut_channels = {**self._mut_channels, channel: gap}
        gap._mut_marks += 1
        gap._mut_kept = gap._mut_kept or kept

    def is_marked(self, channel: str) -> bool:
        """Whether ``channel`` has a gap not told yet (one on its way counts as not told)."""
        gap = self._mut_channels.get(channel)
        return gap is not None and gap._mut_marks > 0

    def marked(self) -> tuple[str, ...]:
        """The channels with a gap not told yet, first-marked order."""
        return tuple(channel for channel, gap in self._mut_channels.items() if gap._mut_marks > 0)

    def settle(self, channel: str, gap: _ChannelGap) -> None:
        """Forget ``channel`` once nothing is left to tell there and nobody is in or before its exit."""
        if gap._mut_marks == 0 and gap.exit._mut_taken == 0 and self._mut_channels.get(channel) is gap:
            self._mut_channels = {name: kept for name, kept in self._mut_channels.items() if name != channel}

    def running(self) -> "tuple[Task[object], ...]":
        """The waiting tasks that run (the tasks to stop)."""
        returning = None if self._mut_return_wait is None else self._mut_return_wait._mut_task
        return tuple(task for task in (returning, self._mut_awaiter) if task is not None)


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
class _Plan:
    """A checked set of arguments of one wrapper: the source's name, the routes, the channels it reads
    (first-seen order, no repeats), those of them that are kept channels (read from their log as the reader named
    ``source``), and the effect classes its handler around the body answers (the Publish class of each routed type,
    and the waits when it reads channels — ``()`` = it answers nothing). The patience is not part of it: the source asks
    it when the broker goes away (``_asked_patience``)."""

    source: str
    routes: tuple[NoticeRoute[object], ...]
    channels: tuple[str, ...]
    kept: tuple[str, ...]
    answered: tuple[type[object], ...]
    # The name the words of clean ends are kept under besides the source (``notice_events_handler``'s
    # ``hand_over_holder`` — "" = the source's alone).
    holder: str = ""
    # How many notices this wrapper has on their way to the broker at most (``notice_events_handler``'s
    # ``sends_at_once``).
    sends_at_once: int = SENDS_AT_ONCE

    def subscribing(self) -> SubscribeChannels:
        """The subscription of this wrapper's reads (its kept channels read as the reader ``source``)."""
        return SubscribeChannels(self.channels, kept=self.kept, reader=self.source if self.kept else None)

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
        if notice.is_gap and notice.channel in self.channels:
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


def _checked_plan(
    source: str,
    routes: tuple[NoticeRoute[object], ...],
    hand_over_holder: str = "",
    sends_at_once: int = SENDS_AT_ONCE,
) -> _Plan:
    """Check the factory's arguments once, when the handler is built, and name what is wrong."""
    if not isinstance(source, str) or not source:
        raise ValueError("notice_events_handler: source must be a non-empty string")
    if not isinstance(hand_over_holder, str):
        raise TypeError(f"notice_events_handler({source!r}): hand_over_holder must be a string, got {hand_over_holder!r}")
    if type(sends_at_once) is not int:
        raise TypeError(f"notice_events_handler({source!r}): sends_at_once must be an int, got {sends_at_once!r}")
    if not SENDS_AT_ONCE <= sends_at_once <= _SENDS_AT_ONCE_MOST:
        raise ValueError(
            f"notice_events_handler({source!r}): sends_at_once must be {SENDS_AT_ONCE} to {_SENDS_AT_ONCE_MOST}, "
            f"got {sends_at_once!r}"
        )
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
    # A wrapper that reads nothing has no source whose failure could end the body's wait: the waits go outward as
    # they are, without it.
    waits = (WaitForEventEffect, WaitForEventsEffect) if channels else ()
    # ``PublishGap`` has one class for every event type: a wrapper with routes answers it and passes on the types it
    # does not route.
    gap = (PublishGapEffect,) if routes else ()
    answered = (*(publish_effect_type(route.event_type) for route in routes), *gap, *waits)
    return _Plan(
        source=source,
        holder=hand_over_holder,
        sends_at_once=sends_at_once,
        routes=routes,
        channels=channels,
        kept=kept,
        answered=answered,
    )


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
def _stop_task(task: Task[object]) -> "EffectGenerator[Exception | None]":
    """Stop a task and wait until it is unwound. Answers the error of a task that had already failed (``None`` for
    one that ended by this cancel or by itself) — the caller decides whether to raise it."""
    yield Cancel(task)
    try:
        # Shielded: the stopping task may be cancelled itself, and its waits raise again.
        yield shielded(Wait(task))
    except TaskCancelledError:
        return None
    except Exception as error:
        return error
    return None


@dataclass(frozen=True)
class _Spawned(Generic[_T]):
    """A task made by ``_spawned`` and the claim that lets it begin (``_claimed``)."""

    task: Task[_T]
    claim: Promise[bool]


@do
def _begun_when_claimed(claim: Promise[bool], program: "Program[_T]") -> "EffectGenerator[_T | None]":
    """The body of a task made by ``_spawned``: do nothing until the spawner claims it, then run ``program``. A
    spawner that was cancelled before it held this task's handle releases the claim instead (``False``)."""
    if (yield Wait(claim.future)):
        return (yield program)
    return None


@do
def _spawned(program: "Program[_T]") -> "EffectGenerator[_Spawned[_T | None]]":
    """Spawn ``program`` held back until its spawner claims it. The scheduler drops the answer of a ``Spawn`` (the
    task's handle) when the spawner is cancelled before it resumes, and the tasks of this file wait in
    ``AwaitBrokerBack``, which only a cancel wakes: a task begun at once would wait on with nobody able to stop it
    (the spawner's stop never learned it). So the spawner keeps the handle first and ``_claimed`` lets the task
    begin; a spawner cancelled in the ``Spawn`` releases the claim in its own stop, and the task ends unbegun."""
    claim: Promise[bool] = yield CreatePromise()
    try:
        task: Task[_T | None] = yield Spawn(_begun_when_claimed(claim, program))
    except Exception:
        yield CompletePromise(claim, False)
        raise
    return _Spawned(task, claim)


@do
def _claimed(spawned: _Spawned[_T]) -> "EffectGenerator[None]":
    """Let a task made by ``_spawned`` begin — after its spawner has kept its handle where its stop finds it."""
    yield CompletePromise(spawned.claim, True)


@do
def _came_back_within(seconds: float) -> "EffectGenerator[bool]":
    """Wait for the broker's return for at most ``seconds`` (True = it is back). One watcher task receives the
    answer of ``AwaitBrokerBack`` and one ``WaitWithin`` waits for it — nothing is retried on a timer."""
    if seconds <= 0:
        return False
    promise: Promise[bool] = yield CreatePromise()
    spawned = yield _spawned(_back_announced(promise))
    watcher = spawned.task
    # The stop effects run on an exception and on the normal end, not in ``finally``: yielding inside the
    # GeneratorExit of a discarded process is an error (the same reason as doeff-records' came-back-within).
    try:
        yield _claimed(spawned)
        came = yield WaitWithin(promise.future, seconds)
    except Exception:
        yield _stop_task(watcher)
        raise
    failed = yield _stop_task(watcher)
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
        back = yield _came_back_within(patience - (now - since).total_seconds())
        if not back:
            raise NoticeSourceUnreachable(
                f"source {plan.source!r}: the notice broker did not come back within {patience} s: {answer.detail}"
            )
        answer = yield plan.subscribing()
    return answer


@do
def _first_subscription(plan: _Plan) -> "EffectGenerator[ChannelSubscription]":
    """Subscribe the channels before the body runs; a broker that is unreachable at the start is waited for like
    any outage, and its end is told like any outage's: ``SourceResumed`` once the broker confirmed the new
    subscription (``SourceStalled`` promises it — a program that keeps the stalled sources until their return
    would otherwise hold this one as stalled until the process ends). Answers once the
    broker confirmed the subscription."""
    answer = yield plan.subscribing()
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
def _place_awaited(gate: _Gate) -> "EffectGenerator[None]":
    """Take a place of ``gate`` after everyone who queued before (the one leaving hands it over). A task stopped
    while it queues leaves the queue, and one stopped right after it was handed a place hands it on, so no place is
    left taken by nobody."""
    turn: Promise[None] = yield CreatePromise()
    if gate.take():
        return None
    gate.queue(turn)
    try:
        yield Wait(turn.future)
    except Exception:
        if not gate.unqueue(turn):
            yield _place_left(gate)
        raise
    return None


@do
def _place_left(gate: _Gate) -> "EffectGenerator[None]":
    """Give a place back, waking the one it is handed to."""
    turn = gate.leave()
    if turn is not None:
        yield CompletePromise(turn, None)


@do
def _announced(gaps: _Gaps, notice: Announce) -> "EffectGenerator[int | BrokerUnreachable]":
    """Send one notice in a place of the wrapper, and give the place back afterwards — also when it raises or is
    stopped."""
    if not gaps.places.take():
        yield _place_awaited(gaps.places)
    try:
        receivers = yield notice
    except Exception:
        yield _place_left(gaps.places)
        raise
    yield _place_left(gaps.places)
    return receivers


@do
def _gap_told(
    plan: _Plan, gaps: _Gaps, channel: str, gap: _ChannelGap
) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell ``channel``'s gap until no mark is left there (the caller holds the channel's exit). A mark made while the
    notice was on its way is told by another one. Answers ``None``, or the broker's refusal (the marks stay)."""
    while gap._mut_marks > 0:
        covered = gap._mut_marks
        receivers = yield _announced(gaps, Announce.gap(channel, plan.source, kept=gap._mut_kept))
        if isinstance(receivers, BrokerUnreachable):
            return receivers
        gap._mut_marks -= covered
    return None


@do
def _gap_told_through_exit(plan: _Plan, gaps: _Gaps, channel: str) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell ``channel``'s gap holding the channel's exit, or find it told once the one before left the exit. The exit
    is left also when the telling raises or is stopped, and nothing is kept of a channel with nothing left to tell."""
    gap = gaps._mut_channels.get(channel)
    if gap is None:
        return None
    if not gap.exit.take():
        yield _place_awaited(gap.exit)
    try:
        refused = yield _gap_told(plan, gaps, channel, gap)
    except Exception:
        yield _place_left(gap.exit)
        gaps.settle(channel, gap)
        raise
    yield _place_left(gap.exit)
    gaps.settle(channel, gap)
    return refused


@do
def _gaps_told(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell every marked gap, oldest first. Answers ``None`` when all were told, or the broker's refusal (the rest
    stay marked)."""
    for channel in gaps.marked():
        refused = yield _gap_told_through_exit(plan, gaps, channel)
        if refused is not None:
            return refused
    return None


@do
def _gaps_told_on_return(plan: _Plan, gaps: _Gaps, wait: _ReturnWait) -> "EffectGenerator[None]":
    """The task waiting for the broker's return: wait for ``AwaitBrokerBack``, then tell the gaps, each through its
    channel's exit, and wait again if the broker is away again. Ends when no gap is left (a later
    mark starts a new task); the ``Publish`` that told the last gap stops it. When ``AwaitBrokerBack`` cannot be
    answered (nothing answers it, or its answerer fails), this task fails: no new task is started for the marks,
    the next ``Publish`` that gets through still tells them, and the failure is raised when the body ends."""
    while gaps.marked():
        yield AwaitBrokerBack()
        yield _gaps_told(plan, gaps)
    if gaps._mut_return_wait is wait:
        gaps._mut_return_wait = None


@do
def _return_awaited(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """Make sure one task waits for the broker's return. The wait is noted before the task is spawned, so sends refused
    together spawn one; it is shielded, so a send cancelled here does not leave the marks of the others with nobody
    waiting."""
    if gaps._mut_return_wait is None:
        yield shielded(_return_wait_begun(plan, gaps))


@do
def _return_wait_begun(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """Spawn the task waiting for the broker's return (run shielded by ``_return_awaited``)."""
    wait = _ReturnWait()
    gaps._mut_return_wait = wait
    try:
        spawned = yield _spawned(_gaps_told_on_return(plan, gaps, wait))
    except Exception:
        gaps._mut_return_wait = None
        raise
    wait._mut_task = spawned.task
    yield _claimed(spawned)


@do
def _return_wait_stopped(gaps: _Gaps) -> "EffectGenerator[None]":
    """Stop the task waiting for the broker's return: the last gap was told without it. It is let go of before it is
    stopped, so a channel marked meanwhile gets a wait of its own. A failure it had ended with is kept for the body's
    end."""
    wait = gaps._mut_return_wait
    if wait is None or wait._mut_task is None:
        return None
    gaps._mut_return_wait = None
    failed = yield _stop_task(wait._mut_task)
    gaps._mut_failure = gaps._mut_failure if gaps._mut_failure is not None else failed
    return None


@do
def _gaps_told_first(plan: _Plan, gaps: _Gaps, channel: str) -> "EffectGenerator[BrokerUnreachable | None]":
    """Before a send on ``channel``: tell the gaps of the other channels that nobody is telling (their marks do not wait
    for a send of their own), then the gap of ``channel``, behind whoever is telling it. A gap of another channel that
    is being told holds nobody up here. Answers the broker's refusal, or ``None``."""
    for other in gaps.marked():
        if other != channel and gaps.is_marked(other) and gaps._mut_channels[other].exit._mut_taken == 0:
            refused = yield _gap_told_through_exit(plan, gaps, other)
            if refused is not None:
                return refused
    refused = yield _gap_told_through_exit(plan, gaps, channel)
    if refused is None and not gaps.marked():
        yield _return_wait_stopped(gaps)
    return refused


@do
def _sent_or_marked(
    plan: _Plan, gaps: _Gaps, channel: str, route: NoticeRoute[object], event: object
) -> "EffectGenerator[PublishAnswer]":
    """Send one event of a ``MarkGap`` route: at once beside the other sends while ``channel`` has no gap, after the gap
    while it has one. The channel is looked at again once the send has its place (it may have been marked while the send
    queued for one), and it is marked before the place of a refused send is handed on — so no send of a channel begins
    between its first miss and its gap."""
    while True:
        if gaps._mut_channels:
            refused = yield _gaps_told_first(plan, gaps, channel)
            if refused is not None:
                gaps.mark(channel, route.kept)
                yield _return_awaited(plan, gaps)
                return NoticeGapMarked(channel=channel, detail=refused.detail)
        if not gaps.places.take():
            yield _place_awaited(gaps.places)
        if not gaps.is_marked(channel):
            break
        yield _place_left(gaps.places)
    try:
        receivers = yield Announce(channel, route.wire_name, route.encode(event), kept=route.kept)
    except Exception:
        yield _place_left(gaps.places)
        raise
    if not isinstance(receivers, BrokerUnreachable):
        yield _place_left(gaps.places)
        return NoticeSent(receivers)
    gaps.mark(channel, route.kept)
    yield _place_left(gaps.places)
    yield _return_awaited(plan, gaps)
    return NoticeGapMarked(channel=channel, detail=receivers.detail)


@do
def _sent(plan: _Plan, gaps: _Gaps, route: NoticeRoute[object], event: object) -> "EffectGenerator[PublishAnswer]":
    """Send one routed event. Sends of different tasks run beside each other, up to ``sends_at_once``, and are not
    promised to arrive in the order they came; what one task publishes in turn leaves in that order (each ``Publish``
    answers once the broker took it). What the broker cannot take is marked (``MarkGap``) or dropped (``Drop``)."""
    channel = route.channel(event)
    match route.when_unsent:
        case Drop():
            receivers = yield _announced(
                gaps, Announce(channel, route.wire_name, route.encode(event), kept=route.kept)
            )
            if isinstance(receivers, BrokerUnreachable):
                return NoticeDropped(detail=receivers.detail)
            return NoticeSent(receivers)
        case MarkGap():
            answer: PublishAnswer = yield _sent_or_marked(plan, gaps, channel, route, event)
            return answer


@do
def _gap_published(plan: _Plan, gaps: _Gaps, route: NoticeRoute[object], event: object) -> "EffectGenerator[GapAnswer]":
    """Tell the gap of ``event``'s channel (``PublishGap``): the channel is marked like a missed send, and the marks are
    told now, through the exits. What the broker cannot take stays marked for
    the return or the next ``Publish`` (``MarkGap``); a ``Drop`` route keeps nothing."""
    channel = route.channel(event)
    match route.when_unsent:
        case Drop():
            return NoticeDropped(detail=f"the route {route.wire_name!r} drops what it misses: no gap is kept")
        case MarkGap():
            gaps.mark(channel, route.kept)
            refused = yield _gaps_told_first(plan, gaps, channel)
            if refused is not None:
                yield _return_awaited(plan, gaps)
                return NoticeGapMarked(channel=channel, detail=refused.detail)
            return NoticeGapTold(channel=channel)


def _foreign_failure(plan: _Plan, wanted: tuple[type[object], ...], came: object) -> bool:
    """Whether ``came`` is a failure of another source on the same bus that the body did not ask for (it asks for
    failures by naming ``SourceFailed``) — such a failure is not this body's, and the wait drops it."""
    return isinstance(came, SourceFailed) and came.source != plan.source and SourceFailed not in wanted


def _own_failure(plan: _Plan, came: object) -> SourceFailed | None:
    """``came`` if it is the failure of this wrapper's source (the body's wait ends with its error), else ``None``."""
    return came if isinstance(came, SourceFailed) and came.source == plan.source else None


def _body_handler(plan: _Plan, gaps: _Gaps) -> "ProgramHandler":
    """The handler around the body: sends routed ``Publish`` (marking what the broker cannot take) and passes
    ``WaitForEvent`` / ``WaitForEvents`` outward with ``SourceFailed`` added, so that a failure of this wrapper's
    source ends the body's wait with its error. Its effect annotation is ``plan.answered`` (read per closure by the
    VM), so it is not called for an unrouted ``Publish``, nor for a wait when the wrapper reads nothing; the clauses
    below still pass such an effect on if it comes."""
    answered = Union[plan.answered]  # noqa: UP007 — the VM's filter needs a union of the runtime classes

    @do
    def handler(effect: answered, k: K) -> "EffectGenerator[object]":  # pyright: ignore[reportInvalidTypeForm] — a union of the per-type Publish classes chosen when the wrapper is built (doeff_vm._effect_types reads it per closure)
        """Translate one effect of the body (see ``_body_handler``)."""
        match effect:
            case PublishEffect(event=event):
                route = plan.route_of(event)
                if route is None:
                    yield Pass(effect, k)
                    return None
                answer = yield _sent(plan, gaps, route, event)
                return (yield Resume(k, answer))
            case PublishGapEffect(event=event):
                route = plan.route_of(event)
                if route is None:
                    yield Pass(effect, k)
                    return None
                told = yield _gap_published(plan, gaps, route, event)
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


@do
def _stopped_tasks(tasks: "tuple[Task[object], ...]") -> "EffectGenerator[Exception | None]":
    """Stop every task; answer the first error of one that had already failed (``None`` if none had)."""
    first: Exception | None = None
    for task in tasks:
        failed = yield _stop_task(task)
        first = first if first is not None else failed
    return first


@do
def _started_gaps_told(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """Tell a gap on every start channel of the routes (what the previous process may have ended holding), but on
    one whose word of a clean end is taken (``TakeHandover`` — the previous process ended with nothing unsent there);
    what the broker cannot take stays marked for the return or the next ``Publish``. A start channel that waits for
    the word (``MarkGap.hand_over_wait``) is held for this process (``KeepSending``) and looked at once in the broker
    (``AwaitHandover`` with no wait — the word is taken at once when no process started before this one still sends);
    the ones that find none are waited for by one task beside the body (``_handover_awaited``)."""
    handed: tuple[str, ...] = ()
    awaited: tuple[_StartChannel, ...] = ()
    waiting = tuple(start for start in plan.start_channels() if start.hand_over and start.wait > 0)
    if waiting:
        # Only a start that waits asks the clock (the clock handler is needed then anyway — ``_handover_awaited``).
        started: datetime = yield GetTime()
        gaps._mut_started_ms = max(1, round(started.timestamp() * 1000))
        yield _sending_kept(plan, gaps, waiting)
    for start in plan.start_channels():
        if start in waiting:
            found = yield _handover_answer(plan, gaps, start.channel, 0.0)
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
            gaps.mark(start.channel, start.kept)
    if handed:
        _logger.info(
            "source %r: the previous process ended with nothing unsent on %s: no start gap told there",
            plan.source,
            ", ".join(handed),
        )
    if gaps.marked():
        yield _marked_gaps_told(plan, gaps)
    if awaited:
        gaps._mut_awaited = awaited
        spawned = yield _spawned(_handover_awaited(plan, gaps))
        gaps._mut_awaiter = spawned.task
        yield _claimed(spawned)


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


@do
def _marked_gaps_told(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """Tell the marked gaps through their exits; what the broker refuses stays marked, and a task waits for its return
    (unless one waits already — it tells every mark)."""
    refused = yield _gaps_told(plan, gaps)
    if refused is not None:
        yield _return_awaited(plan, gaps)


# The part of this process's token that tells it from an earlier process that had the same pid (``KeepSending``).
_TOKEN_TAIL: Final = uuid.uuid4().hex[:12]


def _process_token() -> str:
    """This process's token for its holds (``KeepSending.token``): the wrappers of one process share it, so one does
    not wait for the hold of another in the same process, and their keeps make one hold."""
    return f"{os.getpid()}-{_TOKEN_TAIL}"


@do
def _sending_kept(plan: _Plan, gaps: _Gaps, waiting: tuple[_StartChannel, ...]) -> "EffectGenerator[None]":
    """Hold every start channel that waits for a word for this process until its body ends (``KeepSending`` — the
    broker keeps it; nothing here renews it): a successor that starts meanwhile waits for this process to end instead
    of telling a gap. A broker that cannot be reached now is said once per channel: the Redis handler writes the hold
    at its next renewal, and the end releases it all the same."""
    for start in waiting:
        kept = yield KeepSending(start.channel, plan.source, _process_token(), plan.holder, gaps._mut_started_ms)
        gaps._mut_holds = (*gaps._mut_holds, start.channel)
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
def _holds_released(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """Release the holds of this body that are still kept (``ReleaseSending`` — the ones a word of a clean end did not
    end)."""
    holds, gaps._mut_holds = gaps._mut_holds, ()
    for channel in holds:
        yield ReleaseSending(channel, plan.source, _process_token(), plan.holder)


@do
def _handover_answer(
    plan: _Plan, gaps: _Gaps, channel: str, seconds: float, past_held: bool = False
) -> "EffectGenerator[bool | HandoverStillHeld | BrokerUnreachable]":
    """Wait in the broker for the word of a clean end on ``channel`` for ``seconds`` (``AwaitHandover``) and take it."""
    answer = yield AwaitHandover(
        channel, plan.source, _process_token(), seconds, plan.holder, gaps._mut_started_ms, past_held
    )
    return answer


@do
def _handover_awaited(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """The task beside the body that waits for the word of a clean end on the start channels that found none
    (``MarkGap.hand_over_wait``): one ``AwaitHandover`` per channel, which the broker answers when a word is left, a
    hold before this one ends or the wait runs out — never on an interval (ADR-DOE-EVENTS-002 R3). A channel whose
    word is taken tells no gap; one whose wait ran out while the process before still holds it says so once and waits
    on until that process ends; one where none came is marked and its gap told. The channels are waited for one after
    the other, each up to its own wait counted from this task's start. Stopped with the body: what it still waits for
    then is settled by the end (``_awaited_settled``)."""
    since: datetime = yield GetTime()
    for start in gaps._mut_awaited:
        now: datetime = yield GetTime()
        waited = (now - since).total_seconds()
        answer = yield _handover_answer(plan, gaps, start.channel, max(0.0, start.wait - waited))
        if isinstance(answer, HandoverStillHeld):
            _logger.info(
                "source %r (pid %d): the previous process still sends on %s after %.0f s: "
                "its clean end is waited for while it holds",
                plan.source,
                os.getpid(),
                start.channel,
                start.wait,
            )
            answer = yield _handover_answer(plan, gaps, start.channel, 0.0, past_held=True)
        gaps._mut_awaited = tuple(other for other in gaps._mut_awaited if other != start)
        if answer is True:
            _logger.info(
                "source %r: the previous process ended with nothing unsent on %s after this one started: "
                "no start gap told there",
                plan.source,
                start.channel,
            )
            continue
        _missed_warning(plan, start.channel, answer)
        gaps.mark(start.channel, start.kept)
        yield _marked_gaps_told(plan, gaps)
    gaps._mut_awaiter = None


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
def _run(plan: _Plan, body: "Program[_T]") -> "EffectGenerator[_T]":
    """Begin the subscription, tell the start once it is confirmed, tell the start gaps, run the source task beside
    the body raced with ``Race`` (so any source failure, unexpected return, or external cancel stops the body at once
    even when the body is busy or holds its own subscriber queue, and a cancel from outside still stops both), and
    when either ends stop the other and the task waiting for the return, then close the subscription the source held
    (a process that wraps body after body holds one subscription at a time, not one per body). A wrapper that only
    sends has no source: nothing to subscribe, no body task to spawn, nothing to tell but its start gaps."""
    gaps = _Gaps(plan.sends_at_once)
    first: ChannelSubscription | None = None
    if plan.channels:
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
        yield _started_gaps_told(plan, gaps)
        # A wrapper with no route answers nothing around the body (the source alone is enough).
        wrapped = _body_handler(plan, gaps)(body) if plan.answered else body
        if source:
            spawned_body = yield _spawned(_run_body(wrapped))
            body_task = spawned_body.task
            body_tasks = (body_task,)
            yield _claimed(spawned_body)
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
        yield _stopped_tasks((*body_tasks, *source, *gaps.running()))
        yield _holds_released(plan, gaps)
        yield _subscription_closed(reading)
        if isinstance(error, TaskCancelledError) and reading._mut_source_error is not None:
            raise reading._mut_source_error from error
        raise
    reading._mut_ended = True
    failed = yield _stopped_tasks((*source, *gaps.running()))
    yield _subscription_closed(reading)
    failed = gaps._mut_failure if gaps._mut_failure is not None else failed
    if failed is not None:
        # A task fell while the body did not wait: the failure is not dropped.
        yield _holds_released(plan, gaps)
        raise failed
    yield _awaited_settled(plan, gaps)
    yield _handover_left(plan, gaps)
    yield _holds_released(plan, gaps)
    return answer


@do
def _awaited_settled(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """At a normal end, settle the start channels still waiting for the word of a clean end: take it once more
    (``AwaitHandover`` with no wait), and tell the gap where none came — a body shorter than the wait still tells what
    its previous process may have ended holding. What the broker refuses stays marked (so the end leaves no word
    there). A channel that a process started before this one still holds is not settled here: that process still
    sends and will leave its own word, so this end tells no gap there and leaves no word of its own
    (``_handover_left``) — a standby that ends beside the process it waited for must not tell a gap nor add a second
    word."""
    awaited, gaps._mut_awaited = gaps._mut_awaited, ()
    for start in awaited:
        taken = yield _handover_answer(plan, gaps, start.channel, 0.0)
        if taken is True:
            continue
        if isinstance(taken, HandoverStillHeld):
            # No word yet: a process started before this one that still holds the channel leaves its own word later.
            gaps._mut_yielded = (*gaps._mut_yielded, start.channel)
            _logger.info(
                "source %r (pid %d): ends while the previous process holds %s with no word left yet: "
                "no gap told and no word left there (the previous process leaves its own)",
                plan.source,
                os.getpid(),
                start.channel,
            )
        else:
            _missed_warning(plan, start.channel, taken)
            gaps.mark(start.channel, start.kept)
    yield _gaps_told(plan, gaps)


@do
def _handover_left(plan: _Plan, gaps: _Gaps) -> "EffectGenerator[None]":
    """At a normal end with no gap left marked, leave word of the clean end on every start channel
    (``LeaveHandover``), so the next start there tells no gap. A channel still marked has a gap not told: nothing is
    left anywhere, and the next start tells it. What the broker cannot take is not left either (the same)."""
    unsure = (*gaps.marked(), *(start.channel for start in gaps._mut_awaited))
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
            if not start.hand_over or start.channel in gaps._mut_yielded:
                continue
            # A channel this process holds ends its hold in the same step (the successor waiting behind it goes on).
            held = start.channel in gaps._mut_holds
            token = _process_token() if held else ""
            left = yield LeaveHandover(start.channel, plan.source, plan.holder, token)
            if held and not isinstance(left, BrokerUnreachable):
                gaps._mut_holds = tuple(channel for channel in gaps._mut_holds if channel != start.channel)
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
    return _BodyWrapper(_run, _checked_plan(source, routes, hand_over_holder, sends_at_once))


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
