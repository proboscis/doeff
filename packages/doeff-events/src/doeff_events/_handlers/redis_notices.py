"""The notice broker on Redis: the lower layer of ``doeff_events._effects.notices`` answered by a Redis server's
Pub/Sub.

``redis_notice_handler(url, timeout_seconds, silence_seconds)`` needs the optional dependency ``doeff-events[redis]``
(redis-py's asyncio client). The module itself imports without it; the client library is imported when the wrapped
body starts.

How it talks to Redis:

- Every operation is one ``Await`` of a redis-py coroutine (but a ``NextAnnouncement`` answered from what the last
  read took — below — and ``AckAnnouncement``, which are answered here), so it needs ``await_handler`` outside
  (inside ``scheduled``). The wait for the next notice holds no scheduler task busy and has no time limit of its own while
  the connection lives: cancelling the waiting task cancels the coroutine (``await_handler`` forwards the cancel),
  which is how a source stops.
- A subscription's connection that went half-open is lost after ``silence_seconds``. A
  subscribed server sends nothing while nobody announces, so a quiet connection and one whose peer stopped
  answering (the network cut, the host gone, the process stopped) look the same to a reader; TCP keep-alive's OS
  defaults told the second after about 2 h 11 min (Linux), and not at all for a stopped process whose kernel still
  holds the connection. So the wait asks ``PING`` on the subscription's connection after half the silence without
  a message, and a connection that answers nothing — no notice, no answer to the ``PING`` — for the other half is
  lost: ``NextAnnouncement`` answers ``BrokerUnreachable`` and the source tells ``SourceStalled``. This is the
  second timed check of ADR-DOE-EVENTS-002 (R8): it reads no data, and it runs only while a ``NextAnnouncement``
  waits. The silence is the peer's, not this process's: when the event loop itself stood still past the end of the
  wait, the answer that came meanwhile and the timer are due in the same turn of the loop, so what has already come
  is taken before the connection is counted lost (a turn host of agora stood still for 4.9 s, 2026-12-23, dropped a
  connection whose server answered within 0.1 s, and lost the notice announced before it subscribed again).
- When the server cannot be reached (connection refused, connection lost, a socket error) the answer is
  ``BrokerUnreachable`` with the library's words. The library's timed retries are not used, so the answer comes
  at once; waiting for the server's return is left to ``AwaitBrokerBack`` — which this handler does not answer:
  the composition does, from whatever tells it that the server is back.
- A full pool of connections (redis-py's ``MaxConnectionsError`` — every connection the client's pool allows is
  held by this process) is not an outage: it raises ``BrokerConnectionsExhausted`` at once. Each open subscription
  holds one connection until ``CloseSubscription``.
- ``SubscribeChannels`` answers only after the server confirmed every channel. A subscription lives on one
  connection; when that connection is lost the subscription is dead (``NextAnnouncement`` answers
  ``BrokerUnreachable``) and the caller makes a new one — this handler never re-subscribes behind the caller's
  back, because a notice announced between the loss and the new subscription is gone and the caller must know.
- One read takes everything that has already come, up to ``_READ_BATCH``: the read
  that answers a ``NextAnnouncement`` waits for the first notice, then takes the Pub/Sub notices already received
  on the connection without waiting, and ``XREAD`` takes up to ``_READ_BATCH`` entries per kept stream. The notices
  after the first stay with the subscription, in order, and the next ``NextAnnouncement``s are answered from them
  without an ``Await`` — so a source publishes everything that came in one stretch, and its subscriber takes it in
  one wait. Before, every notice was one ``Await``, which parks the source's task; a subscriber whose reaction is
  long took one notice per reaction, and a crowd of notices made the ones behind it wait for minutes (agora's
  turn-dispatcher: 905 notices in 3 minutes, one per ~0.16 s cycle, an input notice behind them waited ~150 s).
- Nothing received is dropped on this side: redis-py reads a subscription's Pub/Sub connection only when
  ``NextAnnouncement`` asks (no background reader — the kept streams' read ahead, below, is the one exception and
  is bounded); what one read took and has not handed out yet is kept with the
  subscription until the next ``NextAnnouncement``s (a closed subscription drops it — its kept-channel entries
  were handed out at the read, so they are handed out again to the reader's next subscription like any notice
  not acknowledged); what the server sent in the meantime
  waits in the socket's buffers, and when those are full, in the server's output buffer for this client. The
  server closes the connection of a subscriber whose output buffer passes ``client-output-buffer-limit pubsub``
  — which this handler answers as ``BrokerUnreachable``, like any lost connection.
- Two clients, made when the wrapped body starts and closed when it ends: subscriptions use one that never
  repeats a call (a lost connection must be seen), ``Announce`` uses one that repeats a failed call once, at
  once, on a fresh connection (a pooled connection that died while idle is not an outage). The connection
  settings are the URL and ``timeout_seconds`` (named by the composition — no default): a connection must be made
  within it, and a send (``Announce``, ``ProbeBroker``) must be answered within it, so a server that keeps the
  connection but stops answering never holds a sender. Making a subscription is held to ``timeout_seconds`` as a
  whole too — the connection's handshake (redis-py's ``on_connect`` reads its answers with the client's call limit,
  which the subscriptions' client does not set), the kept streams' ends, ``SUBSCRIBE`` and the server's
  confirmation of every channel — and so is the close of a subscription: a server that takes the connection and
  answers nothing never holds the subscriber's task (durable attempts stuck before their
  wait in agora, 2026-11-01). Only the subscriptions' wait for the next notice is held by ``silence_seconds``
  instead (above); TCP keep-alive stays on with the OS's intervals.
- Kept channels are Redis Streams under the key ``doeff-events:kept:<channel>``:
  ``Announce(kept=True)`` is ``XADD`` with an approximate length bound (``KEPT_LOG_LENGTH``), and a subscription's
  kept channels are read with ``XREAD BLOCK`` from the positions this handler keeps for the subscription's reader
  (one process — no consumer group on the server, so a standby process does not take notices from the active one,
  and nothing is left on the server when a process ends). A reader's first subscription starts at the last entry
  of each stream (``XREVRANGE … COUNT 1``). The wait of a subscription that reads both kinds keeps both reads in
  flight between ``NextAnnouncement``s (a read is never cancelled half-way, so no message is lost on the
  connection) and answers whichever comes first; a ``XREAD`` that does not come back within its block plus
  ``silence_seconds`` counts as a lost connection. A notice handed out and not acknowledged within
  ``redeliver_seconds`` is handed out again — the third timed check (ADR-DOE-EVENTS-002 R8 names the others): it
  reads no data and runs only while a ``NextAnnouncement`` waits and a notice is unacknowledged. Entries the bound
  trimmed before a slow reader read them are gone, like Pub/Sub notices of a lost connection.
- The kept streams are read ahead: one task per subscription keeps an ``XREAD BLOCK`` on the server at all times,
  from its own cursor, and keeps what it took with the subscription (``_READ_BATCH`` at most — a full store
  stops the read until a ``NextAnnouncement`` takes it) until a ``NextAnnouncement`` hands it out; the reader's
  positions move only at the hand-out, so what a closed subscription had read ahead is read again by the next.
  Before, the next ``XREAD`` was sent only by the next ``NextAnnouncement`` and raced the Pub/Sub read, which
  answers at once from the socket while a subscriber has Pub/Sub traffic: a subscriber that asks once between
  reactions of about a second took a kept entry 2 to 3 asks after its ``XADD`` (1.3 to 3.6 s measured; an idle
  reader of the same stream took it within 0.25 s). An entry handed out more than ``_LATE_KEPT_SECONDS`` after
  its ``XADD`` is logged with the time from the ``XADD`` to the read and from the read to the hand-out.
- The hand-out at the next wait: a ``NextAnnouncement`` of a subscription that reads kept channels is answered
  without an ``Await`` from what the reads in flight already hold — the Pub/Sub read once it has answered, and the
  read ahead's entries — and only when they hold nothing does it ``Await`` the next read. The reads run on
  ``await_handler``'s bridge (another thread) while a subscriber reacts on the scheduler's; its source task runs
  only when the subscriber waits, and a reaction's Pub/Sub traffic has answered the source's ask by then. Before,
  the source published that answer and asked again with one more ``Await``, whose answer came after the
  subscriber's own wait had ended (a zero ``Delay`` is one ``Await`` too): an entry added during the reaction
  reached the bus one or two waits later (agora's turn-dispatcher, 2026-11-17: 4.0 to 5.7 s after its ``XADD``,
  with reactions of 1.4 to 3 s). Now the source puts everything that came before the wait on the bus within it.
- The close of a subscription stops its reads in flight first — cancelled on the loop they run on, and waited for
  until they have ended — and only then closes its Pub/Sub connection, which gives the connection back to the
  client's pool. A subscription without kept channels holds its read as a task while a ``NextAnnouncement`` waits,
  for the same reason. Before, the reads were cancelled from the scheduler's thread (``Task.cancel`` is not
  thread-safe, and it does not wait) and the connection was closed and given back at once: a read still running
  saw the connection closed under it, and redis-py's retry connected it again while the next subscription, which
  had taken the same connection from the pool, connected it too — two reads of one socket (agora-screen,
  2026-12-10: ``readuntil() called while another coroutine is already waiting for incoming data`` when four
  subscriptions were closed and made again within 130 ms). A read still running a whole ``timeout_seconds`` after
  its cancel keeps its connection: it is not given back (logged — ``CloseSubscription`` still never fails).
- Words of clean ends are a counter under the key ``doeff-events:handover:<source>:<channel>`` (``@<holder>`` added
  when the wrapper names a ``hand_over_holder``): ``LeaveHandover`` is
  ``INCR`` and ``EXPIRE`` of ``handover_seconds`` in one ``MULTI``, ``TakeHandover`` one script that decrements the
  counter only when it is above zero (``1`` = taken). Both go through the sending client, held to
  ``timeout_seconds`` like ``Announce``.
- Holds of sending processes are a hash under the key ``doeff-events:sending:<source>:<channel>`` (``@<holder>`` as
  above): one field per process token, its value the server's time in milliseconds when the hold runs out.
  ``HoldSending`` is one script that reads the server's clock (``TIME``), drops the fields that ran out, answers
  whether another token's field is left (``1``), writes its own, and keeps the key as long as its longest field.
  When each token started (``HoldSending.started_ms``) is a second hash under the same key with ``:since`` added
  (kept apart so that a process of an older version, which reads every field of the first hash as a number, still
  reads it): a field left counts only when its token started no later than the asking one (0 = unknown, counted both
  ways), and the script drops the start of every token whose hold ran out.
"""

