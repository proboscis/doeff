"""How the notices of one wrapped body leave for the broker (ADR-DOE-EVENTS-002 R5 / R7).

Two promises are kept here, whichever tasks of the body publish. At most ``places.limit`` notices are on their way at
a time. While a channel has a gap not told yet, no send of that channel begins before the gap is told.

Locks are taken in one order: a channel's exit, then a place. Nobody holding a place waits for an exit, and nobody
holds two exits, so the sends cannot wait for each other in a ring.

An event whose miss is not kept has nothing to do with the gaps: its send takes a place of ``NoticeSends.places`` only.
"""

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, final

from doeff_core_effects import shielded

from doeff import Program, do
from doeff_events._effects.events import (
    GapAnswer,
    NoticeGapMarked,
    NoticeGapTold,
    NoticeSent,
    PublishAnswer,
)
from doeff_events._effects.notices import Announce, AwaitBrokerBack, BrokerUnreachable
from doeff_events._handlers._claimed_tasks import (
    KeptHandle,
    OneHeldTask,
    let_begin,
    notice_site,
    spawn_held,
)
from doeff_events._handlers._send_gate import SendGate, through
from doeff_events._handlers._stopped_tasks import FirstFailure, stop_tasks

if TYPE_CHECKING:
    from doeff import EffectGenerator


def _one_at_a_time() -> SendGate:
    """The exit of a channel's gap."""
    return SendGate(1)


@final
@dataclass(frozen=True, slots=True)
class _Untold:
    """What the next gap notice of a channel tells."""

    # How many times the channel was marked since the last gap told there (0 = nothing left to tell).
    marks: int = 0
    # Whether it is a kept channel: its gap notice goes to the channel's log too.
    kept: bool = False


@final
@dataclass(eq=False, slots=True)
class _ChannelGap:
    """The gap of one channel that is not told yet or is being told."""

    # Whoever tells the gap is inside, so it is told by one at a time.
    exit: SendGate = field(default_factory=_one_at_a_time, init=False)
    _mut_untold: _Untold = field(default=_Untold(), init=False)

    def untold(self) -> _Untold:
        """What is left to tell."""
        return self._mut_untold

    def mark(self, kept: bool) -> None:
        """Count one more miss to tell (``kept`` = the channel is a kept channel)."""
        self._mut_untold = _Untold(self._mut_untold.marks + 1, self._mut_untold.kept or kept)

    def told(self, notice: _Untold) -> None:
        """Take off the marks that ``notice`` told (the ones made while it was on its way stay)."""
        self._mut_untold = _Untold(self._mut_untold.marks - notice.marks, self._mut_untold.kept)


@final
@dataclass(eq=False, slots=True)
class MarkedGaps:
    """The channels with a gap not told yet, first-marked order (a channel with nothing to tell is not kept)."""

    _mut_channels: dict[str, _ChannelGap] = field(default_factory=dict, init=False)

    def mark(self, channel: str, kept: bool) -> None:
        """Mark ``channel`` as having a gap (the entries are bounded by the channels). ``kept`` = it is a kept
        channel. A mark made while a gap notice of the channel is on its way is counted apart: that notice may reach
        the readers before what this mark is about, so it does not tell it."""
        gap = self._mut_channels.get(channel)
        if gap is None:
            gap = _ChannelGap()
            self._mut_channels = {**self._mut_channels, channel: gap}
        gap.mark(kept)

    def is_any(self) -> bool:
        """Whether a channel has a gap that is not told yet or is being told."""
        return bool(self._mut_channels)

    def gap_of(self, channel: str) -> _ChannelGap | None:
        """What is kept of ``channel`` (``None`` = nothing: it has no gap)."""
        return self._mut_channels.get(channel)

    def is_marked(self, channel: str) -> bool:
        """Whether ``channel`` has a gap not told yet (one on its way counts as not told)."""
        gap = self._mut_channels.get(channel)
        return gap is not None and gap.untold().marks > 0

    def marked(self) -> tuple[str, ...]:
        """The channels with a gap not told yet, first-marked order."""
        return tuple(channel for channel, gap in self._mut_channels.items() if gap.untold().marks > 0)

    def is_untended(self, channel: str) -> bool:
        """Whether ``channel`` has a gap not told yet that nobody is telling."""
        gap = self._mut_channels.get(channel)
        return gap is not None and gap.untold().marks > 0 and gap.exit.is_idle()

    def settle(self, channel: str, gap: _ChannelGap) -> None:
        """Forget ``channel`` once nothing is left to tell there and nobody is in or before its exit."""
        if gap.untold().marks == 0 and gap.exit.is_idle() and self._mut_channels.get(channel) is gap:
            self._mut_channels = {name: kept for name, kept in self._mut_channels.items() if name != channel}


