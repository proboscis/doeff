"""Effects of a notice broker: events that reach other processes at once and are not stored.

The lower layer is the broker's own operations, answered by ``memory_notice_handler`` (one process — the
emulated environment and tests) or ``redis_notice_handler`` (Redis Pub/Sub):

- ``Announce`` — send a notice to whoever is subscribed to a channel right now; answers how many received it.
- ``SubscribeChannels`` / ``NextAnnouncement`` / ``CloseSubscription`` — receive notices.
- ``AwaitBrokerBack`` — the question "has the broker come back", answered by whoever can know it (the in-memory
  handler answers it itself; for Redis, ``broker_back_by_retry`` answers it with ``ProbeBroker``).
- ``ProbeBroker`` — try whether the broker can be reached right now (a connection only, no data).

Every operation that talks to the broker answers ``BrokerUnreachable`` instead of raising when the broker cannot
be reached.

A notice reaches the subscribers that are connected when it is announced, and nobody else, ever: nothing is kept
for a subscriber that subscribes later or is disconnected. A business program never uses these effects — it
keeps ``Publish`` / ``WaitForEvent``, and ``notice_events_handler`` translates.

A kept channel is the exception (a notice a reader never handled left a conversation's
input waiting until the reader's next start). ``Announce(kept=True)`` keeps the notice in the channel's log
(Redis Streams — ``XADD`` with a bounded length). A subscription that names a ``reader`` reads its kept channels
from that log: the handler keeps, for each open subscription, the position it read up to in each kept channel and
the notices it handed out that were not acknowledged (``AckAnnouncement``). A notice not acknowledged within the
handler's redelivery time is handed out again, and a later subscription of the same reader name (after a lost
connection, once the dead one is closed) goes on from where the closed one stopped. Two subscriptions of one name
open together each read every notice. A reader's first subscription in a handler starts at the
end of the log, like a Pub/Sub subscription: what was announced before it is caught up from the reader's records.
The position and the unacknowledged notices live in the handler (one process): a restarted process starts over.
"""

from dataclasses import dataclass
from typing import Final, final

from doeff import EffectBase

# How long a handler waits for the acknowledgement of a kept channel's notice before it hands the notice out again
# (the default of both handlers — the composition may name another). agora's target is a conversation's input taken
# into a turn within 5 s of being placed: 2 s leaves room for the reader's own work.
KEPT_REDELIVERY_SECONDS: Final = 2.0

# The wire name of the fixed notice that tells a channel's gap (its body is the sender's source name). Callers make
# and recognise it through the types — ``Announce.gap(channel, source)``, ``Announce.is_gap`` and
# ``Announcement.is_gap`` — so the name itself stays inside (ADR-DOE-API-001 R1·R2).
_GAP_NOTICE: Final = "doeff-events:gap"


def _named(value: str, what: str) -> None:
    """Refuse an empty or non-text name where the effect is made, not where the broker fails on it."""
    if not isinstance(value, str) or not value:
        raise ValueError(f"{what} must be a non-empty string, got {value!r}")


def _holder(value: str, what: str) -> None:
    """Refuse a holder that is not text ('' = no holder)."""
    if not isinstance(value, str):
        raise TypeError(f"{what} must be a string, got {value!r}")


@dataclass(frozen=True)
class BrokerUnreachable:
    """The answer of a broker operation while the broker cannot be reached: ``detail`` is the broker's (or the
    client library's) own words for why."""

    detail: str


@dataclass(frozen=True)
class Announcement:
    """One notice received on ``channel``: the wire name of its event (``name``) and the encoded text (``body``).
    ``receipt`` = the notice's id in a kept channel's log, which its reader acknowledges (``AckAnnouncement``);
    ``""`` for a notice of a Pub/Sub channel, which is never acknowledged."""

    channel: str
    name: str
    body: str
    receipt: str = ""

    @property
    def is_gap(self) -> bool:
        """Whether this is the fixed notice that tells the channel's gap (``body`` = the sender's source name), so a
        reader of raw notices can tell it apart without the wire name."""
        return self.name == _GAP_NOTICE


