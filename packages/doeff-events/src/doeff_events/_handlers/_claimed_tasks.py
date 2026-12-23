"""Tasks that wait for something only a cancel can end, made so that their spawner can always stop them.

The scheduler drops the answer of a ``Spawn`` (the task's handle) when the spawner is cancelled before it resumes. A
task begun at once would then wait on with nobody able to stop it. So ``spawn_held`` makes a task that does not begin,
its spawner keeps the handle where its stop finds it, and ``let_begin`` lets the task begin.
"""

from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Generic, TypeVar, final

from doeff_core_effects import (
    CompletePromise,
    CreatePromise,
    Promise,
    Spawn,
    Task,
    Wait,
    program_qualname,
)

from doeff import Program, do

if TYPE_CHECKING:
    from doeff import EffectGenerator

_T = TypeVar("_T")


@dataclass(frozen=True)
class HeldTask(Generic[_T]):
    """A task made by ``spawn_held`` and the claim that lets it begin (``let_begin``)."""

    task: Task[_T]
    claim: Promise[bool]


@final
@dataclass(eq=False, slots=True)
class KeptHandle:
    """Where a spawner keeps the handle of its task for whoever stops it."""

    # ``None`` = the task is still being spawned, or it ended.
    _mut_task: Task[object] | None = field(default=None, init=False)

    def keep(self, held: HeldTask[object]) -> None:
        """Keep the handle of ``held`` (before ``let_begin``)."""
        self._mut_task = held.task

    def forget(self) -> None:
        """Forget the task: it ended by itself."""
        self._mut_task = None

    def running(self) -> "tuple[Task[object], ...]":
        """The task to stop, if there is one."""
        return () if self._mut_task is None else (self._mut_task,)


@final
@dataclass(eq=False, slots=True)
class OneHeldTask:
    """The handle of a task that runs at most once at a time, whoever asks for it."""

    # ``None`` = none runs.
    _mut_now: KeptHandle | None = field(default=None, init=False)

    def begin(self) -> KeptHandle:
        """Note the task before it is made, so nobody begins a second one."""
        handle = KeptHandle()
        self._mut_now = handle
        return handle

    def end(self, handle: KeptHandle) -> None:
        """Let go of ``handle``, unless another one took its place already."""
        if self._mut_now is handle:
            self._mut_now = None

    def is_on(self) -> bool:
        """Whether the task runs or is being spawned."""
        return self._mut_now is not None

    def running(self) -> "tuple[Task[object], ...]":
        """The task to stop, if it runs."""
        return () if self._mut_now is None else self._mut_now.running()

    def let_go(self) -> "tuple[Task[object], ...]":
        """Forget the task that runs, answering it for the caller to stop. One that is being spawned is left: nobody
        holds its handle yet."""
        running = self.running()
        self._mut_now = None if running else self._mut_now
        return running


@do
def _begun_when_claimed(claim: Promise[bool], program: "Program[_T]") -> "EffectGenerator[_T | None]":
    """The body of a task made by ``spawn_held``: run ``program`` once the spawner claims the task. A spawner that was
    cancelled before it held this task's handle releases the claim instead (``False``)."""
    if (yield Wait(claim.future)):
        return (yield program)
    return None


def _notice_site(named: "Program[object]", source: str) -> str:
    """The spawn site of a task of the wrapper named ``source``, named after ``named``. Both parts are needed: wrappers
    of one source differ by program, and nested wrappers around one kind of body differ by source."""
    return f"{program_qualname(named)}  notice:{source}"


@do
def spawn_held(
    program: "Program[_T]", source: str, *, named: "Program[object]"
) -> "EffectGenerator[HeldTask[_T | None]]":
    """Answer the task spawned for ``program`` with the claim that holds it back (``HeldTask``) under the spawn site of
    ``named`` in the wrapper ``source`` (a ``Spawn`` that raises releases the claim before the error goes on).

    The scheduler drops the answer of a ``Spawn`` (the task's handle) when the spawner is cancelled before it
    resumes, while the tasks made here wait for what only a cancel ends (``AwaitBrokerBack``): a task begun at once would wait on with nobody able to stop it
    (the spawner's stop never learned it). So the spawner keeps the handle first and ``let_begin`` lets the task
    begin; a spawner cancelled in the ``Spawn`` releases the claim in its own stop, and the task ends unbegun.

    The spawn site (``_notice_site``) names the task in the step tally: every task made here is spawned from the line
    below, so without a name of their own they would all be counted as one. ``named`` is the program whose name says
    what the task runs — ``program`` itself, or what it was wrapped from."""
    claim: Promise[bool] = yield CreatePromise()
    try:
        task: Task[_T | None] = yield Spawn(_begun_when_claimed(claim, program), site=_notice_site(named, source))
    except Exception:
        yield CompletePromise(claim, False)
        raise
    return HeldTask(task, claim)


@do
def let_begin(held: HeldTask[_T]) -> "EffectGenerator[None]":
    """Let a task made by ``spawn_held`` begin — after its spawner has kept its handle where its stop finds it."""
    yield CompletePromise(held.claim, True)