@final
@dataclass(frozen=True, eq=False, slots=True)
class NoticeSends:
    """The sends of one wrapped body: what its tasks share so that their notices keep the promises of this module."""

    # Who tells a gap (``Announce.gap``).
    source: str
    # The places of the notices on their way to the broker.
    places: SendGate
    gaps: MarkedGaps = field(default_factory=MarkedGaps, init=False)
    # The one task that waits for the broker's return while a gap is marked (the body's end stops it).
    return_wait: OneHeldTask = field(default_factory=OneHeldTask, init=False)
    # The error a stopped wait for the return had ended with (raised when the body ends).
    failure: FirstFailure = field(default_factory=FirstFailure, init=False)


@do
def sent_or_marked(
    sends: NoticeSends, channel: str, kept: bool, announcing: "Program[int | BrokerUnreachable]"
) -> "EffectGenerator[PublishAnswer]":
    """Send one event whose miss is a gap of ``channel``, answering ``NoticeSent`` or ``NoticeGapMarked``. It leaves at
    once beside the other sends while ``channel`` has no gap, after the gap while it has one. ``kept`` = ``channel`` is
    a kept channel."""
    answer: PublishAnswer | None = None
    while answer is None:
        refused = (yield _way_cleared(sends, channel)) if sends.gaps.is_any() else None
        if refused is None:
            answer = yield through(sends.places, _sent_unless_marked(sends, channel, kept, announcing))
        else:
            sends.gaps.mark(channel, kept)
            answer = NoticeGapMarked(channel=channel, detail=refused.detail)
    if isinstance(answer, NoticeGapMarked):
        yield _return_awaited(sends)
    return answer


@do
def _sent_unless_marked(
    sends: NoticeSends, channel: str, kept: bool, announcing: "Program[int | BrokerUnreachable]"
) -> "EffectGenerator[PublishAnswer | None]":
    """Send one event from the place its caller holds, or answer ``None`` with nothing sent when ``channel`` was marked
    while the caller queued for the place. A refused send marks ``channel`` before its place is handed on, so no send of
    a channel begins between its first miss and its gap."""
    if sends.gaps.is_marked(channel):
        return None
    receivers = yield announcing
    if isinstance(receivers, BrokerUnreachable):
        sends.gaps.mark(channel, kept)
        return NoticeGapMarked(channel=channel, detail=receivers.detail)
    return NoticeSent(receivers)


@do
def gap_told_now(sends: NoticeSends, channel: str, kept: bool) -> "EffectGenerator[GapAnswer]":
    """Tell a new gap of ``channel``, answering ``NoticeGapTold`` or ``NoticeGapMarked``. What the broker cannot take
    stays marked for its return or the next send."""
    sends.gaps.mark(channel, kept)
    refused = yield _way_cleared(sends, channel)
    if refused is None:
        return NoticeGapTold(channel=channel)
    yield _return_awaited(sends)
    return NoticeGapMarked(channel=channel, detail=refused.detail)


@do
def marked_gaps_told(sends: NoticeSends) -> "EffectGenerator[None]":
    """Tell every marked gap, leaving what the broker refuses to a task that waits for its return (one that waits
    already tells every mark)."""
    refused = yield gaps_told(sends)
    if refused is not None:
        yield _return_awaited(sends)


@do
def gaps_told(sends: NoticeSends) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell every marked gap, oldest first. Answers ``None`` when all were told, or the broker's refusal (the rest
    stay marked)."""
    for channel in sends.gaps.marked():
        refused: BrokerUnreachable | None = yield _gap_told(sends, channel)
        if refused is not None:
            return refused
    return None


@do
def _way_cleared(sends: NoticeSends, channel: str) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell the gaps a send on ``channel`` comes after, answering the broker's refusal or ``None``. The gap of
    ``channel`` is told last, behind whoever is telling it. Once no gap is left, nobody needs to wait for the broker's
    return any more."""
    refused: BrokerUnreachable | None = yield _untended_gaps_told(sends, channel)
    if refused is None:
        refused = yield _gap_told(sends, channel)
    if refused is None and not sends.gaps.marked():
        yield _return_wait_stopped(sends)
    return refused