@final
class ChannelSubscription:
    """A subscription to channels, as ``SubscribeChannels`` answers it. Compared by identity; the handler that
    made it keeps what it needs to receive on it. ``kept`` = the channels among them read from their kept log as
    ``reader`` (``()`` and ``None`` for a Pub/Sub subscription)."""

    __slots__ = ("channels", "kept", "reader")

    def __init__(
        self, channels: tuple[str, ...], kept: tuple[str, ...] = (), reader: str | None = None
    ) -> None:
        """Name the channels the subscription listens to, and which of them it reads from their kept log."""
        self.channels: Final = channels
        self.kept: Final = kept
        self.reader: Final = reader

    def __repr__(self) -> str:
        """Show the channels in logs and test failures."""
        return f"ChannelSubscription({', '.join(self.channels)})"


@dataclass(frozen=True)
class Announce(EffectBase["int | BrokerUnreachable"]):
    """Send a notice to whoever is subscribed to ``channel`` right now (Redis ``PUBLISH``) and answer how many
    subscribers the broker handed it to. ``0`` is not an error: nobody is listening, and nobody will receive it.

    ``kept`` = the channel is a kept channel: the notice is added to the channel's log (Redis ``XADD``) instead, and
    the answer is ``1`` once the log holds it — every reader of the channel reads it, whenever it reads next."""

    channel: str
    name: str
    body: str
    kept: bool = False

    def __post_init__(self) -> None:
        _named(self.channel, "Announce.channel")
        _named(self.name, "Announce.name")

    @classmethod
    def gap(cls, channel: str, source: str, *, kept: bool = False) -> "Announce":
        """The notice that tells ``channel``'s gap, sent by ``source`` — what ``notice_events_handler`` announces for
        a marked channel, and what a test or an emulated world sends to make the receivers catch up."""
        return cls(channel, _GAP_NOTICE, source, kept=kept)

    @property
    def is_gap(self) -> bool:
        """Whether this sends the fixed notice that tells the channel's gap (made by ``Announce.gap``), so a fake
        broker can tell it apart without the wire name."""
        return self.name == _GAP_NOTICE


@dataclass(frozen=True)
class SubscribeChannels(EffectBase["ChannelSubscription | BrokerUnreachable"]):
    """Subscribe to ``channels`` (Redis ``SUBSCRIBE``). Answers once the broker confirmed the subscription: a
    notice announced after the answer reaches it.

    ``kept`` = the channels among ``channels`` that are kept channels: they are read from their log as ``reader``
    (required when ``kept`` is not empty). The handler goes on from where the reader's previous subscription
    stopped, and hands out again what the reader did not acknowledge (see the module's notes). A kept channel is
    heard over Pub/Sub too: a notice announced on it without ``kept`` (a sender that has not switched to the kept
    channel yet, while a system is redeclared) still reaches the subscription, without a receipt."""

    channels: tuple[str, ...]
    kept: tuple[str, ...] = ()
    reader: str | None = None

    def __post_init__(self) -> None:
        if not isinstance(self.channels, tuple) or not self.channels:
            raise ValueError(
                f"SubscribeChannels.channels must be a non-empty tuple of names, got {self.channels!r}"
            )
        for channel in self.channels:
            _named(channel, "SubscribeChannels.channels")
        if not isinstance(self.kept, tuple) or any(
            channel not in self.channels for channel in self.kept
        ):
            raise ValueError(
                f"SubscribeChannels.kept must be a tuple of channels it subscribes, got {self.kept!r}"
            )
        if self.kept:
            _named(self.reader, "SubscribeChannels.reader")
        elif self.reader is not None:
            raise ValueError(
                "SubscribeChannels.reader names who reads kept channels: it needs kept channels"
            )


@dataclass(frozen=True)
class NextAnnouncement(EffectBase["Announcement | BrokerUnreachable"]):
    """Wait for the next notice on ``subscription``. The wait has no time limit: it ends when a notice arrives,
    when the connection to the broker is lost (``BrokerUnreachable`` — the subscription is then dead and a new
    one must be made), or when the waiting task is cancelled."""

    subscription: ChannelSubscription


@dataclass(frozen=True)
class AckAnnouncement(EffectBase[None]):
    """Tell the handler that the reader of ``subscription`` has handled ``notice`` (a notice of a kept channel —
    ``notice.receipt`` is not empty): it is not handed out again. Kept by the handler only, never sent to the
    broker, so it never fails; acknowledging a notice twice, or one the handler no longer holds, changes nothing."""

    subscription: ChannelSubscription
    notice: Announcement

    def __post_init__(self) -> None:
        _named(self.notice.receipt, "AckAnnouncement.notice.receipt")