import asyncio
import json
import logging
import os
import threading
import time
import uuid
from dataclasses import dataclass, replace
from datetime import datetime
from functools import partial
from typing import TYPE_CHECKING, Final, Generic, TypeAlias, TypeVar, final, get_args

from doeff_core_effects import Await
from doeff_time import Delay, DelayEffect, GetTime, GetTimeEffect

from doeff import K, Pass, Program, Resume, do
from doeff import handler as _program_handler
from doeff_events._effects.notices import (
    HANDOVER_SECONDS,
    KEPT_REDELIVERY_SECONDS,
    SENDING_HOLD_SECONDS,
    SENDING_RENEW_SECONDS,
    AckAnnouncement,
    Announce,
    Announcement,
    AwaitBrokerBack,
    AwaitHandover,
    BrokerUnreachable,
    ChannelSubscription,
    CloseSubscription,
    HandoverStillHeld,
    HoldSending,
    KeepSending,
    LeaveHandover,
    NextAnnouncement,
    ProbeBroker,
    ReleaseSending,
    SubscribeChannels,
    TakeHandover,
)
from doeff_events._handlers._kept_readers import KeptReaders

if TYPE_CHECKING:
    from collections.abc import AsyncIterator, Awaitable, Callable, Generator

    from redis.asyncio import Redis
    from redis.asyncio.client import PubSub

    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

_T = TypeVar("_T")

_NAME: Final = "name"
_BODY: Final = "body"

# The longest a subscription's connection may answer nothing before it counts as lost: the
# read replica's keeper in agora must learn of a dead subscription within 7 s (its ADR R10).
SUBSCRIPTION_SILENCE_SECONDS: Final = 7.0

# The most notices one read of a subscription takes from what has already come: the
# Pub/Sub notices already received on the connection, and the entries ``XREAD … COUNT`` answers per kept stream.
_READ_BATCH: Final = 1000

# A kept channel's entry handed out later than this after its ``XADD`` is logged (the module's notes on the read
# ahead): the time from the ``XADD`` to the read tells a slow server or connection, the time from the read to the
# hand-out a subscriber that asks late.
_LATE_KEPT_SECONDS: Final = 1.0

_logger = logging.getLogger(__name__)

# The approximate number of entries a kept channel's stream holds (``XADD … MAXLEN ~``): a reader further behind
# than this loses the oldest, as a Pub/Sub subscriber loses what was sent while it was away.
KEPT_LOG_LENGTH: Final = 10000
# The key of a kept channel's stream (a prefix keeps the streams apart from any other key of the database).
KEPT_KEY_PREFIX: Final = "doeff-events:kept:"
# The key of the words of clean ends of one source on one channel (``LeaveHandover`` / ``TakeHandover``).
HANDOVER_KEY_PREFIX: Final = "doeff-events:handover:"
# Take one word when the counter holds one: a check and a decrement the server runs as one step, so two starts never
# take the same word.
_TAKE_HANDOVER_SCRIPT: Final = (
    "local held = tonumber(redis.call('GET', KEYS[1]) or '0') "
    "if held > 0 then redis.call('DECR', KEYS[1]) return 1 end "
    "return 0"
)
# The key of the holds of the processes sending as one source on one channel (``HoldSending``).
SENDING_KEY_PREFIX: Final = "doeff-events:sending:"
# Renew one hold and answer whether another token that started no later still holds: KEYS[1] = the holds,
# KEYS[2] = their starts, ARGV[1] = the token, ARGV[2] = the hold in ms, ARGV[3] = the token's start in ms (0 = unknown).
_HOLD_SENDING_SCRIPT: Final = (
    "local t = redis.call('TIME') "
    "local now = tonumber(t[1]) * 1000 + math.floor(tonumber(t[2]) / 1000) "
    "local own = tonumber(ARGV[3]) or 0 "
    "local fields = redis.call('HGETALL', KEYS[1]) "
    "local others = 0 "
    "local last = now + tonumber(ARGV[2]) "
    "for i = 1, #fields, 2 do "
    "local until_ms = tonumber(fields[i + 1]) or 0 "
    "if until_ms <= now then redis.call('HDEL', KEYS[1], fields[i]) redis.call('HDEL', KEYS[2], fields[i]) "
    "else if fields[i] ~= ARGV[1] then "
    "local started = tonumber(redis.call('HGET', KEYS[2], fields[i]) or '0') or 0 "
    "if started == 0 or own == 0 or started <= own then others = 1 end end "
    "if until_ms > last then last = until_ms end end end "
    "redis.call('HSET', KEYS[1], ARGV[1], now + tonumber(ARGV[2])) "
    "redis.call('HSET', KEYS[2], ARGV[1], own) "
    "redis.call('PEXPIRE', KEYS[1], last - now) "
    "redis.call('PEXPIRE', KEYS[2], last - now) "
    "return others"
)

# The suffix of the set of the starts waiting for a word on one key of holds (``AwaitHandover``), and the prefix of
# the list each waiting start blocks on (``BLPOP``) — what leaving a word or releasing a hold pushes to.
_WAITERS_SUFFIX: Final = ":waiters"
HANDOVER_WAKE_PREFIX: Final = "doeff-events:handover-wake:"
# How long a wake pushed to a waiting start's list is kept when nobody pops it (the start ended meanwhile).
_WAKE_KEEP_MS: Final = 60_000
# Push one wake to every start waiting on a key (KEYS[n] = the set of waiters; ARGV[w] = the wake prefix,
# ARGV[w + 1] = how long a wake is kept): the tail of the scripts that leave a word and that release a hold.
_WAKE_WAITERS: Final = (
    "local waiting = redis.call('SMEMBERS', KEYS[{waiters}]) "
    "for i = 1, #waiting do "
    "local list = ARGV[{prefix}] .. waiting[i] "
    "redis.call('RPUSH', list, 1) redis.call('PEXPIRE', list, ARGV[{prefix} + 1]) end "
)
# Leave one word of a clean end, end the hold of the token that leaves it (when the handler's last keep of it ends —
# ARGV[2] = the token, "" = none), and wake the starts waiting: KEYS[1] = the words, KEYS[2] = the holds, KEYS[3] =
# their starts, KEYS[4] = the waiters; ARGV[1] = how long the words are kept (s), ARGV[3] / ARGV[4] = the wake's.
_LEAVE_HANDOVER_SCRIPT: Final = (
    "local held = redis.call('INCR', KEYS[1]) "
    "redis.call('EXPIRE', KEYS[1], ARGV[1]) "
    "if ARGV[2] ~= '' then redis.call('HDEL', KEYS[2], ARGV[2]) redis.call('HDEL', KEYS[3], ARGV[2]) end "
    + _WAKE_WAITERS.format(waiters=4, prefix=3)
    + "return held"
)
# End the hold of a token and wake the starts waiting: KEYS[1] = the holds, KEYS[2] = their starts, KEYS[3] = the
# waiters; ARGV[1] = the token, ARGV[2] / ARGV[3] = the wake's.
_RELEASE_SENDING_SCRIPT: Final = (
    "redis.call('HDEL', KEYS[1], ARGV[1]) redis.call('HDEL', KEYS[2], ARGV[1]) "
    + _WAKE_WAITERS.format(waiters=3, prefix=2)
    + "return 1"
)
# One look of a waiting start: whether a token that started no later than ARGV[2] (another than ARGV[1]) holds, and
# when the soonest of those holds runs out (ms from now, -1 = none); when none holds and a word is there, take it
# ({1}); else register the waiter ARGV[3] in the set of waiters, kept at least ARGV[4] ms ({0, held, soonest}).
# KEYS[1] = the words, KEYS[2] = the holds, KEYS[3] = their starts, KEYS[4] = the waiters.
_LOOK_HANDOVER_SCRIPT: Final = (
    "local t = redis.call('TIME') "
    "local now = tonumber(t[1]) * 1000 + math.floor(tonumber(t[2]) / 1000) "
    "local own = tonumber(ARGV[2]) or 0 "
    "local fields = redis.call('HGETALL', KEYS[2]) "
    "local before = 0 "
    "local soonest = -1 "
    "for i = 1, #fields, 2 do "
    "local until_ms = tonumber(fields[i + 1]) or 0 "
    "if until_ms > now and fields[i] ~= ARGV[1] then "
    "local started = tonumber(redis.call('HGET', KEYS[3], fields[i]) or '0') or 0 "
    "if started == 0 or own == 0 or started <= own then "
    "before = 1 "
    "if soonest < 0 or until_ms - now < soonest then soonest = until_ms - now end end end end "
    "if before == 0 then "
    "local held = tonumber(redis.call('GET', KEYS[1]) or '0') "
    "if held > 0 then redis.call('DECR', KEYS[1]) redis.call('SREM', KEYS[4], ARGV[3]) return {1, 0, -1} end end "
    "redis.call('SADD', KEYS[4], ARGV[3]) "
    "if redis.call('PTTL', KEYS[4]) < tonumber(ARGV[4]) then redis.call('PEXPIRE', KEYS[4], ARGV[4]) end "
    "return {0, before, soonest}"
)

