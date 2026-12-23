"""A gate that bounds how many programs run at a time, for the sends of one wrapped body.

``through`` is the whole of it for a caller: the program it is given runs once a place is free, and the place is given
back however the program ends. The queue, the handing over of a place and what a cancel does to both stay in here.
"""

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, TypeVar, final

from doeff_core_effects import CompletePromise, CreatePromise, Promise, Wait

from doeff import Program, do

if TYPE_CHECKING:
    from doeff import EffectGenerator

_T = TypeVar("_T")


@final
@dataclass(eq=False, slots=True)
class _Turns:
    """Who waits for a place, first come, first served (each by the promise that wakes it)."""

    _mut_queued: tuple[Promise[None], ...] = field(default=(), init=False)

    def join(self, turn: Promise[None]) -> None:
        """Queue behind everyone who queues already."""
        self._mut_queued = (*self._mut_queued, turn)

    def give_up(self, turn: Promise[None]) -> bool:
        """Leave the queue (``False`` = ``turn`` was not in it: it was handed a place already)."""
        left = tuple(queued for queued in self._mut_queued if queued is not turn)
        found = len(left) != len(self._mut_queued)
        self._mut_queued = left
        return found

    def next(self) -> Promise[None] | None:
        """Take the first who queues out of the queue (``None`` = nobody queues)."""
        if not self._mut_queued:
            return None
        turn, self._mut_queued = self._mut_queued[0], self._mut_queued[1:]
        return turn


@final
@dataclass(eq=False, slots=True)
class SendGate:
    """A gate that at most ``limit`` programs are inside of at a time. Its methods perform no effect, so a program that
    finds a place free costs no scheduler step."""

    limit: int
    _turns: _Turns = field(default_factory=_Turns, init=False)
    _mut_taken: int = field(default=0, init=False)

    def is_idle(self) -> bool:
        """Whether nobody is inside (nobody queues then either)."""
        return self._mut_taken == 0

    def _take(self) -> bool:
        """Take a place if one is free (``False`` = none is)."""
        if self._mut_taken >= self.limit:
            return False
        self._mut_taken += 1
        return True

    def _leave(self) -> Promise[None] | None:
        """Give a place back: to the first who queues (its promise, which the caller completes), or free (``None``)."""
        turn = self._turns.next()
        if turn is None:
            self._mut_taken -= 1
        return turn


@do
def through(gate: SendGate, program: "Program[_T]") -> "EffectGenerator[_T]":
    """Run ``program`` in a place of ``gate``, answering what it answers. The place is given back also when ``program``
    raises or is stopped."""
    if not gate._take():
        yield _place_awaited(gate)
    try:
        answer = yield program
    except Exception:
        yield _place_left(gate, None)
        raise
    return (yield _place_left(gate, answer))


@do
def _place_awaited(gate: SendGate) -> "EffectGenerator[None]":
    """Take a place of ``gate`` after everyone who queued before (the one leaving hands it over). A task stopped
    while it queues leaves the queue, and one stopped right after it was handed a place hands it on, so no place is
    left taken by nobody."""
    turn: Promise[None] = yield CreatePromise()
    if gate._take():
        return None
    gate._turns.join(turn)
    try:
        yield Wait(turn.future)
    except Exception:
        if not gate._turns.give_up(turn):
            yield _place_left(gate, None)
        raise
    return None


@do
def _place_left(gate: SendGate, answer: _T) -> "EffectGenerator[_T]":
    """Answer ``answer`` once the place it was made in is given back (the first who queues is woken into it)."""
    turn = gate._leave()
    if turn is None:
        return answer
    yield CompletePromise(turn, None)
    return answer