@dataclass(frozen=True)
class CloseSubscription(EffectBase[None]):
    """Give up ``subscription`` and what the handler keeps for it. Never fails: a broker that is already gone has
    nothing left to close."""

    subscription: ChannelSubscription


@dataclass(frozen=True)
class AwaitBrokerBack(EffectBase[None]):
    """Wait until the broker that answered ``BrokerUnreachable`` can be reached again.

    Answered by whoever can know it: ``memory_notice_handler`` answers when its broker is restored; for Redis,
    ``broker_back_by_retry`` (``handlers/redis_notices.py``) answers it by trying ``ProbeBroker`` at the interval
    the composition names. The answer must come when the broker is back, not at once: a source asks again after
    every failed retry.
    """


@dataclass(frozen=True)
class ProbeBroker(EffectBase["None | BrokerUnreachable"]):
    """Try whether the broker can be reached right now: only a connection, no data is read or written. Answers
    ``None`` when it can, ``BrokerUnreachable`` when it cannot. Asked only while somebody waits in
    ``AwaitBrokerBack``."""


@dataclass(frozen=True)
class LeaveHandover(EffectBase["None | BrokerUnreachable"]):
    """Leave word with the broker that a process sending as ``source`` ended with nothing unsent on ``channel``: its
    body returned and no gap was left marked. The broker counts the words per ``(channel, source)``; the Redis handler
    forgets them ``handover_seconds`` (default ``HANDOVER_SECONDS``) after the last one was left, so a word nobody took
    (a process that does not start again) does not stand for a later stop (the in-memory handler keeps them).

    Asked by ``notice_events_handler`` when a wrapped body whose routes hand their start channels over
    (``MarkGap.hand_over``) ends normally — once per such start channel. The answer is ``None``, or
    ``BrokerUnreachable`` (then nothing is left, and the next start tells its gap as before)."""

    channel: str
    source: str
    # Who among the processes sending as ``source`` left it (``notice_events_handler``'s ``hand_over_holder``): words are
    # counted per ``(channel, source, holder)``, so only a start naming the same holder takes them. "" = no holder.
    holder: str = ""
    # The process that leaves it (``KeepSending.token``): its hold on the channel ends in the same step as the word is
    # left, so a start waiting behind it (``AwaitHandover``) goes on at once. "" = no hold is ended.
    token: str = ""

    def __post_init__(self) -> None:
        _named(self.channel, "LeaveHandover.channel")
        _named(self.source, "LeaveHandover.source")
        _holder(self.holder, "LeaveHandover.holder")
        _holder(self.token, "LeaveHandover.token")


@dataclass(frozen=True)
class TakeHandover(EffectBase["bool | BrokerUnreachable"]):
    """Take one word a previous process sending as ``source`` left on ``channel`` (``LeaveHandover``): ``True`` when
    one was there and is taken now, ``False`` when none was (or every one was taken, or forgotten).

    Asked by ``notice_events_handler`` when a wrapped body starts, once per start channel handed over: a start
    channel whose word is taken tells no start gap — the process before it ended with nothing unsent there. The
    words are counted, not named: processes that share the source and the holder take each other's words, and as many starts skip
    the gap as clean ends left words, so every start beyond them tells its gap. ``BrokerUnreachable`` is answered
    as ``False`` would be."""

    channel: str
    source: str
    # The holder whose words are taken (``LeaveHandover.holder``) — "" = the words left with no holder.
    holder: str = ""

    def __post_init__(self) -> None:
        _named(self.channel, "TakeHandover.channel")
        _named(self.source, "TakeHandover.source")
        _holder(self.holder, "TakeHandover.holder")