# Every lower-layer effect the Redis handler answers: the annotation of ``_broker_handler``'s clauses (the VM skips the
# handler for any other effect) and the declaration of the factory ``redis_notice_handler`` read this one union.
RedisNoticeAnswer: TypeAlias = (
    Announce
    | SubscribeChannels
    | NextAnnouncement
    | AckAnnouncement
    | CloseSubscription
    | ProbeBroker
    | LeaveHandover
    | TakeHandover
    | HoldSending
    | KeepSending
    | ReleaseSending
    | AwaitHandover
)
REDIS_NOTICE_ANSWERS: Final[tuple[type, ...]] = get_args(RedisNoticeAnswer)
# Every effect the Redis handler performs: each answer is one ``Await`` of a redis-py coroutine, and closing the
# clients when the body ends is one more (``await_handler`` outside answers them).
REDIS_NOTICE_EFFECTS: Final[tuple[type, ...]] = (Await,)
# What ``broker_back_by_retry`` answers, and what it performs while answering: it reads the clock, waits the interval
# and asks ``ProbeBroker`` (which ``redis_notice_handler`` outside answers).
BROKER_BACK_ANSWERS: Final[tuple[type, ...]] = (AwaitBrokerBack,)
BROKER_BACK_EFFECTS: Final[tuple[type, ...]] = (GetTimeEffect, DelayEffect, ProbeBroker)


class BrokerAnswerMalformed(TypeError):
    """Redis (or the client library) answered in a shape this handler does not know — named instead of guessed."""


class BrokerConnectionsExhausted(RuntimeError):
    """The client's pool of connections to the server is full (redis-py's ``MaxConnectionsError``): this process
    holds every connection the pool allows. It is not an outage — the server answers, and waiting gives no
    connection back — so it is raised by name at once instead of answered as ``BrokerUnreachable`` (
    subscriptions left open filled the pool, and the source waited out its whole patience for a
    broker that was never away)."""


def _text(value: object, what: str) -> str:
    """Check a value read from Redis is text (the client decodes responses)."""
    if not isinstance(value, str):
        raise BrokerAnswerMalformed(f"{what} must be text, got {value!r}")
    return value


@dataclass(frozen=True)
class _Handed:
    """A kept channel's notice handed to its reader and not acknowledged yet, and when (the event loop's clock)."""

    notice: Announcement
    at: float


@final
class _KeptReader:
    """What the handler keeps for one reader name: the id read up to in each kept channel's stream and the notices
    handed out without an acknowledgement, oldest first."""

    __slots__ = ("_mut_handed", "positions")

    def __init__(self) -> None:
        """Start a reader that has read nothing (its first subscription sets the positions at the streams' ends)."""
        self.positions: dict[str, str] = {}
        self._mut_handed: tuple[_Handed, ...] = ()

    def due(self, now: float, redeliver_seconds: float) -> _Handed | None:
        """The oldest unacknowledged notice whose time to be handed out again has come, or ``None``."""
        return next((held for held in self._mut_handed if now - held.at >= redeliver_seconds), None)

    def seconds_to_due(self, now: float, redeliver_seconds: float) -> float | None:
        """How long until the oldest unacknowledged notice is due (``None`` = none is held)."""
        if not self._mut_handed:
            return None
        return max(0.0, redeliver_seconds - (now - self._mut_handed[0].at))

    def hand(self, notice: Announcement, now: float) -> Announcement:
        """Hand ``notice`` out (again) at ``now``: it is the newest unacknowledged one from now on."""
        kept = tuple(held for held in self._mut_handed if not _same_notice(held.notice, notice))
        self._mut_handed = (*kept, _Handed(notice, now))
        return notice

    def hand_all(self, notices: tuple[Announcement, ...], now: float) -> tuple[Announcement, ...]:
        """Hand every one of ``notices`` out at ``now``, in order (``hand`` for one read's entries at once)."""
        kept = tuple(held for held in self._mut_handed if not any(_same_notice(held.notice, one) for one in notices))
        self._mut_handed = (*kept, *(_Handed(notice, now) for notice in notices))
        return notices

    def acknowledged(self, notice: Announcement) -> None:
        """Forget ``notice``: it is not handed out again (nothing changes if it is not held)."""
        self._mut_handed = tuple(held for held in self._mut_handed if not _same_notice(held.notice, notice))


def _same_notice(one: Announcement, other: Announcement) -> bool:
    """Whether two notices are the same entry of a kept channel's stream (its channel and its id)."""
    return one.channel == other.channel and one.receipt == other.receipt


@dataclass(frozen=True)
class _ReadAhead:
    """A kept channel's entry the read ahead took, and when it came (the wall clock, read beside the ``XADD`` time
    in the entry's id)."""

    notice: Announcement
    at: float


@final
class _Listening:
    """The client's side of one ``ChannelSubscription``: redis-py's ``PubSub`` connection for its Pub/Sub channels
    (``None`` when it reads kept channels only), its reader's state for the kept ones, the reads in flight
    between two ``NextAnnouncement``s of a subscription that reads kept channels — the Pub/Sub read and the kept
    streams' read ahead, with the entries it took and has not handed out (``mut_ahead`` — oldest first; the module's
    notes on the read ahead) — and the notices the last read took that are not handed out yet (``mut_taken`` — oldest
    first). Matched by identity. A subscription without kept channels has one read in flight only while a
    ``NextAnnouncement`` waits (``mut_pubsub_read`` too), so that its close can stop it.

    The reads run on the event loop of ``await_handler``'s bridge (another thread), and the handler hands out what
    they already hold on the scheduler's thread (``held_now``): the read ahead's store is changed under a lock, and
    its events are set on the loop. The reads are cancelled on that loop too, and only there (``Task.cancel`` is not
    thread-safe — the module's notes on the close)."""

    __slots__ = (
        "_lock",
        "came",
        "drained",
        "mut_ahead",
        "mut_closed",
        "mut_loop",
        "mut_pubsub_read",
        "mut_stream_read",
        "mut_taken",
        "pubsub",
        "reader",
        "subscription",
    )

    def __init__(
        self, subscription: ChannelSubscription, pubsub: "PubSub | None", reader: _KeptReader | None
    ) -> None:
        """Pair the subscription a program holds with the connection that receives for it."""
        self.subscription: Final = subscription
        self.pubsub: Final = pubsub
        self.reader: Final = reader
        self.mut_pubsub_read: asyncio.Task[tuple[Announcement, ...]] | None = None
        self.mut_stream_read: asyncio.Task[None] | None = None
        # The loop the reads run on (set by the first ask that starts them).
        self.mut_loop: asyncio.AbstractEventLoop | None = None
        self.mut_ahead: tuple[_ReadAhead, ...] = ()
        self._lock: Final = threading.Lock()
        # ``came`` is set while ``mut_ahead`` holds entries (a waiting ask wakes on it); ``drained`` is set by each
        # hand-out (a read ahead that holds ``_READ_BATCH`` entries waits for it).
        self.came: Final = asyncio.Event()
        self.drained: Final = asyncio.Event()
        self.mut_taken: tuple[Announcement, ...] = ()
        # Set when the subscription is closed: no read of it starts any more.
        self.mut_closed = False

    def took_ahead(self, entries: tuple[Announcement, ...]) -> None:
        """Keep the entries one ``XREAD`` of the read ahead took, with when they came (the read ahead's side)."""
        at = time.time()
        with self._lock:
            self.mut_ahead = (*self.mut_ahead, *(_ReadAhead(entry, at) for entry in entries))
        self.came.set()

    def hand_ahead(self) -> tuple[Announcement, ...]:
        """Take every entry the read ahead holds, to hand out now (empty when it holds none); a late one is logged
        (on the loop's thread)."""
        ahead = self._taken_ahead()
        self._handed_out()
        return ahead

    def held_now(self) -> tuple[Announcement, ...]:
        """What the reads in flight already hold, taken without waiting — on the scheduler's thread, so that a
        ``NextAnnouncement`` asked after a reaction is answered without an ``Await`` (the module's notes on the hand-out
        at the next wait): the Pub/Sub read's notices when it has answered, then every entry the read ahead holds,
        handed out now. Empty when they hold nothing, or when a read failed (the next
        ``Await`` raises its lost connection) or none has started."""
        reader = self.reader
        loop = self.mut_loop
        stream = self.mut_stream_read
        if reader is None or loop is None or stream is None or stream.done():
            return ()
        notices: tuple[Announcement, ...] = ()
        pubsub = self.mut_pubsub_read
        if pubsub is not None and pubsub.done() and not pubsub.cancelled() and pubsub.exception() is None:
            self.mut_pubsub_read = None
            notices = pubsub.result()
        entries = self._taken_ahead()
        if entries:
            reader.positions = {**reader.positions, **{entry.channel: entry.receipt for entry in entries}}
            notices = (*notices, *reader.hand_all(entries, loop.time()))
            loop.call_soon_threadsafe(self._handed_out)
        return notices

    def _taken_ahead(self) -> tuple[Announcement, ...]:
        """Take every entry the read ahead holds (empty when it holds none); a late one is logged."""
        with self._lock:
            ahead, self.mut_ahead = self.mut_ahead, ()
        if ahead:
            _log_late(ahead, time.time())
        return tuple(read.notice for read in ahead)

    def _handed_out(self) -> None:
        """After a hand-out (on the loop's thread): a waiting ask no longer wakes for what was taken, and a full read
        ahead reads again."""
        with self._lock:
            if not self.mut_ahead:
                self.came.clear()
        self.drained.set()

    def handed_from_taken(self) -> Announcement | None:
        """The oldest notice the last read took and has not handed out yet (it is handed out now), or ``None``."""
        if not self.mut_taken:
            return None
        first, self.mut_taken = self.mut_taken[0], self.mut_taken[1:]
        return first

    def took(self, notices: tuple[Announcement, ...]) -> Announcement:
        """Keep what one read took (never empty) and hand out its first notice."""
        first, self.mut_taken = notices[0], notices[1:]
        return first

    def dropped(self) -> None:
        """Mark the subscription closed and drop what was taken and not handed out (on the scheduler's thread): a
        read that has not started yet does not start (``_closed_read``). The reads in flight are stopped by
        ``_subscription_closed`` on their own loop."""
        self.mut_closed = True
        with self._lock:
            self.mut_ahead = ()
        self.mut_taken = ()

    def detached_reads(self) -> "tuple[asyncio.Task[object], ...]":
        """Mark the subscription closed and take the reads in flight from it (on the loop they run on — a read that
        is started there afterwards sees the mark), to be cancelled and waited for."""
        self.mut_closed = True
        reads = tuple(read for read in (self.mut_pubsub_read, self.mut_stream_read) if read is not None)
        self.mut_pubsub_read = None
        self.mut_stream_read = None
        return reads


