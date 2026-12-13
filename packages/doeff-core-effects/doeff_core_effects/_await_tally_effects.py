"""The per-coroutine step tally of the Await bridge: the effects that switch it and its book.

``await_handler`` bridges every ``Await`` onto one process-wide asyncio loop thread. While the
tally is on, that loop thread counts, per coroutine name, the finished Awaits, the times the loop
resumed the coroutine (steps) and the thread CPU time spent inside those steps — the part of a
process's CPU that a sample of the main thread cannot see. It is off by default and an Await
takes the same path as without it while it is off.

    book = yield OpenAwaitStepTally()      # turn on; the answer reads what was gathered
    ...
    rows = book.take()                     # most CPU seconds first; empties the book
    yield CloseAwaitStepTally()            # turn off

``await_step_tally_handler`` answers both. The book is one per process, like the bridge loop, so
``take`` may be called from any thread (a sampling thread that is not a doeff program uses it
that way) and, once opened, keeps answering until the process ends.
"""

from collections.abc import Callable
from dataclasses import dataclass

from doeff import EffectBase


@dataclass(frozen=True)
class AwaitStepTally:
    """What the bridge loop spent on the Awaits of one coroutine name while the tally was on.

    ``awaits`` counts the finished Awaits, ``steps`` the times the loop resumed the
    coroutine (each ``send`` or ``throw`` into it), ``cpu_seconds`` the thread CPU time
    of the loop thread inside those steps.
    """

    name: str
    awaits: int
    steps: int
    cpu_seconds: float


@dataclass(frozen=True)
class AwaitStepTallyBook:
    """The answer of ``OpenAwaitStepTally``: ``take()`` returns the rows gathered since the last
    take (most CPU seconds first) and empties the book. Safe to call from any thread."""

    take: Callable[[], tuple[AwaitStepTally, ...]]


class OpenAwaitStepTally(EffectBase[AwaitStepTallyBook]):
    """Turn the Await bridge's per-coroutine step tally on. Answer = the book to read it from.

    Read when each Await is answered: an Await already handed to the loop keeps the setting it
    was answered with. Opening again while on answers a book for the same process-wide rows.
    """

    def __init__(self) -> None:
        """Takes no field: the switch and the book are the process's."""
        super().__init__()

    def __repr__(self) -> str:
        """Show the effect as its bare constructor call."""
        return "OpenAwaitStepTally()"


class CloseAwaitStepTally(EffectBase[None]):
    """Turn the Await bridge's per-coroutine step tally off. Answer = None.

    Rows already gathered stay in the book until ``take``.
    """

    def __init__(self) -> None:
        """Takes no field: the switch and the book are the process's."""
        super().__init__()

    def __repr__(self) -> str:
        """Show the effect as its bare constructor call."""
        return "CloseAwaitStepTally()"


# The closed set of effects ``await_step_tally_handler`` answers: one match per variant.
AwaitStepTallyEffect = OpenAwaitStepTally | CloseAwaitStepTally
