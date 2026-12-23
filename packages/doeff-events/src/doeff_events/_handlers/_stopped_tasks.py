"""How a task is stopped here (the stop answers how the task had ended)."""

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, final

from doeff_core_effects import Cancel, Task, TaskCancelledError, Wait, shielded

from doeff import do

if TYPE_CHECKING:
    from doeff import EffectGenerator


@final
@dataclass(eq=False, slots=True)
class FirstFailure:
    """The first error that one of several stopped tasks had ended with."""

    _mut_error: Exception | None = field(default=None, init=False)

    def error(self) -> Exception | None:
        """The error kept (``None`` = no task had failed)."""
        return self._mut_error

    def note(self, failed: Exception | None) -> None:
        """Keep ``failed`` unless one is kept already (``None`` = that task had not failed)."""
        self._mut_error = self._mut_error if self._mut_error is not None else failed


@do
def stop_task(task: Task[object]) -> "EffectGenerator[Exception | None]":
    """Stop a task and wait until it is unwound. Answers the error of a task that had already failed (``None`` for
    one that ended by this cancel or by itself) — the caller decides whether to raise it."""
    yield Cancel(task)
    return (yield _unwound(task))


@do
def _unwound(task: Task[object]) -> "EffectGenerator[Exception | None]":
    """Wait until a cancelled task is unwound, answering the error it had already failed with (``None`` = none)."""
    try:
        # Shielded: the stopping task may be cancelled itself, and its waits raise again.
        yield shielded(Wait(task))
    except TaskCancelledError:
        return None
    except Exception as error:
        return error
    return None


@do
def stop_tasks(tasks: "tuple[Task[object], ...]") -> "EffectGenerator[Exception | None]":
    """Stop every task, answering the first error of one that had already failed (``None`` if none had)."""
    first = FirstFailure()
    for task in tasks:
        first.note((yield stop_task(task)))
    return first.error()