def _added_at(receipt: str) -> float:
    """The wall-clock time of an entry's ``XADD``: the milliseconds part of its stream id."""
    return int(receipt.split("-", 1)[0]) / 1000


def _log_late(ahead: "tuple[_ReadAhead, ...]", handed_at: float) -> None:
    """Log one line for a hand-out whose oldest entry is later than ``_LATE_KEPT_SECONDS`` after its ``XADD``: where
    the time went — before the read (the server or the connection) or after it (the subscriber asked late)."""
    oldest = ahead[0]
    receipt = oldest.notice.receipt or "0-0"
    added = _added_at(receipt)
    if handed_at - added <= _LATE_KEPT_SECONDS:
        return
    _logger.warning(
        "kept notice handed out late: channel=%s receipt=%s name=%s xadd_to_read_ms=%d read_to_handed_ms=%d "
        "entries=%d",
        oldest.notice.channel,
        receipt,
        oldest.notice.name,
        round((oldest.at - added) * 1000),
        round((handed_at - oldest.at) * 1000),
        len(ahead),
    )


@dataclass(frozen=True)
class _Failed:
    """A broker call that could not reach the server, as a value (``detail`` = the library's words)."""

    detail: str


async def _announce(client: "Redis", effect: Announce) -> int:
    """``PUBLISH`` of one JSON object holding the notice's wire name and encoded event; the server's count of
    subscribers that received it is the answer."""
    text = json.dumps({_NAME: effect.name, _BODY: effect.body}, ensure_ascii=False)
    receivers: object = await client.publish(effect.channel, text)
    if isinstance(receivers, bool) or not isinstance(receivers, int):
        raise BrokerAnswerMalformed(f"PUBLISH must answer the number of receivers, got {receivers!r}")
    return receivers


_Handover = TypeVar(
    "_Handover", LeaveHandover, TakeHandover, HoldSending, KeepSending, ReleaseSending, AwaitHandover
)


def _held(effect: _Handover, holder: str) -> _Handover:
    """``effect`` under ``holder`` when it names no holder of its own (the handler's ``handover_holder``)."""
    return replace(effect, holder=holder) if holder and not effect.holder else effect


def _handover_key(channel: str, source: str, holder: str = "") -> str:
    """The key of the words of clean ends of ``source`` on ``channel`` (left by ``holder`` — ``@<holder>`` after the
    channel; no suffix for "", the key of before holders were named)."""
    return f"{HANDOVER_KEY_PREFIX}{source}:{channel}" + (f"@{holder}" if holder else "")


def _waiters_key(channel: str, source: str, holder: str = "") -> str:
    """The key of the set of the starts waiting for a word on ``channel`` (``AwaitHandover``)."""
    return _sending_key(channel, source, holder) + _WAITERS_SUFFIX


async def _handover_left(client: "Redis", effect: LeaveHandover, keep_seconds: float) -> None:
    """Leave one word of a clean end kept ``keep_seconds`` from now, end the hold of ``effect.token`` (when it names
    one) and wake the starts waiting there — one script (``_LEAVE_HANDOVER_SCRIPT``)."""
    key = _handover_key(effect.channel, effect.source, effect.holder)
    holds = _sending_key(effect.channel, effect.source, effect.holder)
    held: object = await client.eval(
        _LEAVE_HANDOVER_SCRIPT,
        4,
        key,
        holds,
        f"{holds}:since",
        _waiters_key(effect.channel, effect.source, effect.holder),
        max(1, round(keep_seconds)),
        effect.token,
        HANDOVER_WAKE_PREFIX,
        _WAKE_KEEP_MS,
    )
    # One line per clean end and channel (a process ends once): with the start's miss warning it tells whether a
    # start that found none followed an end that left none, or one whose word was left under another key or taken.
    _logger.warning("left a clean end under %s (pid %d): %r words held now", key, os.getpid(), held)


async def _handover_taken(client: "Redis", effect: TakeHandover) -> bool:
    """Take one word of a clean end when the counter holds one (``_TAKE_HANDOVER_SCRIPT``): ``True`` when taken."""
    taken: object = await client.eval(_TAKE_HANDOVER_SCRIPT, 1, _handover_key(effect.channel, effect.source, effect.holder))
    if isinstance(taken, bool) or taken not in (0, 1):
        raise BrokerAnswerMalformed(f"the take of a word of a clean end must answer 0 or 1, got {taken!r}")
    return taken == 1


def _sending_key(channel: str, source: str, holder: str = "") -> str:
    """The key of the holds of the processes sending as ``source`` on ``channel`` (``@<holder>`` as the words of
    clean ends)."""
    return f"{SENDING_KEY_PREFIX}{source}:{channel}" + (f"@{holder}" if holder else "")


async def _sending_held(client: "Redis", effect: HoldSending) -> bool:
    """Renew ``effect``'s hold and answer whether another token that started no later holds
    (``_HOLD_SENDING_SCRIPT``)."""
    key = _sending_key(effect.channel, effect.source, effect.holder)
    others: object = await client.eval(
        _HOLD_SENDING_SCRIPT,
        2,
        key,
        f"{key}:since",
        effect.token,
        max(1, round(effect.seconds * 1000)),
        effect.started_ms,
    )
    if isinstance(others, bool) or others not in (0, 1):
        raise BrokerAnswerMalformed(f"the hold of a sending process must answer 0 or 1, got {others!r}")
    return others == 1


async def _sending_released(client: "Redis", effect: ReleaseSending) -> None:
    """End the hold of ``effect.token`` and wake the starts waiting behind it (``_RELEASE_SENDING_SCRIPT``)."""
    holds = _sending_key(effect.channel, effect.source, effect.holder)
    await client.eval(
        _RELEASE_SENDING_SCRIPT,
        3,
        holds,
        f"{holds}:since",
        _waiters_key(effect.channel, effect.source, effect.holder),
        effect.token,
        HANDOVER_WAKE_PREFIX,
        _WAKE_KEEP_MS,
    )


@dataclass(frozen=True)
class _Look:
    """One look of a waiting start (``_LOOK_HANDOVER_SCRIPT``): whether it took a word, whether a process that
    started no later holds, and in how many seconds the soonest of those holds runs out (``None`` = none holds)."""

    taken: bool
    held: bool
    runs_out: float | None


def _look_of(answer: object) -> _Look:
    """Read the script's answer ``{taken, held, soonest ms}``."""
    if not isinstance(answer, list) or len(answer) != 3 or not all(isinstance(part, int) for part in answer):
        raise BrokerAnswerMalformed(f"the look of a waiting start must answer three integers, got {answer!r}")
    taken, held, soonest = answer
    return _Look(taken == 1, held == 1, soonest / 1000 if soonest >= 0 else None)


async def _handover_awaited(
    sending: "Redis", receiving: "Redis", effect: AwaitHandover, timeout_seconds: float
) -> "bool | HandoverStillHeld":
    """Answer one ``AwaitHandover`` on the server: look (``_LOOK_HANDOVER_SCRIPT`` — it registers this start among the
    waiters of the key before it reads, so a word left after the look wakes it), and while that decides nothing,
    block on this start's own wake list (``BLPOP``) until a word is left or a hold released there, the wait's seconds
    end, or the soonest hold it waits behind runs out — the times that can change the answer, and no other. The
    ``BLPOP`` holds one connection of the subscriptions' client while it blocks; one that does not come back within
    its timeout plus ``timeout_seconds`` counts as a lost connection."""
    waiter = f"{effect.token}:{uuid.uuid4().hex}"
    wake = f"{HANDOVER_WAKE_PREFIX}{waiter}"
    words = _handover_key(effect.channel, effect.source, effect.holder)
    holds = _sending_key(effect.channel, effect.source, effect.holder)
    waiters = _waiters_key(effect.channel, effect.source, effect.holder)
    loop = asyncio.get_running_loop()
    began = loop.time()
    answer: bool | HandoverStillHeld | None = None
    while answer is None:
        left = effect.seconds - (loop.time() - began)
        # The set of waiters outlives the longest block of this start (a hold runs out within its seconds).
        keep_ms = round((max(left, 0.0) + SENDING_HOLD_SECONDS + _WAKE_KEEP_MS / 1000) * 1000)
        look = _look_of(
            await sending.eval(
                _LOOK_HANDOVER_SCRIPT, 4, words, holds, f"{holds}:since", waiters,
                effect.token, effect.started_ms, waiter, keep_ms,
            )
        )
        if look.taken:
            answer = True
            continue
        if left <= 0 and not look.held:
            answer = False
        elif left <= 0 and not effect.past_held:
            answer = HandoverStillHeld()
        else:
            deadlines = (*((left,) if left > 0 else ()), *((look.runs_out,) if look.runs_out is not None else ()))
            block = max(0.01, min(deadlines)) if deadlines else SENDING_HOLD_SECONDS
            try:
                async with asyncio.timeout(block + timeout_seconds):
                    await receiving.blpop([wake], timeout=block)
            except TimeoutError:
                raise _unanswered(timeout_seconds, "the wait for a word of a clean end (BLPOP)") from None
    async with sending.pipeline(transaction=True) as pipe:
        pipe.srem(waiters, waiter)
        pipe.delete(wake)
        await pipe.execute()
    return answer


