"""A program re-arming its earliest deadline goes on at the timer task's priority, not below it.

Moving the earliest deadline wakes the queue task with ``CompletePromise``, which yields to the woken task: the
scheduler queues the completer at the lower of its own priority and the woken task's. Under the default ``NORMAL``
task a ``HIGH`` program re-arming a deadline went behind every ``NORMAL`` task ready at that moment — one round of
them per re-arm (a host beside 20 running turns: 10 ms per ``TimerFired`` handled).

- ``timer_handler(priority=TaskPriority.HIGH)`` runs the queue task at ``HIGH``: a ``HIGH`` program re-arming beside
  ``BUSY`` ready ``NORMAL`` tasks goes on before any of them takes a step.
- The default stays ``NORMAL`` (the counterexample): the same re-arm waits one step of each busy task — the check
  that the measure sees the round it is about.
- The re-arm runs on the wall clock (the turn-host's): on the virtual clock the woken wait is a race the clock
  handler answers, and the completer was not lowered there.
- The ``HIGH`` queue task still fires the moved deadline at its own instant.
"""

from collections import Counter
from datetime import datetime, timedelta, timezone

from doeff_core_effects import Spawn, TaskPriority, Wait, scheduled
from doeff_events import ArmTimer, TimerFired, WaitForEvent, event_handler, timer_handler
from doeff_time import GetTime, sim_time_handler, sync_time_handler

from doeff import do, run

T0 = datetime(2026, 1, 1, tzinfo=timezone.utc)
# The ready NORMAL tasks beside the re-arming program (the running turns).
BUSY = 20


@do
def _nothing():
    return None


def _steps_during_re_arm(handler_priority: TaskPriority | None) -> int:
    """Run the re-arm beside ``BUSY`` NORMAL tasks; answer how many busy steps ran while the re-arm was in the
    handler."""
    steps: Counter[str] = Counter()
    timers = timer_handler() if handler_priority is None else timer_handler(priority=handler_priority)

    @do
    def busy():
        # A running turn's stand-in: a step, then a yield to the scheduler (it is ready again at once), forever.
        while True:
            steps["step"] += 1
            child = yield Spawn(_nothing())
            _ = yield Wait(child)

    @do
    def re_arm_beside_busy_tasks():
        # Arm a deadline, let the queue task park on it, start the busy tasks, then move the earliest deadline earlier.
        now = yield GetTime()
        yield ArmTimer("late", now + timedelta(minutes=10))
        # One yield at NORMAL: the queue task (spawned on the arming, ahead in the ready queue) runs to its wait first.
        parked = yield Spawn(_nothing())
        _ = yield Wait(parked)
        for _ in range(BUSY):
            _ = yield Spawn(busy(), daemon=True)
        before = steps["step"]
        yield ArmTimer("early", now + timedelta(minutes=1))
        return steps["step"] - before

    @do
    def program():
        task = yield Spawn(timers(re_arm_beside_busy_tasks()), priority=TaskPriority.HIGH)
        return (yield Wait(task))

    return run(scheduled(sync_time_handler()(event_handler()(program()))))


def test_a_high_queue_task_keeps_a_high_re_arming_program_ahead_of_normal_tasks() -> None:
    assert _steps_during_re_arm(TaskPriority.HIGH) == 0


def test_the_default_normal_queue_task_makes_the_re_arm_wait_a_round() -> None:
    # The counterexample the priority argument removes: one step of every ready NORMAL task per re-arm.
    assert _steps_during_re_arm(None) == BUSY


def test_a_high_queue_task_fires_a_moved_deadline_at_its_instant() -> None:
    @do
    def body():
        yield ArmTimer("late", T0 + timedelta(minutes=10))
        yield ArmTimer("early", T0 + timedelta(minutes=1))
        event = yield WaitForEvent(TimerFired)
        return (event, (yield GetTime()))

    @do
    def program():
        task = yield Spawn(timer_handler(priority=TaskPriority.HIGH)(body()), priority=TaskPriority.HIGH)
        return (yield Wait(task))

    assert run(scheduled(sim_time_handler(start_time=T0)(event_handler()(program())))) == (
        TimerFired("early"),
        T0 + timedelta(minutes=1),
    )