@do
def _untended_gaps_told(sends: NoticeSends, channel: str) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell the gaps of the channels other than ``channel`` that nobody is telling (their marks do not wait for a send
    of their own), answering the broker's refusal or ``None``. A gap that is being told holds nobody up here, so each
    channel is looked at when its turn comes."""
    for other in sends.gaps.marked():
        if other != channel and sends.gaps.is_untended(other):
            refused: BrokerUnreachable | None = yield _gap_told(sends, other)
            if refused is not None:
                return refused
    return None


@do
def _gap_told(sends: NoticeSends, channel: str) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell ``channel``'s gap holding the channel's exit, or find it told once the one before left the exit. Nothing is
    kept of a channel with nothing left to tell, also when the telling raises or is stopped."""
    gap = sends.gaps.gap_of(channel)
    if gap is None:
        return None
    try:
        refused: BrokerUnreachable | None = yield through(gap.exit, _marks_told(sends, channel, gap))
    except Exception:
        sends.gaps.settle(channel, gap)
        raise
    sends.gaps.settle(channel, gap)
    return refused


@do
def _marks_told(sends: NoticeSends, channel: str, gap: _ChannelGap) -> "EffectGenerator[BrokerUnreachable | None]":
    """Tell ``channel``'s gap until no mark is left there (the caller holds the channel's exit). A mark made while the
    notice was on its way is told by another one. Answers ``None``, or the broker's refusal (the marks stay)."""
    while gap.untold().marks > 0:
        notice = gap.untold()
        receivers = yield through(sends.places, _gap_announced(sends.source, channel, notice.kept))
        if isinstance(receivers, BrokerUnreachable):
            return receivers
        gap.told(notice)
    return None


@do
def _gap_announced(source: str, channel: str, kept: bool) -> "EffectGenerator[int | BrokerUnreachable]":
    """Announce the gap notice of ``channel``, answering what the broker answered."""
    receivers: int | BrokerUnreachable = yield Announce.gap(channel, source, kept=kept)
    return receivers


@do
def _return_awaited(sends: NoticeSends) -> "EffectGenerator[None]":
    """Make sure one task waits for the broker's return. The wait is noted before the task is spawned, so sends refused
    together spawn one; it is shielded, so a send cancelled here does not leave the marks of the others with nobody
    waiting."""
    if not sends.return_wait.is_on():
        yield shielded(_return_wait_begun(sends))


@do
def _return_wait_begun(sends: NoticeSends) -> "EffectGenerator[None]":
    """Spawn the task waiting for the broker's return (run shielded by ``_return_awaited``)."""
    wait = sends.return_wait.begin()
    telling = _gaps_told_on_return(sends, wait)
    try:
        held = yield spawn_held(telling, notice_site(telling, sends.source))
    except Exception:
        sends.return_wait.end(wait)
        raise
    wait.keep(held)
    yield let_begin(held)


@do
def _gaps_told_on_return(sends: NoticeSends, wait: KeptHandle) -> "EffectGenerator[None]":
    """The task waiting for the broker's return: tell the gaps after each answer of ``AwaitBrokerBack`` until none is
    left. Ends when no gap is left (a later
    mark starts a new task); the ``Publish`` that told the last gap stops it. When ``AwaitBrokerBack`` cannot be
    answered (nothing answers it, or its answerer fails), this task fails: no new task is started for the marks,
    the next ``Publish`` that gets through still tells them, and the failure is raised when the body ends."""
    while sends.gaps.marked():
        yield AwaitBrokerBack()
        yield gaps_told(sends)
    sends.return_wait.end(wait)


@do
def _return_wait_stopped(sends: NoticeSends) -> "EffectGenerator[None]":
    """Stop the task waiting for the broker's return: the last gap was told without it. It is let go of before it is
    stopped, so a channel marked meanwhile gets a wait of its own. A failure it had ended with is kept for the body's
    end."""
    failed = yield stop_tasks(sends.return_wait.let_go())
    sends.failure.note(failed)