@final
class _Keeping:
    """The handler's side of the kept holds of one ``(channel, source, holder, token)`` (``KeepSending``): how many
    keeps are not released, the hold it writes, and the task on the bridge's loop that writes it again every
    ``SENDING_RENEW_SECONDS`` (ADR-DOE-EVENTS-002 R9) — with the failure that ended it, if any."""

    __slots__ = ("count", "failure", "hold", "mut_renewal")

    def __init__(self, hold: HoldSending) -> None:
        """Start with one keep and no renewal yet."""
        self.count = 1
        self.hold = hold
        self.mut_renewal: asyncio.Task[None] | None = None
        self.failure: BrokerConnectionsExhausted | None = None

    def stop(self) -> None:
        """Stop the renewal (from the scheduler's thread — the cancel is handed to the loop)."""
        renewal, self.mut_renewal = self.mut_renewal, None
        if renewal is not None and not renewal.done():
            renewal.get_loop().call_soon_threadsafe(renewal.cancel)


async def _renewed(client: "Redis", keeping: _Keeping) -> None:
    """Write ``keeping``'s hold again every ``SENDING_RENEW_SECONDS`` until stopped: the one interval of the holds,
    a write of the process's own lease (its answer is not used — nothing is looked at). A server that cannot be
    reached is written to at the next renewal (said once per outage); a full pool of connections ends the renewal
    and is raised at the release (``BrokerConnectionsExhausted`` is never swallowed)."""
    failing = False
    while True:
        await asyncio.sleep(SENDING_RENEW_SECONDS)
        try:
            written = await _or_failed(_sending_held(client, keeping.hold))
        except BrokerConnectionsExhausted as error:
            keeping.failure = error
            _logger.error("the hold of %s (pid %d) is not renewed: %s", keeping.hold.channel, os.getpid(), error)
            return
        if isinstance(written, _Failed) and not failing:
            _logger.warning(
                "the hold of %s (pid %d) is not renewed now (%s): it is written again at the next renewal",
                keeping.hold.channel,
                os.getpid(),
                written.detail,
            )
        failing = isinstance(written, _Failed)


async def _kept(client: "Redis", keeping: _Keeping) -> None:
    """Write ``keeping``'s hold now and start its renewal on this loop (the first keep of a process's hold)."""
    try:
        await _sending_held(client, keeping.hold)
    finally:
        keeping.mut_renewal = asyncio.ensure_future(_renewed(client, keeping))


async def _reached(client: "Redis") -> None:
    """``PING`` — whether a connection to the server can be made now (nothing is read or written)."""
    await client.ping()


def _silent(silence_seconds: float, waited_for: str) -> Exception:
    """The failure of a subscription's connection that answered nothing for ``silence_seconds`` — redis-py's
    ``TimeoutError``, so that it is answered ``BrokerUnreachable`` like any lost connection."""
    from redis.exceptions import TimeoutError as RedisTimeoutError

    return RedisTimeoutError(
        f"the subscription's connection answered nothing for {silence_seconds} s (waiting for {waited_for}): "
        "it is counted lost"
    )


def _unanswered(timeout_seconds: float, waited_for: str) -> Exception:
    """The failure of a call of the subscriptions' client that did not end within ``timeout_seconds`` — redis-py's
    ``TimeoutError``, so that it is answered ``BrokerUnreachable`` like any lost connection."""
    from redis.exceptions import TimeoutError as RedisTimeoutError

    return RedisTimeoutError(
        f"the notice broker did not end {waited_for} within {timeout_seconds} s: it is counted unreachable"
    )


async def _within(timeout_seconds: float, waited_for: str, call: "Awaitable[_T]") -> "_T":
    """Await ``call``, which must end within ``timeout_seconds``: the calls of the subscriptions' client that are not
    the wait for a notice (making and closing a subscription — the module's notes on the two clients)."""
    try:
        async with asyncio.timeout(timeout_seconds):
            return await call
    except TimeoutError:
        raise _unanswered(timeout_seconds, waited_for) from None


async def _subscribe(client: "Redis", subscription: ChannelSubscription, timeout_seconds: float) -> "PubSub":
    """``SUBSCRIBE`` and wait for the server's confirmation of every channel, so that a notice announced after
    the answer is received. The whole — the connection's handshake, the command and every confirmation — must end
    within ``timeout_seconds``, or it fails like a lost connection. A subscription that cannot be made is closed
    again (within the same limit) before the failure is passed on."""
    pubsub = client.pubsub()
    try:
        await _within(timeout_seconds, "the handshake, SUBSCRIBE and its confirmation", _confirmed(pubsub, subscription))
    except BaseException:
        await _or_failed(_within(timeout_seconds, "the close of a subscription it could not make", pubsub.aclose()))
        raise
    return pubsub


async def _confirmed(pubsub: "PubSub", subscription: ChannelSubscription) -> None:
    """``SUBSCRIBE`` every channel (redis-py makes the connection first) and read until the server confirmed each —
    the caller holds the whole to its limit."""
    await pubsub.subscribe(*subscription.channels)
    confirmed = 0
    while confirmed < len(subscription.channels):
        message: object = await pubsub.get_message(ignore_subscribe_messages=False, timeout=None)
        if isinstance(message, dict) and message.get("type") == "subscribe":
            confirmed += 1


async def _next_message(pubsub: "PubSub", silence_seconds: float) -> object:
    """The next message on the subscription's connection other than an answer to ``PING``. After half the silence
    without a message, ask ``PING``; after the other half without one either, the connection is lost (a server
    that answers sends the ``PONG`` at once, so only a peer that stopped answering reaches the end). The end of a
    half alone does not tell the peer's silence from this loop's own standstill (the module's notes), so what has
    already come is taken first."""
    half = silence_seconds / 2
    asked = False
    while True:
        response: object = await pubsub.parse_response(block=False, timeout=half)
        if response is None:
            response = await pubsub.parse_response(block=False, timeout=0)
        if response is None:
            if asked:
                raise _silent(silence_seconds, "a notice or the answer to PING")
            # A timed check, not a retry loop: it reads no data and runs only while a NextAnnouncement waits — a
            # subscribed Redis tells nothing while it is quiet, so nothing else can tell a peer that stopped
            # answering (ADR-DOE-EVENTS-002 R8).
            await pubsub.ping()
            asked = True
        elif _answers_ping(response):
            asked = False
        else:
            return await pubsub.handle_message(response, ignore_subscribe_messages=False)


def _answers_ping(response: object) -> bool:
    """Whether a reply read on a subscribed connection is the answer to ``PING``: ``PONG`` under RESP3 (a subscribed
    connection answers commands as usual; notices come as pushes), ``["pong", ""]`` under RESP2. Told apart before
    redis-py's ``handle_message``, which reads a RESP3 ``PONG`` as a message of type ``"P"``."""
    return response == "PONG" or (isinstance(response, list) and response[:1] == ["pong"])


async def _next_notices(pubsub: "PubSub", silence_seconds: float) -> tuple[Announcement, ...]:
    """Wait for the next notice of the subscription — without a limit while the connection answers, and failing
    as a lost connection once it answers nothing for ``silence_seconds`` — then take, without waiting, the notices
    already received on the connection after it (``_READ_BATCH`` in all at most; the module's notes on one read).
    Only notices are expected on a subscribed connection once the subscription is confirmed; another kind of
    message is named, not skipped."""
    first = _notice_of(await _next_message(pubsub, silence_seconds))
    return (first, *[notice async for notice in _already_received(pubsub, _READ_BATCH - 1)])


async def _already_received(pubsub: "PubSub", limit: int) -> "AsyncIterator[Announcement]":
    """The notices already received on the subscription's connection, in order, ``limit`` at most — each read
    answers at once (``parse_response(block=False, timeout=0)``: ``None`` = nothing more has come). An answer to
    ``PING`` among them is passed over."""
    for _ in range(limit):
        response: object = await pubsub.parse_response(block=False, timeout=0)
        if response is None:
            return
        if not _answers_ping(response):
            yield _notice_of(await pubsub.handle_message(response, ignore_subscribe_messages=False))


def _notice_of(message: object) -> Announcement:
    """The notice of one message read on a subscribed connection (another kind of message is named)."""
    if not isinstance(message, dict) or message.get("type") != "message":
        raise BrokerAnswerMalformed(f"a subscribed connection must deliver a notice, got {message!r}")
    payload: object = json.loads(_text(message.get("data"), "the data of a notice"))
    if not isinstance(payload, dict):
        raise BrokerAnswerMalformed(f"a notice must be a JSON object, got {payload!r}")
    notice: dict[object, object] = payload
    return Announcement(
        channel=_text(message.get("channel"), "the channel of a notice"),
        name=_text(notice.get(_NAME), f"the field {_NAME!r} of a notice"),
        body=_text(notice.get(_BODY), f"the field {_BODY!r} of a notice"),
    )


def _kept_key(channel: str) -> str:
    """The key of a kept channel's stream."""
    return f"{KEPT_KEY_PREFIX}{channel}"


async def _announce_kept(client: "Redis", effect: Announce) -> int:
    """``XADD`` of the notice's wire name and encoded event to the kept channel's stream (approximately bounded to
    ``KEPT_LOG_LENGTH`` entries); ``1`` once the stream holds it."""
    added: object = await client.xadd(
        _kept_key(effect.channel), {_NAME: effect.name, _BODY: effect.body}, maxlen=KEPT_LOG_LENGTH, approximate=True
    )
    _text(added, "the id XADD answers")
    return 1


async def _kept_positions(client: "Redis", channels: tuple[str, ...]) -> dict[str, str]:
    """The id of the last entry of each kept channel's stream (``"0-0"`` for a stream with none): where a reader's
    first subscription starts, so that what is added after the answer is read."""
    positions: dict[str, str] = {}
    for channel in channels:
        last: object = await client.xrevrange(_kept_key(channel), count=1)
        if not isinstance(last, list):
            raise BrokerAnswerMalformed(f"XREVRANGE must answer a list of entries, got {last!r}")
        positions[channel] = "0-0" if not last else _entry_id(last[0])
    return positions


