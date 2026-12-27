"""Doorbell — a wait for a state change that some other task or thread makes."""

from collections.abc import Callable
from typing import Any

from doeff_core_effects import CreateExternalPromise, ExternalPromise

from doeff import do
from doeff_time._effects.time import GetMonotonic, WaitWithin


class Doorbell:
    """``threading.Condition`` for doeff tasks: whoever changes the state rings, whoever waits reads the state again.

    The state itself stays with its owner, under the owner's lock. The doorbell only holds one promise per waiting
    task: a waiter puts its own in and takes it out, and ``ring`` only reads them.
    """

    def __init__(self) -> None:
        """Start with nobody waiting."""
        self._bells: set[ExternalPromise[bool]] = set()

    @property
    def waiting(self) -> int:
        """How many tasks wait now (like ``threading.Barrier.n_waiting``)."""
        return len(self._bells)

    def ring(self) -> None:
        """Wake every task that waits now, from any thread."""
        # set.copy holds the set while it copies; tuple(set) does not, and fails on a free-threaded Python when a
        # waiter comes or goes meanwhile.
        for bell in self._bells.copy():
            bell.complete(True)

    @do
    def wait_for(self, ready: Callable[[], bool], seconds: float) -> Any:
        """Whether ``ready()`` became true within ``seconds``.

        A state that already holds is answered at once, without a scheduler. Otherwise ``ready`` is read again after
        the bell is hung, so no change is missed, and after each ring; no clock tick wakes the task to look. A wait that ends — true, too late, cancelled or by an error of ``ready`` — leaves no
        bell behind.
        """
        if ready():
            return True
        deadline = (yield GetMonotonic()) + seconds
        while True:
            bell: ExternalPromise[bool] = yield CreateExternalPromise()
            self._bells.add(bell)
            try:
                if ready():
                    return True
                left = deadline - (yield GetMonotonic())
                if left <= 0:
                    return False
                yield WaitWithin(bell.future, left, park=True)
            finally:
                self._bells.discard(bell)
                bell.complete(True)
