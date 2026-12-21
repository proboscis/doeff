"""Timer handler: ``ArmTimer`` / ``DisarmTimer`` answered by one task over a queue of deadlines.

The handler keeps the armed deadlines in one queue, ordered by instant and then by arming order, and one task
works the queue: it waits ``WaitWithin(wake, seconds)`` until the earliest deadline, publishes ``TimerFired``
for every deadline that has come, and waits for the next one (cisco-c8 2026-10-03 15:1x — a task per deadline
cost a ``Spawn``, a promise and a wait for every arming). The clock handler owns
the deadline, so the same timer handler runs on every clock — ``sim_time_handler`` puts it on its virtual time
queue (when every task waits, the clock moves to the next deadline in one step, however far it is), and the
wall-clock handlers sleep or start a timer.

``ArmTimer`` adds a deadline to the queue and ``DisarmTimer`` takes one out; neither starts a task. Only when
the earliest deadline changes (an earlier one is armed, or the earliest is moved or disarmed) does the handler
complete the waiting task's ``wake`` promise, so the task waits again for the new earliest deadline — the clock
handler withdraws the old one (the virtual clock never moves to a disarmed deadline). Re-arming a tag with the
deadline it already has, or arming a deadline later than the earliest, costs no promise and no task. With no
deadline armed the task waits for ``wake`` alone. Deadlines of the same instant fire in the order they were
armed.

The task fires only when the scheduler gives it a turn, so it can wake late. Woken, it fires every deadline that has
come by the clock's time then, not only those up to the one it waited for. And a program's ``WaitForEvent(s)`` passes
through this handler: while the task is parked, the deadlines strictly behind the clock are published first, then the
wait goes on to the event handler — a subscriber queue that answers every wait from queued events never gives the task
a turn, and a busy worker would never see its deadlines. On the virtual clock the task is woken
at its deadline before the clock moves on, so neither changes the order there.

Install it inside the event handler and the clock handler (the timer task's ``Publish`` / ``WaitWithin`` /
``GetTime`` go to the handlers outside this one), inside ``scheduled``.

A ``TimerFired`` is delivered as the event handler delivers any event. With the in-memory ``event_handler()``
that means only to the programs waiting for it at that moment: **a fire while no program waits is lost**, so a
worker that is busy (in another wait, or processing) when its deadline passes never sees that deadline, nor the
overdue ones published just before its wait. A worker must not rely on ``ArmTimer`` until its event handler keeps a
queue per subscriber (agora-controllers docs/design/event-waits/README.md 2 (b)).
"""

import heapq
from collections.abc import Hashable
from dataclasses import dataclass, field, replace
from datetime import datetime, timedelta
from itertools import count
from typing import Any

from doeff_core_effects import (
    Cancel,
    CompletePromise,
    CreatePromise,
    Promise,
    Spawn,
    Task,
    TaskCancelledError,
    TaskPriority,
    Wait,
    shielded,
)
from doeff_time import GetTime, WaitWithin

from doeff import Pass, Transfer, do
from doeff import handler as _program_handler
from doeff._named import named
from doeff.program import _NO_PROGRAM, ProgramHandler
from doeff_events._effects import (
    ArmedTimer,
    ArmedTimersEffect,
    ArmTimerEffect,
    DisarmTimerEffect,
    Publish,
    TimerFired,
    WaitForEventEffect,
    WaitForEventsEffect,
)

# The value the handler completes the task's wake promise with: WaitWithin answers None only when its deadline passes.
_WOKEN = True
# A program's wait fires the deadlines strictly behind the clock (``fire_overdue``): one at the clock's very instant is
# left to the task, as the virtual clock leaves it.
_JUST_BEFORE = timedelta(microseconds=1)


@dataclass(frozen=True)
class _Arming:
    """One arming of a tag: its deadline and its place in the arming order (same-instant deadlines fire in it)."""

    at: datetime
    order: int


@dataclass(frozen=True)
class _TaskState:
    """Where the handler's one task is, as its clauses see it: whether it was started, whether it is in its wait now,
    its ``wake`` promise (None once the handler completed it), the arming it waits until (None = no deadline) and
    its handle (None until the spawn answered — the body's end cancels it)."""

    running: bool = False
    waiting: bool = False
    wake: Promise[bool] | None = None
    target: _Arming | None = None
    handle: Task[None] | None = None


def _in_order(armed: dict[Hashable, _Arming]) -> tuple[tuple[Hashable, _Arming], ...]:
    """The armed deadlines in firing order — by instant, then by arming order (``ArmedTimers`` answers this order)."""
    return tuple(sorted(armed.items(), key=lambda item: (item[1].at, item[1].order)))


# A heap entry: (instant, arming order, tag). The order is unique, so two entries never compare their tags.
_Entry = tuple[datetime, int, Hashable]
# The heap is rebuilt from the armed deadlines once it holds this many times as many entries (most of them left
# behind by re-arming or disarming), so it stays within a constant factor of the armed count.
_STALE_FACTOR = 2
_STALE_FLOOR = 64