def _entry_id(entry: object) -> str:
    """The id of one stream entry (``[id, fields]``) as Redis answers it."""
    if not isinstance(entry, list | tuple) or len(entry) != 2:
        raise BrokerAnswerMalformed(f"a stream entry must be [id, fields], got {entry!r}")
    return _text(entry[0], "the id of a stream entry")


def _kept_notice(key: object, entry: object) -> Announcement:
    """The notice of one entry of a kept channel's stream (its id is the receipt)."""
    stream = _text(key, "the key of a stream")
    if not stream.startswith(KEPT_KEY_PREFIX):
        raise BrokerAnswerMalformed(f"XREAD answered a stream that is not a kept channel: {stream!r}")
    receipt = _entry_id(entry)
    fields: object = entry[1]  # pyright: ignore[reportIndexIssue] — _entry_id checked the pair
    if not isinstance(fields, dict):
        raise BrokerAnswerMalformed(f"a stream entry's fields must be a mapping, got {fields!r}")
    notice: dict[object, object] = fields
    return Announcement(
        channel=stream[len(KEPT_KEY_PREFIX) :],
        name=_text(notice.get(_NAME), f"the field {_NAME!r} of a kept notice"),
        body=_text(notice.get(_BODY), f"the field {_BODY!r} of a kept notice"),
        receipt=receipt,
    )


def _entries(answer: object) -> tuple[Announcement, ...]:
    """Every entry ``XREAD`` answered, stream by stream and in each stream's order (empty when the block ended with
    none) — RESP2 answers a list of ``[key, entries]``, RESP3 a mapping of key to entries."""
    if answer is None:
        return ()
    streams: object = list(answer.items()) if isinstance(answer, dict) else answer
    if not isinstance(streams, list):
        raise BrokerAnswerMalformed(f"XREAD must answer the streams it read, got {answer!r}")
    for stream in streams:
        if not isinstance(stream, list | tuple) or len(stream) != 2 or not isinstance(stream[1], list):
            raise BrokerAnswerMalformed(f"XREAD must answer [key, entries] per stream, got {stream!r}")
    return tuple(_kept_notice(stream[0], entry) for stream in streams for entry in stream[1])


async def _next_kept_entries(
    client: "Redis", positions: dict[str, str], silence_seconds: float, count: int
) -> tuple[Announcement, ...]:
    """``XREAD BLOCK`` for the entries after ``positions`` (``count`` per stream at most — the module's notes on
    one read). Blocks half the silence; empty = nothing came (a quiet stream is not a lost connection). A server
    that does not answer within the block and the silence is a lost connection — unless its answer came while this
    loop stood still: ``asyncio.wait`` leaves the read alone at the timeout, so a read whose answer has come ends in
    the same turn of the loop and is taken (``asyncio.wait_for`` would cancel it)."""
    half = silence_seconds / 2
    streams = {_kept_key(channel): position for channel, position in positions.items()}
    read: asyncio.Future[object] = asyncio.ensure_future(client.xread(streams, count=count, block=int(half * 1000)))
    try:
        answered, _ = await asyncio.wait({read}, timeout=half + silence_seconds)
    finally:
        if not read.done():
            read.cancel()
            await asyncio.wait({read})
    if not answered:
        raise _silent(silence_seconds, "the answer of XREAD BLOCK")
    return _entries(read.result())


async def _read_ahead(client: "Redis", listening: _Listening, silence_seconds: float) -> None:
    """Keep an ``XREAD BLOCK`` of the subscription's kept streams on the server at all times, so that an entry is
    read when it is added and not when the next ``NextAnnouncement`` asks (the module's notes on the read ahead).
    Reads from its own cursor — the reader's positions when it starts — and keeps what it takes with the
    subscription; while ``_READ_BATCH`` entries wait for a hand-out it reads nothing. Ends only by its cancel or by
    failing (a lost connection — the next ``NextAnnouncement`` raises it)."""
    reader = listening.reader
    if reader is None:
        raise LookupError(f"{listening.subscription!r} reads no kept channel")
    cursor = {channel: reader.positions[channel] for channel in listening.subscription.kept}
    while True:
        room = _READ_BATCH - len(listening.mut_ahead)
        if room <= 0:
            listening.drained.clear()
            await listening.drained.wait()
            continue
        entries = await _next_kept_entries(client, cursor, silence_seconds, room)
        if entries:
            cursor = {**cursor, **{entry.channel: entry.receipt for entry in entries}}
            listening.took_ahead(entries)


async def _next_with_kept(
    receiving: "Redis", listening: _Listening, silence_seconds: float, redeliver_seconds: float
) -> tuple[Announcement, ...]:
    """The next notices of a subscription that reads kept channels (never empty): an unacknowledged notice that is
    due again, or what has come — the Pub/Sub connection's next notices when its read has answered, and every entry
    the read ahead holds (the Pub/Sub notices first). The entries are handed out here, and the reader's positions
    move past them. The Pub/Sub read and the read ahead stay in flight across calls (a call cancelled by its task
    leaves them for the next one)."""
    reader = listening.reader
    if reader is None:
        raise LookupError(f"{listening.subscription!r} reads no kept channel")
    loop = asyncio.get_running_loop()
    while True:
        if listening.mut_closed:
            raise _closed_read()
        now = loop.time()
        due = reader.due(now, redeliver_seconds)
        if due is not None:
            return (reader.hand(due.notice, now),)
        if listening.pubsub is not None and listening.mut_pubsub_read is None:
            listening.mut_pubsub_read = asyncio.ensure_future(_next_notices(listening.pubsub, silence_seconds))
        if listening.mut_stream_read is None:
            listening.mut_loop = loop
            listening.mut_stream_read = asyncio.ensure_future(_read_ahead(receiving, listening, silence_seconds))
        if not listening.mut_ahead and not listening.mut_stream_read.done():
            came = asyncio.ensure_future(listening.came.wait())
            reads = {read for read in (listening.mut_pubsub_read, listening.mut_stream_read, came) if read is not None}
            try:
                await asyncio.wait(
                    reads, timeout=reader.seconds_to_due(now, redeliver_seconds), return_when=asyncio.FIRST_COMPLETED
                )
            finally:
                came.cancel()
        if listening.mut_closed:
            # Closed while this call waited: its reads were taken and stopped by the close.
            raise _closed_read()
        if listening.mut_stream_read.done():
            # The read ahead ends only by failing: its lost connection is this call's (what it held is read again
            # by the next subscription — the positions did not move past it).
            failed, listening.mut_stream_read = listening.mut_stream_read, None
            failed.result()
        notices: tuple[Announcement, ...] = ()
        if listening.mut_pubsub_read is not None and listening.mut_pubsub_read.done():
            read_notices, listening.mut_pubsub_read = listening.mut_pubsub_read, None
            notices = read_notices.result()
        entries = listening.hand_ahead()
        if entries:
            reader.positions = {**reader.positions, **{entry.channel: entry.receipt for entry in entries}}
            notices = (*notices, *reader.hand_all(entries, loop.time()))
        if notices:
            return notices


def _closed_read() -> Exception:
    """The failure of a read of a subscription that was closed — redis-py's ``ConnectionError``, so that a
    ``NextAnnouncement`` still waiting on it (its task was not stopped first) is answered ``BrokerUnreachable``."""
    from redis.exceptions import ConnectionError as RedisConnectionError

    return RedisConnectionError("the subscription was closed while its read waited")


async def _next_alone(listening: _Listening, silence_seconds: float) -> tuple[Announcement, ...]:
    """The next notices of a subscription without kept channels (``_next_notices``), read by a task the
    subscription holds while it runs, so that its close can stop the read and wait for its end
    (``_subscription_closed``). Cancelling this call cancels the read, as before; a read stopped by the close is
    answered as a closed subscription."""
    pubsub = listening.pubsub
    if pubsub is None:
        raise LookupError(f"{listening.subscription!r} reads no Pub/Sub channel")
    if listening.mut_closed:
        raise _closed_read()
    listening.mut_loop = asyncio.get_running_loop()
    read = asyncio.ensure_future(_next_notices(pubsub, silence_seconds))
    listening.mut_pubsub_read = read
    try:
        return await read
    except asyncio.CancelledError:
        current = asyncio.current_task()
        if listening.mut_closed and (current is None or current.cancelling() == 0):
            raise _closed_read() from None
        raise
    finally:
        if listening.mut_pubsub_read is read:
            listening.mut_pubsub_read = None


async def _reads_stopped(listening: _Listening) -> None:
    """Take the subscription's reads in flight, cancel them and wait until each has ended (on the loop they run
    on). A read that failed before the close is not told again (its failure is read here)."""
    reads = listening.detached_reads()
    for read in reads:
        read.cancel()
    if reads:
        await asyncio.wait(reads)
    for read in reads:
        failure = None if read.cancelled() else read.exception()
        if failure is not None:
            _logger.info("a read of the closed subscription %r had failed: %r", listening.subscription, failure)


async def _reads_ended(listening: _Listening, timeout_seconds: float) -> bool:
    """Stop the subscription's reads on the loop they run on — this one, or another thread's, reached with
    ``run_coroutine_threadsafe`` — and wait until they have ended, ``timeout_seconds`` at most: ``True`` once none
    runs."""
    loop = listening.mut_loop
    here = asyncio.get_running_loop()
    try:
        async with asyncio.timeout(timeout_seconds):
            if loop is None or loop is here:
                await _reads_stopped(listening)
            elif loop.is_closed():
                # Nothing runs on a closed loop any more.
                listening.detached_reads()
            else:
                await asyncio.wrap_future(asyncio.run_coroutine_threadsafe(_reads_stopped(listening), loop))
    except TimeoutError:
        return False
    return True


async def _subscription_closed(listening: _Listening, timeout_seconds: float) -> None:
    """Close one subscription: stop its reads and wait for their end, then close its Pub/Sub connection, which
    gives the connection back to the pool — so a read that is still running never connects again a connection
    the next subscription took (the module's notes on the close). A read that does not end within
    ``timeout_seconds`` keeps the connection: it is not given back, and the close fails as unanswered."""
    ended = await _reads_ended(listening, timeout_seconds)
    pubsub = listening.pubsub
    if not ended:
        _logger.error(
            "a read of the closed subscription %r did not end within %s s: its connection is not given back to "
            "the pool",
            listening.subscription,
            timeout_seconds,
        )
        raise _unanswered(timeout_seconds, "the reads of a closed subscription")
    if pubsub is not None:
        await _within(timeout_seconds, "the close of a subscription", pubsub.aclose())