@dataclass(frozen=True)
class HoldSending(EffectBase["bool | BrokerUnreachable"]):
    """Tell the broker that the process ``token`` sends as ``source`` on ``channel`` for ``seconds`` more, and ask
    whether another process (another token under the same ``(channel, source, holder)``) that started no later than
    this one (``started_ms``) still says so: ``True`` when one does. A process that started after this one is not
    counted — so with three processes beside each other (one draining, one waiting for its clean end, one started
    after both), each start waits only for the processes before it and takes the words of clean ends in the order of
    the starts: the newest one cannot take the word the one before it waits for. A hold the process does not renew is forgotten ``seconds`` after it was told, so a process that dies
    stops holding by itself; a process that ends cleanly leaves its word (``LeaveHandover``) before its hold runs out.

    Asked by ``notice_events_handler`` while a start that found no word of a clean end waits for one
    (``MarkGap.hand_over_wait``): the wrapper renews its own hold all along its body, and a start whose wait ran
    out keeps waiting while the process before it still holds — a host that drains its work beside its successor
    longer than the wait has not ended yet, so there is nothing it ended holding to tell. ``BrokerUnreachable`` is
    answered as ``False`` would be."""

    channel: str
    source: str
    # The process that holds — one token per process, shared by the wrappers in it that send as the same source.
    token: str
    seconds: float
    # The holder of the words of clean ends (``LeaveHandover.holder``) — "" = none.
    holder: str = ""
    # When the holding process started sending (ms since the epoch): holds of processes that started later are not
    # counted. 0 = unknown — counted against every hold, and every hold is counted against it.
    started_ms: int = 0

    def __post_init__(self) -> None:
        _named(self.channel, "HoldSending.channel")
        _named(self.source, "HoldSending.source")
        _named(self.token, "HoldSending.token")
        _holder(self.holder, "HoldSending.holder")
        if not self.seconds > 0:
            raise ValueError(f"HoldSending.seconds must be positive: {self.seconds!r}")
        if isinstance(self.started_ms, bool) or not isinstance(self.started_ms, int) or self.started_ms < 0:
            raise ValueError(f"HoldSending.started_ms must be a non-negative int: {self.started_ms!r}")


def _started(value: int, what: str) -> None:
    """Refuse a start that is not a non-negative int of ms since the epoch (0 = unknown)."""
    if isinstance(value, bool) or not isinstance(value, int) or value < 0:
        raise ValueError(f"{what} must be a non-negative int: {value!r}")


@dataclass(frozen=True)
class KeepSending(EffectBase["None | BrokerUnreachable"]):
    """Tell the broker that the process ``token`` sends as ``source`` on ``channel`` from now until it says
    ``ReleaseSending`` (or leaves its word with ``LeaveHandover(token=...)``): what ``HoldSending`` tells for a number
    of seconds, kept by the broker for as long as the process lives instead of renewed by the caller.

    Keeps of one process are counted per ``(channel, source, holder, token)``: the wrappers of one process that send
    as the same source share one hold, which ends when the last of them releases it. The in-memory broker keeps the
    hold until then (it lives in the process itself); the Redis handler keeps a hold of ``SENDING_HOLD_SECONDS`` on the
    server and writes it again every ``SENDING_RENEW_SECONDS`` while it is kept — one renewal per hold of the process,
    write only — so a process that dies stops holding ``SENDING_HOLD_SECONDS`` later (ADR-DOE-EVENTS-002 R9).

    Asked by ``notice_events_handler`` when a body whose start waits for a word of a clean end
    (``MarkGap.hand_over_wait``) starts: a successor that starts meanwhile waits for this process to end instead of
    telling a gap. ``BrokerUnreachable`` = the hold is not on the server now (the Redis handler writes it at its next
    renewal; nothing is waited for here)."""

    channel: str
    source: str
    token: str
    holder: str = ""
    # When the holding process started sending (ms since the epoch — ``HoldSending.started_ms``); 0 = unknown.
    started_ms: int = 0

    def __post_init__(self) -> None:
        _named(self.channel, "KeepSending.channel")
        _named(self.source, "KeepSending.source")
        _named(self.token, "KeepSending.token")
        _holder(self.holder, "KeepSending.holder")
        _started(self.started_ms, "KeepSending.started_ms")


@dataclass(frozen=True)
class ReleaseSending(EffectBase[None]):
    """End one ``KeepSending`` of the process ``token`` (the last one ends the hold, and the starts waiting behind it
    in ``AwaitHandover`` look again). Never fails: a hold the broker cannot be told about runs out by itself."""

    channel: str
    source: str
    token: str
    holder: str = ""

    def __post_init__(self) -> None:
        _named(self.channel, "ReleaseSending.channel")
        _named(self.source, "ReleaseSending.source")
        _named(self.token, "ReleaseSending.token")
        _holder(self.holder, "ReleaseSending.holder")