@dataclass
class _Deadlines:
    """The armed deadlines: the current arming of each tag beside a min-heap of armings ordered by instant and arming order.

    A host that arms a deadline per session paid, for a scan over every armed deadline, loop time in proportion
    to its sessions on every arming and every wait; the heap answers the earliest in O(log n). Re-arming or
    disarming only changes the tag's current arming: the heap entry it replaces stays behind and is dropped when it
    reaches the head (its order is not the tag's current one)."""

    armed: dict[Hashable, _Arming] = field(default_factory=dict)
    _heap: list[_Entry] = field(default_factory=list, init=False, repr=False)

    def __bool__(self) -> bool:
        """Answer whether any deadline is armed."""
        return bool(self.armed)

    def get(self, tag: Hashable) -> _Arming | None:
        """Answer the current arming of ``tag``, or None when it is not armed."""
        return self.armed.get(tag)

    def arm(self, tag: Hashable, arming: _Arming) -> None:
        """Make ``arming`` the current arming of ``tag`` and push it on the heap, rebuilding the heap from the armed deadlines once stale entries outnumber them."""
        self.armed[tag] = arming
        heapq.heappush(self._heap, (arming.at, arming.order, tag))
        if len(self._heap) > _STALE_FACTOR * len(self.armed) + _STALE_FLOOR:
            self._heap[:] = [(arming.at, arming.order, tag) for tag, arming in self.armed.items()]
            heapq.heapify(self._heap)

    def disarm(self, tag: Hashable) -> _Arming | None:
        """Remove the current arming of ``tag`` and answer it, or answer None when the tag was not armed."""
        return self.armed.pop(tag, None)

    def _current(self, entry: _Entry) -> _Arming | None:
        """Answer the arming a heap entry stands for when it is still its tag's current one, else None."""
        arming = self.armed.get(entry[2])
        return arming if arming is not None and arming.order == entry[1] else None

    def earliest(self) -> _Arming | None:
        """Answer the arming the task waits until (the earliest deadline, the earliest arming among the same instant), dropping stale heap heads on the way, or None when nothing is armed."""
        heap = self._heap
        while heap:
            arming = self._current(heap[0])
            if arming is not None:
                return arming
            heapq.heappop(heap)
        return None

    def take_due(self, reached: datetime) -> tuple[tuple[Hashable, _Arming], ...]:
        """Take out of the heap the armed deadlines that have come once the clock reached ``reached`` and answer them in firing order, leaving them armed for the caller to remove as it fires each."""
        due: list[tuple[Hashable, _Arming]] = []
        heap = self._heap
        while heap:
            arming = self._current(heap[0])
            if arming is not None and arming.at > reached:
                break
            entry = heapq.heappop(heap)
            if arming is not None:
                due.append((entry[2], arming))
        return tuple(due)