async def _or_failed(call: "Awaitable[_T]") -> "_T | _Failed":
    """Run one broker call; a connection that cannot be made or was lost becomes ``_Failed`` (a value) instead
    of an exception, so that the handler answers ``BrokerUnreachable``. A full pool of connections is not that
    (redis-py names it a ``ConnectionError`` too): it raises ``BrokerConnectionsExhausted``."""
    from redis.exceptions import ConnectionError as RedisConnectionError
    from redis.exceptions import MaxConnectionsError
    from redis.exceptions import TimeoutError as RedisTimeoutError

    try:
        return await call
    except MaxConnectionsError as error:
        raise BrokerConnectionsExhausted(
            f"the client's pool of connections to the notice broker is full ({error}): this process holds every "
            "connection the pool allows — a subscription or a call that is not given back"
        ) from error
    except (RedisConnectionError, RedisTimeoutError, OSError) as error:
        return _Failed(f"{type(error).__name__}: {error}")


@final
class _OnAwait(Generic[_T]):
    """What the handler hands ``Await``: an awaitable that makes its call's coroutine only when it is awaited.
    When the task performing the ``Await`` is stopped before the answerer took it, the effect is dropped with
    nothing made — no coroutine is left unawaited ("coroutine '_or_failed' was never
    awaited" when a stopped task's last call was dropped)."""

    __slots__ = ("_call",)

    def __init__(self, call: "Callable[[], Awaitable[_T]]") -> None:
        """Keep the call; make nothing yet."""
        self._call = call

    def __await__(self) -> "Generator[object, None, _T]":
        """Make the call's coroutine now and await it."""
        return self._call().__await__()


def _attempt(call: "Callable[[], Awaitable[_T]]") -> "_OnAwait[_T | _Failed]":
    """One broker call for ``Await``, made when it is awaited, whose lost connection answers ``_Failed``."""
    return _OnAwait(lambda: _or_failed(call()))


def _client(url: str, repeats: int, timeout_seconds: float, *, calls_end: bool) -> "Redis":
    """Make an asyncio client for ``url``: text replies, TCP keep-alive, a connection that must be made within
    ``timeout_seconds``, and a failed call repeated ``repeats`` times at once (never after a wait — the library's
    timed retries are not used). ``calls_end`` = every call must also be answered within ``timeout_seconds`` (the
    sending client: a server that keeps the connection but does not answer, or a network that went silent, is
    unreachable after that time). The subscriptions' client sets no limit on a call: its waits are held by the
    silence of the subscription (``_next_message``)."""
    try:
        from redis.asyncio import Redis
        from redis.asyncio.retry import Retry
        from redis.backoff import NoBackoff
    except ImportError as error:
        raise ImportError(
            "redis_notice_handler needs the Redis client: install the extra 'doeff-events[redis]'"
        ) from error
    return Redis.from_url(
        url,
        decode_responses=True,
        socket_keepalive=True,
        socket_connect_timeout=timeout_seconds,
        socket_timeout=timeout_seconds if calls_end else None,
        retry=Retry(NoBackoff(), repeats),
    )


@do
def _subscribed(
    receiving: "Redis", effect: SubscribeChannels, readers: KeptReaders[_KeptReader], timeout_seconds: float
) -> "EffectGenerator[_Listening | _Failed]":
    """Make one subscription: ``SUBSCRIBE`` its Pub/Sub channels (when it has any), and for its kept channels take
    a reader state (``KeptReaders.attach`` — a closed subscription's of the same name, or a fresh one) and set its
    positions at the streams' ends where it has none yet. A subscription that cannot be made gives the state back."""
    subscription = ChannelSubscription(effect.channels, effect.kept, effect.reader)
    name = effect.reader
    reader = readers.attach(name) if name is not None else None
    made = yield _reading(receiving, effect, subscription, reader, timeout_seconds)
    if isinstance(made, _Failed):
        if name is not None and reader is not None:
            readers.returned(name, reader)
        return made
    if reader is not None:
        readers.held(subscription, reader)
    return made


@do
def _reading(
    receiving: "Redis",
    effect: SubscribeChannels,
    subscription: ChannelSubscription,
    reader: _KeptReader | None,
    timeout_seconds: float,
) -> "EffectGenerator[_Listening | _Failed]":
    """The server's part of a subscription: the kept streams' ends for a reader that has no position yet, then
    ``SUBSCRIBE`` of every channel — the kept ones too, so a notice a sender that has not switched to the kept
    channel yet announces with ``PUBLISH`` still reaches the reader (without a receipt). Each call must end within
    ``timeout_seconds``."""
    if reader is not None:
        fresh = tuple(channel for channel in effect.kept if channel not in reader.positions)
        if fresh:
            ends = yield Await(
                _attempt(lambda: _within(timeout_seconds, "XREVRANGE", _kept_positions(receiving, fresh)))
            )
            if isinstance(ends, _Failed):
                return ends
            reader.positions = {**ends, **reader.positions}
    pubsub = yield Await(_attempt(partial(_subscribe, receiving, ChannelSubscription(effect.channels), timeout_seconds)))
    if isinstance(pubsub, _Failed):
        return pubsub
    return _Listening(subscription, pubsub, reader)


@do
def _next_of(
    receiving: "Redis", known: _Listening, silence_seconds: float, redeliver_seconds: float
) -> "EffectGenerator[Announcement | _Failed]":
    """The answer of one ``NextAnnouncement`` of ``known``: what the last read took first, then what the reads in
    flight already hold — both without an ``Await`` (the module's notes on one read and on the hand-out at the next
    wait) — and only then the next read."""
    taken = known.handed_from_taken()
    if taken is not None:
        return taken
    held = known.held_now()
    if held:
        return known.took(held)
    if known.reader is not None:
        read = yield Await(_attempt(partial(_next_with_kept, receiving, known, silence_seconds, redeliver_seconds)))
    elif known.pubsub is not None:
        read = yield Await(_attempt(partial(_next_alone, known, silence_seconds)))
    else:
        raise LookupError(f"{known.subscription!r} reads no channel")
    return read if isinstance(read, _Failed) else known.took(read)


_KeepKey = tuple[str, str, str, str]


def _keep_of(effect: "KeepSending | ReleaseSending | LeaveHandover") -> _KeepKey:
    """The ``(channel, source, holder, token)`` whose keeps an effect counts."""
    return (effect.channel, effect.source, effect.holder, effect.token)


@final
class _Keeps:
    """The kept holds of this handler's process (``KeepSending``), counted per ``(channel, source, holder, token)``:
    the wrappers of one process that send as one source share one hold and one renewal."""

    __slots__ = ("_mut_kept",)

    def __init__(self) -> None:
        """Start with no hold kept."""
        self._mut_kept: dict[_KeepKey, _Keeping] = {}

    def kept(self, effect: KeepSending) -> _Keeping | None:
        """Count one keep: the new hold to write and renew at the first keep (``None`` for a further one — its hold
        is written already; an earlier start it names is written at the next renewal)."""
        key = _keep_of(effect)
        known = self._mut_kept.get(key)
        if known is not None:
            known.count += 1
            earliest = _earliest_start(known.hold.started_ms, effect.started_ms)
            known.hold = replace(known.hold, started_ms=earliest)
            return None
        keeping = _Keeping(
            HoldSending(effect.channel, effect.source, effect.token, SENDING_HOLD_SECONDS, effect.holder, effect.started_ms)
        )
        self._mut_kept = {**self._mut_kept, key: keeping}
        return keeping

    def released(self, key: _KeepKey) -> _Keeping | None:
        """Count one release: the hold that ends now (its renewal stopped) at the last keep, ``None`` before it or
        for a hold this handler does not keep."""
        known = self._mut_kept.get(key)
        if known is None:
            return None
        known.count -= 1
        if known.count > 0:
            return None
        self._mut_kept = {other: keeping for other, keeping in self._mut_kept.items() if other != key}
        known.stop()
        return known

    def stop_all(self) -> None:
        """Stop every renewal (the body ended: its holds run out on the server by themselves)."""
        kept, self._mut_kept = self._mut_kept, {}
        for keeping in kept.values():
            keeping.stop()


def _earliest_start(one: int, other: int) -> int:
    """The earlier of two starts, where 0 (unknown) gives way to a known one."""
    return min(one, other) if one and other else one or other