@dataclass(frozen=True)
class HandoverStillHeld:
    """The answer of ``AwaitHandover`` whose wait ran out while a process that started no later still holds the
    channel (``KeepSending`` / ``HoldSending``): it has not ended yet, so there is no word to wait for in vain and no
    gap to tell yet — the caller says so and waits again with ``past_held=True``."""


@dataclass(frozen=True)
class AwaitHandover(EffectBase["bool | HandoverStillHeld | BrokerUnreachable"]):
    """Wait, in the broker, for one word of a clean end on ``channel`` (``LeaveHandover``) and take it — what a start
    that found none does while the process before it may still be ending beside it.

    The word is taken only while no other process (another ``token`` under the same ``(channel, source, holder)``)
    that started no later than ``started_ms`` holds the channel: the words go to the starts in the order they started.
    Answers ``True`` once a word is taken; ``False`` once ``seconds`` passed and no such process holds and no word is
    there; ``HandoverStillHeld`` when ``seconds`` passed while such a process still holds (``past_held=False``) — with
    ``past_held=True`` the wait goes on past ``seconds`` until that process leaves its word (``True``) or its hold
    ends without one (``False``); ``BrokerUnreachable`` when the broker cannot be reached.

    The broker answers when what decides it changes — a word left, a hold released, a hold that runs out, the end of
    ``seconds`` — and at no other time: nothing is asked again on an interval (ADR-DOE-EVENTS-002 R3)."""

    channel: str
    source: str
    token: str
    seconds: float
    holder: str = ""
    started_ms: int = 0
    past_held: bool = False

    def __post_init__(self) -> None:
        _named(self.channel, "AwaitHandover.channel")
        _named(self.source, "AwaitHandover.source")
        _named(self.token, "AwaitHandover.token")
        _holder(self.holder, "AwaitHandover.holder")
        _started(self.started_ms, "AwaitHandover.started_ms")
        if isinstance(self.seconds, bool) or not isinstance(self.seconds, int | float) or self.seconds < 0:
            raise ValueError(f"AwaitHandover.seconds must be a number >= 0: {self.seconds!r}")


# How long one hold of a sending process lasts (``HoldSending`` and the Redis handler's hold of ``KeepSending``), and
# how often the Redis handler writes a kept hold again: a process that dies is taken for ended within the first, and
# a renewal can be missed once without the hold running out.
SENDING_HOLD_SECONDS: Final = 30.0
SENDING_RENEW_SECONDS: Final = 10.0


# How long the broker keeps the words of clean ends (``LeaveHandover``) after the last one was left — the default of
# the Redis handler. A process that ended cleanly for a deploy is started again within seconds (a few seconds from the
# end to the next start, measured on a deployment that restarts about twenty processes at once); a word older than
# this stands for nothing.
HANDOVER_SECONDS: Final = 120.0


@dataclass(frozen=True)
class BrokerPatience:
    """How long a notice source waits for an unreachable broker before it fails — the answer of
    ``ReadBrokerPatience``. ``seconds`` is counted from the first failure; ``0`` = it does not wait (it fails at the
    first outage). The composition chooses it in one place: this package has no default."""

    seconds: float

    def __post_init__(self) -> None:
        if (
            isinstance(self.seconds, bool)
            or not isinstance(self.seconds, int | float)
            or self.seconds < 0
        ):
            raise ValueError(f"BrokerPatience.seconds must be a number >= 0, got {self.seconds!r}")


@dataclass(frozen=True)
class ReadBrokerPatience(EffectBase["BrokerPatience"]):
    """Ask how long a notice source waits for an unreachable broker (answers ``BrokerPatience``).

    The source of ``notice_events_handler`` asks it when an outage begins (once per outage — like doeff-records'
    sources ask ``ReadSourcePatience``), so a composition that placed no answer falls at its first outage, naming this
    effect. A wrapper that only sends never asks it: nothing it waits for has a deadline. The answer comes from
    ``broker_patience_handler`` placed outside the wrapper (no default answer). It is its own question, not
    ``Ask`` (a reader of settings inside the composition could take it) and not a question of another package (the
    composition answers it from the same value as its other stores' patience)."""