def timer_handler(priority: TaskPriority | int = TaskPriority.NORMAL) -> ProgramHandler:
    """Create a timer handler: ``ArmTimer`` / ``DisarmTimer`` change one queue, one task fires its deadlines.

    ``priority`` is the queue task's ``Spawn`` priority: the task fires its deadlines at it, and a program that moves
    the earliest deadline goes on at it too. The wake (``CompletePromise``) yields to the woken task, and the
    scheduler queues the completer at the lower of its own priority and the woken task's — so a ``HIGH`` program
    re-arming under the default ``NORMAL`` task waited one round of every ``NORMAL`` task ready at that moment
    (a host beside 20 running turns: 10 ms per re-arm). A program run at a priority
    above ``NORMAL`` passes its own priority here.
    """

    # The queue: the current arming of each armed tag (a handler-local cache — re-arming or disarming a tag replaces
    # or removes its entry). Arming order numbers come from ``orders``; the task's place is the frozen ``task``.
    armed = _Deadlines()
    orders = count()
    task = _TaskState()

    @do
    def fire_due(reached: datetime):
        """Take the armed deadlines that have come by ``reached`` out of the queue and publish their ``TimerFired``,
        in firing order. The queue is the handler's own cache (a closure), not a caller's argument."""
        for tag, arming in armed.take_due(reached):
            # A deadline moved or disarmed while an earlier fire was being published is not fired.
            if armed.get(tag) is arming:
                armed.disarm(tag)
                yield Publish(TimerFired(tag))

    @do
    def fire_overdue():
        """Fire the armed deadlines strictly behind the clock; answer whether any fired.

        A program's WaitForEvent(s) does this while the task is parked in its wait: the task runs only when the
        scheduler gets a turn, and a wait the subscriber queue answers at once never gives it one — a program kept busy
        by queued events would never see its deadlines. Strictly behind: on the virtual clock
        the task is woken at its deadline before the clock moves on, so nothing fires here and the virtual clock's
        order is unchanged.
        """
        now = yield GetTime()
        earliest = armed.earliest()
        if earliest is None or not earliest.at < now:
            return False
        _ = yield fire_due(now - _JUST_BEFORE)
        return True

    @do
    def run_queue():
        # The one task: wait for the earliest deadline (or, with none armed, for the handler's wake), publish
        # the deadlines that came, and go round. A wake promise the deadline beat stays pending and is reused.
        nonlocal task
        while True:
            wake = task.wake
            if wake is None:
                wake = yield CreatePromise()
                task = replace(task, wake=wake)
            target: _Arming | None = None
            if not armed:
                task = replace(task, waiting=True, target=None)
                woken = yield Wait(wake.future)
            else:
                now = yield GetTime()
                # No yield between choosing the target and the wait: an arming in between would be missed.
                target = armed.earliest()
                if target is None:
                    continue
                task = replace(task, waiting=True, target=target)
                woken = yield WaitWithin(wake.future, max(0.0, (target.at - now).total_seconds()))
            task = replace(task, waiting=False)
            if woken is not None or target is None:
                continue
            # Every deadline that has come by now, not only those up to the one waited for: a task woken late (the
            # scheduler ran it after its deadline) fires the later ones that also passed in the same round. On the
            # virtual clock now is the deadline waited for.
            reached = yield GetTime()
            _ = yield fire_due(max(target.at, reached))

    @do
    def queue_changed():
        # Start the task on the first arming; afterwards wake it only when the deadline it waits for is no longer
        # the earliest (an arming later than the earliest leaves its wait as it is).
        nonlocal task
        if not task.running:
            task = replace(task, running=True)
            # daemon: the run does not wait for it. It ends with the body the handler wraps (``queue_ended``): a
            # handler installed per call (a deadline a task waits for) left its task parked on its wake promise
            # for the life of the process, holding the handlers it was spawned under (agora-screen: ~10,500
            # tasks and ~2 million objects in five hours, each collection walking them).
            handle = yield Spawn(run_queue(), priority=priority, daemon=True)
            task = replace(task, handle=handle)
            return None
        wake = task.wake
        if task.waiting and wake is not None and armed.earliest() is not task.target:
            task = replace(task, wake=None)
            yield CompletePromise(wake, _WOKEN)
        return None

    @do
    def handler(
        effect: ArmTimerEffect
        | DisarmTimerEffect
        | ArmedTimersEffect
        | WaitForEventEffect
        | WaitForEventsEffect,
        k: Any,
    ):
        # Every clause performs its final Transfer/Pass from THIS frame (ADR-DOE-CORE-EFFECTS-002);
        # the sub-programs above complete before it.
        if (
            isinstance(effect, WaitForEventEffect | WaitForEventsEffect)
            and task.waiting
            and armed
            and (yield fire_overdue())
        ):
            # The wait itself is the event handler's (the Pass below); the overdue deadlines went into the subscriber's
            # queue first. The task waits for a deadline that has just fired: wake it to wait for the next one.
            _ = yield queue_changed()
        if isinstance(effect, ArmTimerEffect):
            current = armed.get(effect.tag)
            if current is not None and current.at == effect.at:
                # The same deadline is already armed: nothing changes (a worker re-arms its deadlines after every
                # pass).
                return (yield Transfer(k, None))
            armed.arm(effect.tag, _Arming(at=effect.at, order=next(orders)))
            _ = yield queue_changed()
            return (yield Transfer(k, None))
        if isinstance(effect, DisarmTimerEffect):
            if armed.disarm(effect.tag) is not None:
                _ = yield queue_changed()
            return (yield Transfer(k, None))
        if isinstance(effect, ArmedTimersEffect):
            timers = tuple(
                ArmedTimer(tag=tag, at=arming.at) for tag, arming in _in_order(armed.armed)
            )
            return (yield Transfer(k, timers))
        yield Pass(effect, k)

    @do
    def queue_ended():
        # End the task with the body: the deadlines were the body's, and nobody waits for them any more. The
        # handler goes back to its first state, so an arming after the end (a task the body spawned and left
        # running) starts a task of its own.
        nonlocal task, armed
        handle = task.handle
        task = _TaskState()
        armed = _Deadlines()
        if handle is None:
            return None
        yield Cancel(handle)
        try:
            # Until it is unwound (shielded: the body may be ending by a cancel of its own, and its waits raise
            # again). The task never fails on its own, so the cancel is the only way it ends.
            yield shielded(Wait(handle))
        except TaskCancelledError:
            return None
        return None

    @do
    def ended_with_the_body(program: Any):
        # The body under the handler, then the queue's end — on the normal end and on an exception, not in
        # ``finally``: yielding inside the GeneratorExit of a discarded process is an error (as the notice
        # wrappers do).
        try:
            answer = yield program
        except Exception:
            _ = yield queue_ended()
            raise
        _ = yield queue_ended()
        return answer

    installed = _program_handler(handler)

    def install_timers(program: object = _NO_PROGRAM) -> object:
        """(documentation given at run time by doeff._named)"""
        if program is _NO_PROGRAM:
            # The installer's own refusal names the call meant.
            return installed()
        return installed(ended_with_the_body(program))

    # Made under the installer's names (doeff._named); the marks the VM and doeff-effect-analyzer read are its.
    install = named(install_timers, installed.__name__, installed.__qualname__)
    for mark, value in vars(installed).items():
        if mark.startswith(("_doeff", "__doeff")):
            setattr(install, mark, value)
    return install