def _broker_handler(
    sending: "Redis",
    receiving: "Redis",
    keeps: "_Keeps",
    timeout_seconds: float,
    silence_seconds: float,
    redeliver_seconds: float,
    handover_seconds: float,
    handover_holder: str = "",
) -> "ProgramHandler":
    """The handler that answers the lower-layer effects: ``Announce`` from ``sending``, subscriptions from
    ``receiving`` made and closed within ``timeout_seconds`` and whose connections count as lost after
    ``silence_seconds`` without an answer (see the module's notes on the two clients and on a half-open
    connection), kept channels' notices handed out again after ``redeliver_seconds`` without an
    acknowledgement, and the words of clean ends kept ``handover_seconds``,
    under ``handover_holder`` when an effect names no holder of its own."""
    listening: tuple[_Listening, ...] = ()
    readers: KeptReaders[_KeptReader] = KeptReaders(_KeptReader)

    @do
    def handler(effect: RedisNoticeAnswer, k: K) -> "EffectGenerator[object]":
        """Answer one broker operation with one awaited call; ``BrokerUnreachable`` when the server is not there."""
        nonlocal listening
        answer: object = None
        match effect:
            case Announce(kept=True):
                answer = yield Await(_attempt(partial(_announce_kept, sending, effect)))
            case Announce():
                answer = yield Await(_attempt(partial(_announce, sending, effect)))
            case ProbeBroker():
                answer = yield Await(_attempt(partial(_reached, sending)))
            case LeaveHandover():
                leaving = _held(effect, handover_holder)
                # The token's hold ends with the word only at the last keep of this process (a keep that is not
                # the last one is released here, and the hold goes on for the other wrappers).
                last = keeps.released(_keep_of(leaving)) if leaving.token else None
                leaving = replace(leaving, token=leaving.token if last is not None else "")
                answer = yield Await(_attempt(partial(_handover_left, sending, leaving, handover_seconds)))
                if last is not None and last.failure is not None:
                    raise last.failure
            case TakeHandover():
                answer = yield Await(_attempt(partial(_handover_taken, sending, _held(effect, handover_holder))))
            case HoldSending():
                answer = yield Await(_attempt(partial(_sending_held, sending, _held(effect, handover_holder))))
            case KeepSending():
                keeping = keeps.kept(_held(effect, handover_holder))
                if keeping is not None:
                    answer = yield Await(_attempt(partial(_kept, sending, keeping)))
            case ReleaseSending():
                releasing = _held(effect, handover_holder)
                last = keeps.released(_keep_of(releasing))
                if last is not None:
                    yield Await(_attempt(partial(_sending_released, sending, releasing)))
                    if last.failure is not None:
                        raise last.failure
            case AwaitHandover():
                awaiting = _held(effect, handover_holder)
                answer = yield Await(
                    _attempt(partial(_handover_awaited, sending, receiving, awaiting, timeout_seconds))
                )
            case SubscribeChannels():
                made = yield _subscribed(receiving, effect, readers, timeout_seconds)
                if isinstance(made, _Failed):
                    answer = made
                else:
                    listening = (*listening, made)
                    answer = made.subscription
            case NextAnnouncement(subscription=wanted):
                known = next((entry for entry in listening if entry.subscription is wanted), None)
                if known is None:
                    raise LookupError(f"{wanted!r} was not made by this handler, or was closed")
                answer = yield _next_of(receiving, known, silence_seconds, redeliver_seconds)
            case AckAnnouncement(subscription=acked, notice=notice):
                # Kept by the handler only: nothing is sent to the server.
                acking = readers.of(acked)
                if acking is not None:
                    acking.acknowledged(notice)
            case CloseSubscription(subscription=closing):
                closed = tuple(entry for entry in listening if entry.subscription is closing)
                listening = tuple(entry for entry in listening if entry.subscription is not closing)
                readers.detach(closing)
                for entry in closed:
                    entry.dropped()
                    # Its reads end before its connection goes back to the pool (``_subscription_closed``).
                    yield Await(_attempt(partial(_subscription_closed, entry, timeout_seconds)))
            case _:
                yield Pass(effect, k)
                return None
        if isinstance(answer, _Failed):
            answer = BrokerUnreachable(answer.detail)
        return (yield Resume(k, answer))

    return _program_handler(handler)


async def _close(sending: "Redis", receiving: "Redis") -> None:
    """Close both clients' connections; a server that is already gone does not make the close fail."""
    await _or_failed(sending.aclose())
    await _or_failed(receiving.aclose())


@do
def _run(
    url: str,
    timeout_seconds: float,
    silence_seconds: float,
    redeliver_seconds: float,
    handover_seconds: float,
    handover_holder: str,
    body: "Program[_T]",
) -> "EffectGenerator[_T]":
    """Make the clients, run the body under the handler, and close the clients when the body ends."""
    sending = _client(url, 1, timeout_seconds, calls_end=True)
    receiving = _client(url, 0, timeout_seconds, calls_end=False)
    keeps = _Keeps()
    # The close runs on an exception and on the normal end, not in ``finally``: yielding inside the GeneratorExit
    # of a discarded process is an error (the same reason as doeff-records' sources).
    try:
        answer = yield _broker_handler(
            sending, receiving, keeps, timeout_seconds, silence_seconds, redeliver_seconds, handover_seconds, handover_holder
        )(body)
    except Exception:
        keeps.stop_all()
        yield Await(_OnAwait(partial(_close, sending, receiving)))
        raise
    keeps.stop_all()
    yield Await(_OnAwait(partial(_close, sending, receiving)))
    return answer


# Bare Program (Program[Any, Any]): a partial cannot carry the body's result type to its call; the factory's ProgramHandler does.
class _BodyWrapper(partial["Program"]):
    """A function that wraps a body, marked so that Hy's ``with-handlers`` applies it to the body as it is."""

    _doeff_is_handler_fn = True


def redis_notice_handler(
    url: str,
    timeout_seconds: float,
    silence_seconds: float = SUBSCRIPTION_SILENCE_SECONDS,
    redeliver_seconds: float = KEPT_REDELIVERY_SECONDS,
    handover_seconds: float = HANDOVER_SECONDS,
    handover_holder: str = "",
) -> "ProgramHandler":
    """Build the handler that answers the lower-layer notice effects from the Redis server at ``url``
    (for example ``redis://agora-events:6379/0``). ``timeout_seconds`` = how long a connection may take to be made,
    a send (``Announce``, ``ProbeBroker``) may take to be answered, and a subscription may take to be made (the
    handshake, ``SUBSCRIBE`` and its confirmation) or closed before it counts as unreachable — so a server that
    stops answering, or a network that goes silent, never holds a sender or a subscriber. No
    default: the composition names it. ``silence_seconds`` = how long a subscription's connection may answer
    nothing (no notice, no answer to ``PING``) before it counts as lost — so a half-open connection is told as
    ``BrokerUnreachable`` within it. The default ``SUBSCRIPTION_SILENCE_SECONDS`` (7 s) is
    the target of agora's read replica keeper. ``redeliver_seconds`` = how long a kept channel's notice handed to
    its reader waits for the acknowledgement before it is handed out again (default ``KEPT_REDELIVERY_SECONDS``).
    ``handover_seconds`` = how long the server keeps the words of clean ends after the last one was left
    (``LeaveHandover`` — default ``HANDOVER_SECONDS``). ``handover_holder`` = the holder the words of clean ends
    of this process are left and taken under when the effect names none (``LeaveHandover.holder`` — "" = none): the
    composition of a process names what it is (its job), so processes that send as one source but stop and start
    apart do not take each other's words, without every wrapper naming it."""
    if not isinstance(url, str) or not url:
        raise ValueError("redis_notice_handler: url must be a non-empty string")
    if not isinstance(handover_holder, str):
        raise TypeError(f"redis_notice_handler: handover_holder must be a string, got {handover_holder!r}")
    for name, seconds in (
        ("timeout_seconds", timeout_seconds),
        ("silence_seconds", silence_seconds),
        ("redeliver_seconds", redeliver_seconds),
        ("handover_seconds", handover_seconds),
    ):
        if isinstance(seconds, bool) or not isinstance(seconds, int | float) or seconds <= 0:
            raise ValueError(f"redis_notice_handler: {name} must be a number > 0, got {seconds!r}")
    return _BodyWrapper(
        _run,
        url,
        float(timeout_seconds),
        float(silence_seconds),
        float(redeliver_seconds),
        float(handover_seconds),
        handover_holder,
    )


# The declaration doeff-effect-analyzer reads for the factory (it cannot read the handler made inside it): it answers
# ``REDIS_NOTICE_ANSWERS`` and performs ``REDIS_NOTICE_EFFECTS``, so a user's closure check needs no copy of either.
# ``tests/test_redis_notices_closure.py`` checks both against what ``_broker_handler`` and ``_run`` really do.
redis_notice_handler.__doeff_handles__ = REDIS_NOTICE_ANSWERS
redis_notice_handler.__doeff_effects__ = REDIS_NOTICE_EFFECTS


def broker_back_by_retry(retry_seconds: float) -> "ProgramHandler":
    """Build the handler that answers ``AwaitBrokerBack`` for a broker that cannot tell its own return (Redis):
    try ``ProbeBroker`` (a connection only, no data), and while it fails, wait ``retry_seconds`` and try again
    (the decision of 2026-10-07, ADR-DOE-EVENTS-002 R6). Answers once a try succeeds.

    Placed between ``redis_notice_handler`` (outside — it answers ``ProbeBroker``) and ``notice_events_handler``
    (inside — it asks ``AwaitBrokerBack`` only while a channel holds a gap or a subscription lost its broker), so
    nothing is tried while nobody waits. ``retry_seconds`` has no default: the composition names it.
    """
    if isinstance(retry_seconds, bool) or not isinstance(retry_seconds, int | float) or retry_seconds <= 0:
        raise ValueError(f"broker_back_by_retry: retry_seconds must be a number > 0, got {retry_seconds!r}")

    # When this handler last answered (``None`` = never). A connection that works does not mean sends work: when
    # the broker is asked about again within the interval after an answer, the interval is waited out first, so a
    # broker that takes the PING but refuses the sends is not asked about without a pause.
    last_answer: datetime | None = None

    @do
    def handler(effect: AwaitBrokerBack, k: K) -> "EffectGenerator[object]":
        """Try the connection until it can be made (after the rest of the interval, when asked again soon)."""
        nonlocal last_answer
        now: datetime = yield GetTime()
        if last_answer is not None and (now - last_answer).total_seconds() < retry_seconds:
            yield Delay(retry_seconds - (now - last_answer).total_seconds())
        # Retried on a timer because a broker that is down sends nothing: nothing else can tell its return.
        while isinstance((yield ProbeBroker()), BrokerUnreachable):
            yield Delay(retry_seconds)
        last_answer = yield GetTime()
        return (yield Resume(k, None))

    return _program_handler(handler)


# The declaration doeff-effect-analyzer reads for the factory (the handler is made inside it and is selected by its
# annotation, with no clause to read); ``tests/test_redis_notices_closure.py`` checks it against the handler.
broker_back_by_retry.__doeff_handles__ = BROKER_BACK_ANSWERS
broker_back_by_retry.__doeff_effects__ = BROKER_BACK_EFFECTS
