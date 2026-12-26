"""Tests for the cooperative scheduler."""

import sys
import threading
from types import FrameType
from typing import Any, NamedTuple

import pytest
from doeff_core_effects import (
    AcquireSemaphore,
    Cancel,
    CompletePromise,
    CreateExternalPromise,
    CreatePromise,
    CreateSemaphore,
    Discard,
    Gather,
    Promise,
    Race,
    Spawn,
    Task,
    TaskCancelledError,
    TaskPriority,
    Wait,
    scheduled,
    shielded,
)

from doeff import EffectBase, Pass, Pure, Resume, do
from doeff import handler as _install_raw_handler
from doeff import run as doeff_run

RACE_TIMEOUT_SECONDS = 2

pytestmark = pytest.mark.usefixtures("scheduler_index_self_check")


def _run_race_with_timeout(program: Any) -> Any:
    result: dict[str, Any] = {}
    error: dict[str, BaseException] = {}

    def _worker() -> None:
        try:
            result["value"] = doeff_run(scheduled(program))
        except BaseException as exc:  # pragma: no cover - test helper
            error["value"] = exc

    thread = threading.Thread(target=_worker, daemon=True)
    thread.start()
    thread.join(timeout=RACE_TIMEOUT_SECONDS)
    assert not thread.is_alive(), f"Race did not complete within {RACE_TIMEOUT_SECONDS}s"

    if "value" in error:
        raise error["value"]

    return result["value"]


def _count_waitable_status_calls_for_gather(total: int) -> int:
    calls = 0

    @do
    def worker(gate: Any, value: int):
        _ = yield Wait(gate.future)
        return value

    @do
    def release_all(gates: list[Any]):
        for gate in gates:
            yield CompletePromise(gate, None)

    @do
    def body():
        gates: list[Any] = []
        tasks: list[Any] = []
        for value in range(total):
            gate = yield CreatePromise()
            gates.append(gate)
            tasks.append((yield Spawn(worker(gate, value))))
        _ = yield Spawn(release_all(gates), priority=TaskPriority.IDLE)
        return (yield Gather(*tasks))

    def profile_waitable_status(frame: FrameType, event: str, arg: object) -> Any:
        nonlocal calls
        if (
            event == "call"
            and frame.f_code.co_name == "waitable_status"
            and frame.f_code.co_filename.endswith("scheduler.py")
        ):
            calls += 1
        return profile_waitable_status

    previous_profile = sys.getprofile()
    sys.setprofile(profile_waitable_status)
    try:
        # Counts calls into the Python scheduler's waitable_status, so name it: the default
        # (Rust) scheduler has no such Python function and would count zero.
        result = doeff_run(scheduled(body(), implementation="python"))
    finally:
        sys.setprofile(previous_profile)

    assert result == list(range(total))
    return calls


def _run_scheduled_with_timeout(program: Any, timeout: float = 0.5) -> Any:
    result: dict[str, Any] = {}
    error: dict[str, BaseException] = {}

    def worker() -> None:
        try:
            result["value"] = doeff_run(scheduled(program))
        except BaseException as exc:  # pragma: no cover - helper re-raises in caller
            error["value"] = exc

    thread = threading.Thread(target=worker, daemon=True)
    thread.start()
    thread.join(timeout=timeout)
    assert not thread.is_alive(), "scheduler blocked after cancelled external wait"

    if "value" in error:
        raise error["value"]

    return result["value"]


# ---------------------------------------------------------------------------
# Spawn + Wait
# ---------------------------------------------------------------------------

class TestSpawn:
    def test_spawn_returns_task_handle(self):
        """Spawn returns a Task handle."""
        @do
        def child():
            return 42

        @do
        def body():
            t = yield Spawn(child())
            assert isinstance(t, Task)
            return t.task_id

        result = doeff_run(scheduled(body()))
        assert isinstance(result, int)

    def test_spawn_and_wait(self):
        """Spawned task runs and Wait gets result."""
        @do
        def child():
            return 42

        @do
        def body():
            t = yield Spawn(child())
            return (yield Wait(t))

        assert doeff_run(scheduled(body())) == 42

    def test_wait_multiple_sequential(self):
        """Wait on tasks sequentially."""
        @do
        def make_value(x):
            return x * 10

        @do
        def body():
            t1 = yield Spawn(make_value(1))
            t2 = yield Spawn(make_value(2))
            r1 = yield Wait(t1)
            r2 = yield Wait(t2)
            return r1 + r2

        assert doeff_run(scheduled(body())) == 30


# ---------------------------------------------------------------------------
# Gather
# ---------------------------------------------------------------------------

class TestGather:
    def test_gather_collects_results(self):
        """Gather returns results in order."""
        @do
        def make_value(x):
            return x

        @do
        def body():
            t1 = yield Spawn(make_value(10))
            t2 = yield Spawn(make_value(20))
            t3 = yield Spawn(make_value(30))
            return (yield Gather(t1, t2, t3))

        assert doeff_run(scheduled(body())) == [10, 20, 30]

    def test_gather_wake_waiter_status_checks_are_linear(self):
        """Gather wake-up work should scale linearly with task count."""
        small_total = 200
        large_total = 400

        small_calls = _count_waitable_status_calls_for_gather(small_total)
        large_calls = _count_waitable_status_calls_for_gather(large_total)

        assert small_calls <= small_total * 20
        assert large_calls <= large_total * 20
        assert large_calls <= small_calls * 3

    def test_gather_wakes_on_first_failed_pending_task(self):
        """Gather raises when any pending child fails, not only the first pending child."""
        events: list[str] = []

        @do
        def blocked(gate: Any):
            _ = yield Wait(gate.future)
            events.append("blocked released")
            return "blocked"

        @do
        def failing(gate: Any):
            _ = yield Wait(gate.future)
            events.append("failing raised")
            raise RuntimeError("boom")
            yield

        @do
        def release_failure_then_blocker(failure_gate: Any, blocker_gate: Any):
            events.append("release failure")
            yield CompletePromise(failure_gate, None)
            events.append("release blocker")
            yield CompletePromise(blocker_gate, None)

        @do
        def body():
            blocker_gate = yield CreatePromise()
            failure_gate = yield CreatePromise()
            blocker_task = yield Spawn(blocked(blocker_gate))
            failing_task = yield Spawn(failing(failure_gate))
            _ = yield Spawn(
                release_failure_then_blocker(failure_gate, blocker_gate),
                priority=TaskPriority.IDLE,
            )
            try:
                yield Gather(blocker_task, failing_task)
                return "should not reach"
            except RuntimeError as error:
                events.append(f"caught:{error}")
                return list(events)

        assert doeff_run(scheduled(body())) == [
            "release failure",
            "failing raised",
            "caught:boom",
        ]

    def test_gather_cancelled_child_raises_task_cancelled_error(self):
        @do
        def blocked(gate: Any):
            return (yield Wait(gate.future))

        @do
        def body():
            gate = yield CreatePromise()
            task = yield Spawn(blocked(gate))
            yield Cancel(task)
            try:
                yield Gather(task)
                return "should not reach"
            except TaskCancelledError:
                return "cancelled"

        assert doeff_run(scheduled(body())) == "cancelled"


# ---------------------------------------------------------------------------
# Race
# ---------------------------------------------------------------------------

class TestRace:
    def test_race_wakes_when_second_pending_task_completes(self):
        """Race wakes on the winning pending task even when it is not first."""
        @do
        def blocked(gate: Any):
            return (yield Wait(gate.future))

        @do
        def worker(gate: Any, value: str):
            _ = yield Wait(gate.future)
            return value

        @do
        def release_fast(gate: Any):
            yield CompletePromise(gate, None)

        @do
        def body():
            blocked_gate = yield CreatePromise()
            fast_gate = yield CreatePromise()
            blocked_task = yield Spawn(blocked(blocked_gate))
            fast_task = yield Spawn(worker(fast_gate, "fast"))
            _ = yield Spawn(release_fast(fast_gate), priority=TaskPriority.IDLE)
            return (yield Race(blocked_task, fast_task))

        assert _run_race_with_timeout(body()) == "fast"

    def test_race_wakes_when_third_pending_task_completes(self):
        @do
        def blocked(gate: Any):
            return (yield Wait(gate.future))

        @do
        def worker(gate: Any, value: str):
            _ = yield Wait(gate.future)
            return value

        @do
        def release_winner(gate: Any):
            yield CompletePromise(gate, None)

        @do
        def body():
            first_gate = yield CreatePromise()
            second_gate = yield CreatePromise()
            third_gate = yield CreatePromise()
            first_task = yield Spawn(blocked(first_gate))
            second_task = yield Spawn(blocked(second_gate))
            third_task = yield Spawn(worker(third_gate, "third"))
            _ = yield Spawn(release_winner(third_gate), priority=TaskPriority.IDLE)
            return (yield Race(first_task, second_task, third_task))

        assert _run_race_with_timeout(body()) == "third"

    def test_race_raises_when_pending_winner_fails(self):
        @do
        def blocked(gate: Any):
            return (yield Wait(gate.future))

        @do
        def failing(gate: Any):
            _ = yield Wait(gate.future)
            raise RuntimeError("race failure")
            yield

        @do
        def release_failure(gate: Any):
            yield CompletePromise(gate, None)

        @do
        def body():
            blocked_gate = yield CreatePromise()
            failure_gate = yield CreatePromise()
            blocked_task = yield Spawn(blocked(blocked_gate))
            failing_task = yield Spawn(failing(failure_gate))
            _ = yield Spawn(release_failure(failure_gate), priority=TaskPriority.IDLE)
            try:
                yield Race(blocked_task, failing_task)
                return "should not reach"
            except RuntimeError as error:
                return str(error)

        assert _run_race_with_timeout(body()) == "race failure"

    def test_race_raises_when_pending_winner_is_cancelled(self):
        @do
        def blocked(gate: Any):
            return (yield Wait(gate.future))

        @do
        def cancel_task(task: Any):
            yield Cancel(task)

        @do
        def body():
            blocked_gate = yield CreatePromise()
            cancelled_gate = yield CreatePromise()
            blocked_task = yield Spawn(blocked(blocked_gate))
            cancelled_task = yield Spawn(blocked(cancelled_gate))
            _ = yield Spawn(cancel_task(cancelled_task), priority=TaskPriority.IDLE)
            try:
                yield Race(blocked_task, cancelled_task)
                return "should not reach"
            except TaskCancelledError:
                return "cancelled"

        assert _run_race_with_timeout(body()) == "cancelled"

    def test_race_duplicate_waitable_resolves_once(self):
        @do
        def worker(gate: Any):
            _ = yield Wait(gate.future)
            return "duplicate"

        @do
        def release_gate(gate: Any):
            yield CompletePromise(gate, None)

        @do
        def body():
            gate = yield CreatePromise()
            task = yield Spawn(worker(gate))
            _ = yield Spawn(release_gate(gate), priority=TaskPriority.IDLE)
            return (yield Race(task, task))

        assert _run_race_with_timeout(body()) == "duplicate"

    @pytest.mark.realtime
    def test_race_resolves_once_when_waitables_complete_back_to_back(self):
        """Back-to-back completions of both raced externals resolve once.

        This variant completes from a real thread (the primary
        ExternalPromise pattern); the in-run IDLE completer variant lives in
        TestGatherRaceExternalWaitShield::
        test_race_resolves_with_in_run_idle_completer — the #505 shield
        starves only daemon tasks, so both variants must resolve.
        """
        import time

        events: list[str] = []

        @do
        def body():
            first = yield CreateExternalPromise()
            second = yield CreateExternalPromise()

            def complete_both():
                time.sleep(0.05)
                first.complete("first")
                second.complete("second")

            threading.Thread(target=complete_both, daemon=True).start()
            winner = yield Race(first.future, second.future)
            events.append(f"winner:{winner}")
            return list(events)

        assert _run_race_with_timeout(body()) == ["winner:first"]


# ---------------------------------------------------------------------------
# Stress + Concurrency
# ---------------------------------------------------------------------------

class TestPriority:
    def test_high_priority_runs_first(self):
        """Higher priority task runs before lower priority."""
        from doeff_core_effects import TaskPriority

        order = []

        @do
        def task_low():
            order.append("low")
            return "low"

        @do
        def task_high():
            order.append("high")
            return "high"

        @do
        def body():
            # Spawn low first, then high
            t_low = yield Spawn(task_low(), priority=TaskPriority.IDLE)
            t_high = yield Spawn(task_high(), priority=TaskPriority.HIGH)
            return (yield Gather(t_low, t_high))

        result = doeff_run(scheduled(body()))
        assert result == ["low", "high"]
        # High priority should have run first
        assert order[0] == "high"

    def test_same_priority_fifo(self):
        """Same priority tasks run in FIFO order."""
        order = []

        @do
        def task(name):
            order.append(name)
            return name

        @do
        def body():
            t1 = yield Spawn(task("first"))
            t2 = yield Spawn(task("second"))
            t3 = yield Spawn(task("third"))
            return (yield Gather(t1, t2, t3))

        result = doeff_run(scheduled(body()))
        assert result == ["first", "second", "third"]
        assert order == ["first", "second", "third"]


class TestStress:
    def test_100_tasks(self):
        """Spawn and gather 100 tasks."""
        @do
        def make_value(x):
            return x

        @do
        def body():
            tasks = []
            for i in range(100):
                t = yield Spawn(make_value(i))
                tasks.append(t)
            return (yield Gather(*tasks))

        results = doeff_run(scheduled(body()))
        assert results == list(range(100))

    def test_nested_spawn(self):
        """Task spawns sub-tasks."""
        @do
        def leaf(x):
            return x * 10

        @do
        def parent_task(base):
            t1 = yield Spawn(leaf(base))
            t2 = yield Spawn(leaf(base + 1))
            r1 = yield Wait(t1)
            r2 = yield Wait(t2)
            return r1 + r2

        @do
        def body():
            t = yield Spawn(parent_task(5))
            return (yield Wait(t))

        assert doeff_run(scheduled(body())) == 110  # 50 + 60


class TestConcurrency:
    def test_interleaved_effects(self):
        """Tasks with effects interleave via the scheduler."""
        log = []

        class Log(EffectBase):
            def __init__(self, msg):
                super().__init__()
                self.msg = msg

        @do
        def log_handler(effect, k):
            if isinstance(effect, Log):
                log.append(effect.msg)
                result = yield Resume(k, None)
                return result
            yield Pass(effect, k)

        @do
        def task_a():
            yield Log("a1")
            yield Log("a2")
            return "A"

        @do
        def task_b():
            yield Log("b1")
            yield Log("b2")
            return "B"

        @do
        def body():
            ta = yield Spawn(task_a())
            tb = yield Spawn(task_b())
            results = yield Gather(ta, tb)
            return results

        result = doeff_run(_install_raw_handler(log_handler)(scheduled(body())))
        assert result == ["A", "B"]
        # Both tasks ran — all log entries present
        assert "a1" in log
        assert "a2" in log
        assert "b1" in log
        assert "b2" in log

    def test_gather_waits_for_all(self):
        """Gather blocks until all tasks complete."""
        order = []

        @do
        def task_a():
            order.append("a_start")
            order.append("a_end")
            return 1

        @do
        def task_b():
            order.append("b_start")
            order.append("b_end")
            return 2

        @do
        def body():
            ta = yield Spawn(task_a())
            tb = yield Spawn(task_b())
            results = yield Gather(ta, tb)
            order.append("gathered")
            return results

        result = doeff_run(scheduled(body()))
        assert result == [1, 2]
        assert order[-1] == "gathered"
        # Both tasks completed before gather
        assert "a_end" in order
        assert "b_end" in order

    def test_wait_on_already_completed(self):
        """Wait on a task that already finished returns immediately."""
        @do
        def fast():
            return 99

        @do
        def slow():
            return 1

        @do
        def body():
            t_fast = yield Spawn(fast())
            t_slow = yield Spawn(slow())
            # Wait on slow first (forces fast to complete while waiting)
            r_slow = yield Wait(t_slow)
            # Fast is already done
            r_fast = yield Wait(t_fast)
            return (r_fast, r_slow)

        assert doeff_run(scheduled(body())) == (99, 1)

    def test_many_spawns_then_gather(self):
        """Spawn many tasks, gather all at once."""
        @do
        def compute(x):
            return x * x

        @do
        def body():
            tasks = []
            for i in range(50):
                tasks.append((yield Spawn(compute(i))))
            results = yield Gather(*tasks)
            return sum(results)

        result = doeff_run(scheduled(body()))
        assert result == sum(i * i for i in range(50))


# ---------------------------------------------------------------------------
# Promise
# ---------------------------------------------------------------------------

class TestPromise:
    def test_create_and_complete_promise(self):
        """Internal promise: create, complete, wait."""
        from doeff_core_effects import CompletePromise, CreatePromise

        @do
        def body():
            p = yield CreatePromise()
            yield CompletePromise(p, 42)
            return (yield Wait(p.future))

        assert doeff_run(scheduled(body())) == 42

    def test_promise_across_tasks(self):
        """One task creates promise, another waits, first completes."""
        from doeff_core_effects import CompletePromise, CreatePromise

        @do
        def body():
            p = yield CreatePromise()
            # Spawn a task that waits on the promise
            @do
            def waiter():
                return (yield Wait(p.future))
            tw = yield Spawn(waiter())
            # Complete the promise
            yield CompletePromise(p, 99)
            # Wait for the waiter to finish
            return (yield Wait(tw))

        assert doeff_run(scheduled(body())) == 99


# ---------------------------------------------------------------------------
# ExternalPromise
# ---------------------------------------------------------------------------

class TestExternalPromise:
    def test_external_promise_complete(self):
        """ExternalPromise: complete from outside, task gets value."""
        from doeff_core_effects import CreateExternalPromise

        @do
        def body():
            ep = yield CreateExternalPromise()
            # Simulate external completion (would normally come from another thread)
            ep.complete(77)
            # Wait for it
            return (yield Wait(ep.future))

        assert doeff_run(scheduled(body())) == 77

    def test_external_promise_with_spawned_task(self):
        """Spawned task waits on external promise, main completes it."""
        from doeff_core_effects import CreateExternalPromise

        @do
        def body():
            ep = yield CreateExternalPromise()

            @do
            def waiter():
                return (yield Wait(ep.future))

            tw = yield Spawn(waiter())
            # Complete externally
            ep.complete("external_value")
            return (yield Wait(tw))

        assert doeff_run(scheduled(body())) == "external_value"

    @pytest.mark.realtime
    def test_100_threads_concurrent(self):
        """100 tasks each sleeping 0.1s in threads. Must finish in <2s, not 10s."""
        import threading
        import time

        from doeff_core_effects import CreateExternalPromise

        @do
        def sleep_task(i):
            ep = yield CreateExternalPromise()

            def worker():
                time.sleep(0.1)
                ep.complete(i)

            threading.Thread(target=worker, daemon=True).start()
            return (yield Wait(ep.future))

        @do
        def body():
            tasks = []
            for i in range(100):
                tasks.append((yield Spawn(sleep_task(i))))
            return (yield Gather(*tasks))

        start = time.time()
        results = doeff_run(scheduled(body()))
        elapsed = time.time() - start

        assert results == list(range(100))
        assert elapsed < 2.0, f"took {elapsed:.1f}s — not concurrent!"

    @pytest.mark.realtime
    def test_resolved_external_wait_not_stalled_behind_unresolved_peer(self):
        """Regression for #490: a resolved external wait resumes promptly.

        Two slow promises complete at T+0.6s; the fast one at T+0.05s. Spawn
        order fixes the ready-heap FIFO to [slow, slow, fast]: with the bug,
        fast's completion is drained during slow-1's blocking get without
        waking fast, then the next pop (slow-2, unresolved) blocks the loop
        until the slow completions arrive — fast stalls ~0.55s despite being
        resolved. The waiters registration must wake it the moment its
        completion is drained.
        """
        import time

        from doeff_core_effects import CreateExternalPromise

        t_fast_completed: list[float] = [0.0]
        t_fast_resumed: list[float] = [0.0]

        def complete_later(ep: Any, delay: float, mark: list[float] | None = None) -> None:
            def worker() -> None:
                time.sleep(delay)
                if mark is not None:
                    mark[0] = time.perf_counter()
                ep.complete("done")

            threading.Thread(target=worker, daemon=True).start()

        @do
        def slow_task():
            ep = yield CreateExternalPromise()
            complete_later(ep, 0.6)
            return (yield Wait(ep.future))

        @do
        def fast_task():
            ep = yield CreateExternalPromise()
            complete_later(ep, 0.05, mark=t_fast_completed)
            value = yield Wait(ep.future)
            t_fast_resumed[0] = time.perf_counter()
            return value

        @do
        def body():
            tasks = [(yield Spawn(slow_task())), (yield Spawn(slow_task()))]
            tasks.append((yield Spawn(fast_task())))
            return (yield Gather(*tasks))

        results = doeff_run(scheduled(body()))

        assert results == ["done", "done", "done"]
        stall = t_fast_resumed[0] - t_fast_completed[0]
        assert stall < 0.25, (
            f"fast external wait stalled {stall * 1000:.0f}ms behind an "
            f"unresolved peer (#490)"
        )


# ---------------------------------------------------------------------------
# Priority survives suspension (#493 / #504)
# ---------------------------------------------------------------------------

class TestPrioritySurvivesSuspension:
    """Regressions for #493/#504: wake paths must respect stored task priority."""

    @pytest.mark.realtime
    def test_completer_not_demoted_behind_pending_external_wait(self):
        """Regression for #493: CompletePromise re-queues the completer at its
        own task priority, not unconditionally at IDLE.

        With the IDLE demotion, the completer's continuation sat below the
        PRIORITY_EXTERNAL_WAIT placeholder of the pending 1.5s Await, whose
        pick_next branch blocks the scheduler thread in _drain_one_external —
        the completer froze for the full Await duration (~1.5s) despite being
        runnable immediately after CompletePromise.
        """
        import asyncio
        import time

        from doeff_core_effects import Await, await_handler

        timeline: dict[str, float] = {}
        t0 = time.perf_counter()

        @do
        def long_await():
            yield Await(asyncio.sleep(1.5))

        @do
        def listener(fut):
            return (yield Wait(fut))

        @do
        def completer(p):
            timeline["complete_performed"] = time.perf_counter() - t0
            yield CompletePromise(p, 42)
            timeline["completer_resumed"] = time.perf_counter() - t0

        @do
        def body():
            p = yield CreatePromise()
            tasks = [
                (yield Spawn(listener(p.future))),
                (yield Spawn(long_await())),
                (yield Spawn(completer(p))),
            ]
            yield Gather(*tasks)

        doeff_run(scheduled(await_handler(body())))

        stall = timeline["completer_resumed"] - timeline["complete_performed"]
        assert stall < 0.5, (
            f"completer stalled {stall * 1000:.0f}ms behind a pending "
            f"external wait after CompletePromise (#493)"
        )

    def test_completer_resumes_after_the_waiters_it_woke_across_priorities(self):
        """A completer resumes AFTER the tasks its completion woke, even when
        the completer's task priority is higher (adversarial finding on the
        first #493/#504 fix): pub/sub listeners re-register between events,
        so a HIGH publisher resuming ahead of the woken NORMAL listener
        publishes into an empty registry and the event is silently lost
        (doeff_events memory handler shape)."""
        from doeff_core_effects import TaskPriority

        mailbox: list[Any] = []
        delivered: list[int] = []

        @do
        def listener():
            for _ in range(2):
                p = yield CreatePromise()
                mailbox.append(p)
                delivered.append((yield Wait(p.future)))
            return delivered

        @do
        def publisher():
            # Each publish completes the currently-registered promise; the
            # listener must re-register before the next publish or the event
            # has nowhere to go.
            yield CompletePromise(mailbox.pop(), 1)
            assert mailbox, (
                "publisher resumed before the woken listener re-registered "
                "(#493/#504 completer-ordering guarantee)"
            )
            yield CompletePromise(mailbox.pop(), 2)

        @do
        def body():
            tl = yield Spawn(listener())
            tp = yield Spawn(publisher(), priority=TaskPriority.HIGH)
            yield Gather(tl, tp)
            return delivered

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == [1, 2]

    def test_high_priority_task_woken_before_normal_backlog(self):
        """Regression for #504: a HIGH task woken after a park is served
        before NORMAL entries already queued in the ready heap.

        Before the fix, every wake re-enqueued at the enqueue_resume default
        (NORMAL), so a woken HIGH task went behind the NORMAL backlog (FIFO
        within the same priority) and the HIGH spawner was demoted to NORMAL
        after each Spawn.
        """
        from doeff_core_effects import TaskPriority

        order: list[str] = []

        @do
        def high_waiter(fut):
            yield Wait(fut)
            order.append("high")

        @do
        def normal_task(name):
            order.append(name)

        @do
        def coordinator(gate):
            # Runs at HIGH so the NORMAL spawns below stay queued (backlog)
            # until the gate completes.
            t_high = yield Spawn(high_waiter(gate.future), priority=TaskPriority.HIGH)
            t_n1 = yield Spawn(normal_task("n1"))
            t_n2 = yield Spawn(normal_task("n2"))
            yield CompletePromise(gate, None)
            return [t_high, t_n1, t_n2]

        @do
        def body():
            gate = yield CreatePromise()
            t_coord = yield Spawn(coordinator(gate), priority=TaskPriority.HIGH)
            tasks = yield Wait(t_coord)
            yield Gather(*tasks)
            return order

        result = doeff_run(scheduled(body()))
        assert result == ["high", "n1", "n2"], (
            f"woken HIGH task was not served before queued NORMAL backlog: {result}"
        )

    @pytest.mark.realtime
    def test_idle_spawner_not_promoted_above_external_wait_shield(self):
        """Regression for #504: an IDLE task performing Spawn resumes at IDLE,
        below the PRIORITY_EXTERNAL_WAIT shield — not at a hard-coded NORMAL
        above it.

        Before the fix, the spawner resume promoted an IDLE spawner past the
        shield for one step, so its continuation ran ahead of a pending
        non-IDLE external wait instead of being held back.

        The spawner models the sim clock driver, so it is spawned
        daemon=True: the shield may starve only daemon tasks — a non-daemon
        IDLE task is real work the run may need and runs below the shield
        (see TestGatherRaceExternalWaitShield).
        """
        import time

        timeline: dict[str, float] = {}
        t0 = time.perf_counter()

        @do
        def noop():
            return None

        @do
        def external_waiter(parked_fut, blocking_fut):
            # Fully parked (no ready-heap placeholder) until idle_spawner
            # completes parked_fut; then holds the EXTERNAL_WAIT shield
            # while blocking_fut is pending.
            yield Wait(parked_fut, priority=TaskPriority.IDLE)
            return (yield Wait(blocking_fut))

        @do
        def idle_spawner(parked_ep):
            parked_ep.complete(None)  # plain queue put, drained at next step
            yield Spawn(noop())
            timeline["idle_resumed"] = time.perf_counter() - t0

        @do
        def body():
            blocking_ep = yield CreateExternalPromise()
            parked_ep = yield CreateExternalPromise()
            t_w = yield Spawn(external_waiter(parked_ep.future, blocking_ep.future))
            t_i = yield Spawn(idle_spawner(parked_ep), priority=TaskPriority.IDLE,
                              daemon=True)

            def complete_later():
                time.sleep(0.3)
                timeline["external_completed"] = time.perf_counter() - t0
                blocking_ep.complete("done")

            threading.Thread(target=complete_later, daemon=True).start()
            yield Gather(t_w, t_i)
            return timeline

        result = doeff_run(scheduled(body()))
        assert result["idle_resumed"] >= result["external_completed"], (
            "IDLE spawner resumed at "
            f"+{result['idle_resumed'] * 1000:.0f}ms, ahead of the pending "
            "external wait (completed at "
            f"+{result['external_completed'] * 1000:.0f}ms) — Spawn promoted "
            "an IDLE task above PRIORITY_EXTERNAL_WAIT (#504)"
        )


# ---------------------------------------------------------------------------
# Cancel
# ---------------------------------------------------------------------------

class TestCancel:
    def test_cancel_blocked_task(self):
        """Cancel a task that's blocked waiting on a promise."""
        from doeff_core_effects import Cancel, CreateExternalPromise, TaskCancelledError

        @do
        def body():
            ep = yield CreateExternalPromise()

            @do
            def blocked_task():
                return (yield Wait(ep.future))  # blocks forever

            t = yield Spawn(blocked_task())
            yield Cancel(t)
            try:
                yield Wait(t)
                return "should not reach"
            except TaskCancelledError:
                return "cancelled"

        assert doeff_run(scheduled(body())) == "cancelled"

    def test_cancelled_promise_waiter_does_not_resume_when_promise_completes(self):
        """Cancelled tasks parked on a promise must not resume later."""
        events: list[str] = []

        @do
        def blocked_task(gate: Any):
            events.append("waiting")
            _ = yield Wait(gate.future)
            events.append("resumed")
            return "resumed"

        @do
        def body():
            gate = yield CreatePromise()
            task = yield Spawn(blocked_task(gate))

            yield Cancel(task)
            yield CompletePromise(gate, "late")

            try:
                yield Wait(task)
                return ("completed", list(events))
            except TaskCancelledError:
                return ("cancelled", list(events))

        assert doeff_run(scheduled(body())) == ("cancelled", ["waiting"])

    def test_cancelled_external_waiter_does_not_block_scheduler(self):
        """A cancelled external wait entry must not block later scheduler progress."""
        events: list[str] = []

        @do
        def blocked_task(external_promise: Any):
            events.append("waiting")
            _ = yield Wait(external_promise.future)
            events.append("resumed")
            return "resumed"

        @do
        def release_gate(gate: Any):
            yield CompletePromise(gate, "released")

        @do
        def body():
            external_promise = yield CreateExternalPromise()
            gate = yield CreatePromise()
            task = yield Spawn(blocked_task(external_promise))

            yield Cancel(task)
            _ = yield Spawn(release_gate(gate), priority=TaskPriority.IDLE)
            gate_value = yield Wait(gate.future)

            try:
                yield Wait(task)
                return ("completed", gate_value, list(events))
            except TaskCancelledError:
                return ("cancelled", gate_value, list(events))

        assert _run_scheduled_with_timeout(body()) == ("cancelled", "released", ["waiting"])

    def test_cancel_does_not_affect_completed(self):
        """Cancelling an already-completed task is a no-op."""
        from doeff_core_effects import Cancel

        @do
        def fast():
            return 99

        @do
        def body():
            t = yield Spawn(fast())
            r = yield Wait(t)
            yield Cancel(t)  # no-op
            return r

        assert doeff_run(scheduled(body())) == 99


# ---------------------------------------------------------------------------
# One timed wait does not grow with the tasks parked elsewhere
# ---------------------------------------------------------------------------

class _TimedWaitWork(NamedTuple):
    """The scheduler.py lines one timed wait ran: their median, and the mean per function."""

    median_lines: float
    by_function: dict[str, float]


def _scheduler_lines_per_timed_wait(parked: int, waits: int, *, traced: bool) -> _TimedWaitWork:
    """Lines of scheduler.py one WaitWithin runs while ``parked`` other tasks wait.

    The production shape (a CLI driver's doorbell under the async clock):
    a task waits on an external promise with ``WaitWithin(bell.future, s,
    park=True)`` — the clock spawns a deadline timer (a daemon task parked on
    an Await), races it against the bell and cancels it when the bell wins.
    ``parked`` daemon tasks wait like that on bells nobody rings; then the
    root runs ``waits`` such waits whose bell rings the moment the scheduler
    blocks for an external completion (as a CLI line arriving while it
    waits), so every wait takes the same path: park, block, wake, cancel the
    timer. ``traced`` installs a scheduler trace sink (the measuring window
    turn-host opens). The work is counted, not timed: the scheduler.py lines
    this thread executes (sys.settrace — the tracer itself is not traced, so
    ringing from it adds no line). Answers the median lines of one wait (the
    first wait also runs the parked tasks' starts, so it is not counted) and
    the lines per wait by function.
    """
    import statistics
    from collections import Counter

    import doeff_core_effects._scheduler as scheduler_module
    from doeff_core_effects import ExternalPromise, await_handler
    from doeff_core_effects._scheduler import set_scheduler_trace
    from doeff_time import WaitWithin, async_time_handler

    from doeff import with_handlers

    scheduler_file = scheduler_module.__file__
    lines = [0]
    by_function: Counter[str] = Counter()
    # The bell of the wait in progress; rung (and cleared) when the scheduler
    # starts blocking for an external completion.
    ringing: list[ExternalPromise[bool] | None] = [None]

    def trace_lines(frame: FrameType, event: str, arg: object) -> object:
        if event == "line":
            lines[0] += 1
            by_function[frame.f_code.co_name] += 1
            if ringing[0] is not None and frame.f_code.co_name == "_drain_one_external":
                bell, ringing[0] = ringing[0], None
                bell.complete(True)
        return trace_lines

    def trace_calls(frame: FrameType, event: str, arg: object) -> object:
        return trace_lines if frame.f_code.co_filename == scheduler_file else None

    @do
    def parked_waiter():
        bell = yield CreateExternalPromise()
        yield WaitWithin(bell.future, 3600.0, park=True)

    @do
    def one_wait():
        bell = yield CreateExternalPromise()
        ringing[0] = bell
        before = lines[0]
        answer = yield WaitWithin(bell.future, 3600.0, park=True)
        assert answer is True
        return lines[0] - before

    @do
    def body():
        parked_tasks: tuple[Task[None], ...] = ()
        for _ in range(parked):
            parked_tasks = (*parked_tasks, (yield Spawn(parked_waiter(), daemon=True)))
        yield one_wait()  # also runs the parked tasks' starts
        counted_from = Counter(by_function)
        per_wait: tuple[int, ...] = ()
        for _ in range(waits):
            per_wait = (*per_wait, (yield one_wait()))
        counted = by_function - counted_from
        for task in parked_tasks:
            yield Cancel(task)
        return per_wait, counted

    set_scheduler_trace((lambda _event: None) if traced else None)
    previous_trace = sys.gettrace()
    sys.settrace(trace_calls)
    try:
        per_wait, counted = doeff_run(scheduled(
            with_handlers([await_handler, async_time_handler()], body()),
            implementation="python",
        ))
    finally:
        sys.settrace(previous_trace)
        set_scheduler_trace(None)
    return _TimedWaitWork(
        statistics.median(per_wait),
        {name: count / waits for name, count in counted.most_common()},
    )


class TestTimedWaitWorkDoesNotGrowWithParkedTasks:
    """Every running agent turn keeps tasks parked in the
    turn-host scheduler (its doorbell and deadline waits), and each line the
    CLI writes ends a WaitWithin — its Cancel of the deadline timer walked
    every parked waiter (keys_parked_by, detach_from_waiters) and the block
    for the next completion walked the ready heap (has_live_ready_entry, and
    trace_enqueued while a trace sink is installed). One wait's scheduler
    work must not grow with the number of tasks parked elsewhere."""

    PARKED_FEW = 16
    PARKED_MANY = 256
    WAITS = 8

    @pytest.mark.parametrize("traced", [False, True], ids=["untraced", "traced"])
    def test_one_timed_wait_does_not_walk_the_parked_tasks(self, monkeypatch, traced):
        from doeff_core_effects import _scheduler as scheduler_module

        # The terminal-entry sweep walks every task row once per
        # HANDLE_SWEEP_INTERVAL ids (amortized, #502) — kept out of the count.
        monkeypatch.setattr(scheduler_module, "HANDLE_SWEEP_INTERVAL", 1 << 30)
        # The same sweep at an idle block (amortized by IDLE_SWEEP_ROWS_PER_ID) — kept out too.
        monkeypatch.setattr(scheduler_module, "IDLE_SWEEP_ROWS_PER_ID", 0)
        # The self-check recomputes the index on every step — its own lines would be counted.
        monkeypatch.setattr(scheduler_module, "_INDEX_SELF_CHECK", False)
        few, few_by_function = _scheduler_lines_per_timed_wait(
            self.PARKED_FEW, self.WAITS, traced=traced
        )
        many, many_by_function = _scheduler_lines_per_timed_wait(
            self.PARKED_MANY, self.WAITS, traced=traced
        )
        grown = sorted(
            (
                (many_by_function.get(name, 0) - few_by_function.get(name, 0), name)
                for name in set(few_by_function) | set(many_by_function)
            ),
            reverse=True,
        )[:5]
        assert many <= few * 1.1, (
            f"one WaitWithin ran {few} scheduler lines with {self.PARKED_FEW} tasks "
            f"parked and {many} with {self.PARKED_MANY}; lines per wait grown most: "
            f"{[(name, round(delta)) for delta, name in grown]}"
        )

    def test_cancelled_deadline_timers_do_not_pile_up_in_the_ready_heap(self):
        """A WaitWithin whose future wins cancels its deadline timer; the
        timer's external-wait placeholder (PRIORITY_EXTERNAL_WAIT) is then
        claimed, but it stayed in the ready heap until popped — and it is
        popped only when no NORMAL work is queued. A busy turn-host never got
        there, so every timed wait left one dead placeholder (holding the
        timer's continuation): 3,971 of a 4,110-entry heap in the card's
        simulation. Here other NORMAL work stays queued for the whole run;
        the heap must not grow with the waits done meanwhile."""
        from doeff_core_effects import await_handler
        from doeff_core_effects._scheduler import _SchedulerIntrospection
        from doeff_time import WaitWithin, async_time_handler

        from doeff import with_handlers

        waits = 1000
        stop = [False]

        @do
        def noop():
            return None

        @do
        def busy():
            # Keeps NORMAL work queued until the waits are done.
            while not stop[0]:
                yield Wait((yield Spawn(noop())))

        @do
        def timed_wait():
            bell = yield CreateExternalPromise()
            bell.complete(True)  # drained before the race: the future wins at once
            return (yield WaitWithin(bell.future, 3600.0, park=True))

        @do
        def body():
            worker = yield Spawn(busy())
            for _ in range(waits):
                assert (yield timed_wait()) is True
            counts = yield _SchedulerIntrospection()
            stop[0] = True
            yield Wait(worker)
            return counts["ready"]

        ready = doeff_run(scheduled(
            with_handlers([await_handler, async_time_handler()], body()),
            implementation="python",
        ))
        assert ready < waits / 4, (
            f"the ready heap held {ready} entries after {waits} timed waits while other "
            "work stayed queued"
        )


# ---------------------------------------------------------------------------
# Error propagation
# ---------------------------------------------------------------------------

class TestErrorPropagation:
    def test_wait_raises_on_failed_task(self):
        """Wait on a failed task raises the error."""
        @do
        def failing():
            raise ValueError("boom")
            yield  # make it a generator

        @do
        def body():
            t = yield Spawn(failing())
            try:
                yield Wait(t)
                return "should not reach"
            except ValueError as e:
                return str(e)

        assert doeff_run(scheduled(body())) == "boom"

    def test_gather_fail_fast(self):
        """Gather raises on first failed task."""
        @do
        def good():
            return 1

        @do
        def bad():
            raise RuntimeError("fail")
            yield

        @do
        def body():
            t1 = yield Spawn(good())
            t2 = yield Spawn(bad())
            try:
                yield Gather(t1, t2)
                return "should not reach"
            except RuntimeError as e:
                return str(e)

        assert doeff_run(scheduled(body())) == "fail"

    def test_gather_all_succeed(self):
        """Gather with no failures returns all results."""
        @do
        def make(x):
            return x

        @do
        def body():
            t1 = yield Spawn(make(1))
            t2 = yield Spawn(make(2))
            t3 = yield Spawn(make(3))
            return (yield Gather(t1, t2, t3))

        assert doeff_run(scheduled(body())) == [1, 2, 3]


# ---------------------------------------------------------------------------
# Semaphore
# ---------------------------------------------------------------------------

class TestSemaphore:
    def test_binary_semaphore_mutual_exclusion(self):
        """Binary semaphore (permits=1) ensures mutual exclusion."""
        from doeff_core_effects import AcquireSemaphore, CreateSemaphore, ReleaseSemaphore

        log = []

        @do
        def critical_section(sem, name):
            yield AcquireSemaphore(sem)
            log.append(f"{name}_enter")
            log.append(f"{name}_exit")
            yield ReleaseSemaphore(sem)
            return name

        @do
        def body():
            sem = yield CreateSemaphore(1)
            t1 = yield Spawn(critical_section(sem, "A"))
            t2 = yield Spawn(critical_section(sem, "B"))
            return (yield Gather(t1, t2))

        result = doeff_run(scheduled(body()))
        assert result == ["A", "B"]
        # Mutual exclusion: no interleaving of enter/exit
        # Either [A_enter, A_exit, B_enter, B_exit] or [B_enter, B_exit, A_enter, A_exit]
        assert (log in (["A_enter", "A_exit", "B_enter", "B_exit"], ["B_enter", "B_exit", "A_enter", "A_exit"]))

    def test_counting_semaphore(self):
        """Counting semaphore allows N concurrent accessors."""
        from doeff_core_effects import AcquireSemaphore, CreateSemaphore, ReleaseSemaphore

        @do
        def worker(sem, i):
            yield AcquireSemaphore(sem)
            result = i * 10
            yield ReleaseSemaphore(sem)
            return result

        @do
        def body():
            sem = yield CreateSemaphore(3)  # allow 3 concurrent
            tasks = []
            for i in range(10):
                tasks.append((yield Spawn(worker(sem, i))))
            return (yield Gather(*tasks))

        result = doeff_run(scheduled(body()))
        assert result == [i * 10 for i in range(10)]

    def test_release_too_many_raises(self):
        """Releasing more than max permits raises error."""
        from doeff_core_effects import CreateSemaphore, ReleaseSemaphore

        @do
        def body():
            sem = yield CreateSemaphore(1)
            try:
                yield ReleaseSemaphore(sem)  # no acquire — over-release
                return "should not reach"
            except RuntimeError as e:
                return str(e)

        assert "too many" in doeff_run(scheduled(body()))

    def test_semaphore_only_deadlock_raises_scheduler_deadlock_error(self):
        """Semaphore waiters must keep the scheduler from silently returning None."""
        from doeff_core_effects import SchedulerDeadlockError

        @do
        def waiter(sem: Any):
            yield AcquireSemaphore(sem)
            return "acquired"

        @do
        def body():
            sem = yield CreateSemaphore(1)
            yield AcquireSemaphore(sem)
            _ = yield Spawn(waiter(sem))
            _ = yield Spawn(waiter(sem))
            yield AcquireSemaphore(sem)
            return "should not reach"

        with pytest.raises(SchedulerDeadlockError) as exc_info:
            doeff_run(scheduled(body()))

        error = exc_info.value
        assert error.semaphore_waiters == {0: [1, 2]}
        assert "semaphore 0" in str(error)
        assert "tasks 1, 2" in str(error)

    def test_permit_survives_receiver_cancelled_after_transfer(self):
        """Regression for #496: a permit transferred by ReleaseSemaphore to a
        parked waiter must be returned to the semaphore when that waiter is
        cancelled before its resume entry is dequeued — the next live waiter
        gets it instead of it leaking (which surfaced as a spurious
        SchedulerDeadlockError)."""
        from doeff_core_effects import CreateSemaphore, ReleaseSemaphore

        @do
        def acquirer(sem: Any, name: str):
            yield AcquireSemaphore(sem)
            yield ReleaseSemaphore(sem)
            return name

        @do
        def body():
            sem = yield CreateSemaphore(1)
            yield AcquireSemaphore(sem)          # permits 1 -> 0
            w = yield Spawn(acquirer(sem, "W"))  # W parks on acquire
            yield ReleaseSemaphore(sem)          # permit transferred to W
            yield Cancel(w)                      # W cancelled while permit in flight
            v = yield Spawn(acquirer(sem, "V"))  # V must receive the permit
            return (yield Wait(v))

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == "V"


# ---------------------------------------------------------------------------
# Deadlock diagnostics (#495)
# ---------------------------------------------------------------------------

class TestDeadlockDiagnostics:
    """Regressions for #495: unresolvable waits must fail loudly, stalls must
    be observable, and unrelated external waiters must not mask semaphore
    deadlocks."""

    def test_internal_promise_wait_never_completed_raises(self):
        """#495a: waiting on an internal promise nobody completes must raise a
        SchedulerDeadlockError instead of blocking forever in
        external_queue.get()."""
        from doeff_core_effects import SchedulerDeadlockError

        @do
        def body():
            p = yield CreatePromise()
            return (yield Wait(p.future))

        with pytest.raises(SchedulerDeadlockError) as exc_info:
            _run_scheduled_with_timeout(body(), timeout=2.0)

        error = exc_info.value
        assert error.parked_waiters, "diagnostic must list the parked waiters"
        assert "promise" in str(error)

    def test_semaphore_deadlock_detected_despite_idle_external_listener(self):
        """#495c (repro F): an unrelated idle external listener must not mask
        a semaphore cycle that no permit holder can ever release."""
        from doeff_core_effects import CreateSemaphore, SchedulerDeadlockError

        @do
        def listener(ep: Any):
            return (yield Wait(ep.future, priority=TaskPriority.IDLE))

        @do
        def acquirer(sem: Any):
            yield AcquireSemaphore(sem)
            return "acquired"

        @do
        def body():
            ep = yield CreateExternalPromise()   # never completed
            _ = yield Spawn(listener(ep))
            sem = yield CreateSemaphore(1)
            yield AcquireSemaphore(sem)
            _ = yield Spawn(acquirer(sem))
            yield AcquireSemaphore(sem)          # root deadlocks on its own sem
            return "unreachable"

        with pytest.raises(SchedulerDeadlockError) as exc_info:
            _run_scheduled_with_timeout(body(), timeout=2.0)

        assert exc_info.value.semaphore_waiters

    def test_semaphore_deadlock_detected_behind_pending_external_wait_entry(self):
        """#495c/d: the deadlock check must fire even while a non-IDLE
        wait_external placeholder keeps the pick_next loop cycling."""
        from doeff_core_effects import CreateSemaphore, SchedulerDeadlockError

        @do
        def recv(ep: Any):
            return (yield Wait(ep.future))  # default priority: ready-heap entry

        @do
        def acquirer(sem: Any):
            yield AcquireSemaphore(sem)
            return "acquired"

        @do
        def body():
            ep = yield CreateExternalPromise()   # never completed
            _ = yield Spawn(recv(ep))
            sem = yield CreateSemaphore(1)
            yield AcquireSemaphore(sem)
            _ = yield Spawn(acquirer(sem))
            yield AcquireSemaphore(sem)          # root deadlocks on its own sem
            return "unreachable"

        with pytest.raises(SchedulerDeadlockError) as exc_info:
            _run_scheduled_with_timeout(body(), timeout=2.0)

        assert exc_info.value.semaphore_waiters

    @pytest.mark.realtime
    def test_semaphore_holder_awaiting_external_event_blocks_quietly(self):
        """A permit holder parked on a live external completion is NOT a
        deadlock: the sem waiter must simply wait until the holder releases."""
        import time

        from doeff_core_effects import CreateSemaphore, ReleaseSemaphore

        @do
        def holder(sem: Any, ep: Any):
            yield AcquireSemaphore(sem)
            _ = yield Wait(ep.future)  # released by a real completer thread
            yield ReleaseSemaphore(sem)
            return "holder"

        @do
        def waiter(sem: Any):
            yield AcquireSemaphore(sem)
            yield ReleaseSemaphore(sem)
            return "waiter"

        @do
        def body():
            ep = yield CreateExternalPromise()
            sem = yield CreateSemaphore(1)
            th = yield Spawn(holder(sem, ep))
            tw = yield Spawn(waiter(sem))

            def completer():
                time.sleep(0.1)
                ep.complete("go")

            threading.Thread(target=completer, daemon=True).start()
            return (yield Gather(th, tw))

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == ["holder", "waiter"]

    def test_daemon_task_still_counts_for_deadlock_detection(self):
        """daemon=True only opts out of the #501 close-out diagnostic. A
        daemon parked on an unresolvable wait mid-run still hangs the run and
        must still be diagnosed loudly (#495a)."""
        from doeff_core_effects import SchedulerDeadlockError

        @do
        def stuck_daemon():
            p = yield CreatePromise()
            return (yield Wait(p.future))  # nobody completes

        @do
        def body():
            t = yield Spawn(stuck_daemon(), daemon=True)
            return (yield Wait(t))

        with pytest.raises(SchedulerDeadlockError):
            _run_scheduled_with_timeout(body(), timeout=2.0)

    @pytest.mark.realtime
    def test_runnable_idle_releaser_not_diagnosed_as_deadlock(self):
        """A releaser sitting RUNNABLE in the ready heap disproves doom: the
        holder-model check must not fire while any live entry can still run
        (adversarial finding on #495c — the check previously ignored the
        ready heap and fabricated a SchedulerDeadlockError although the
        releaser needed no external event, only its turn to run)."""
        import time

        from doeff_core_effects import CreateSemaphore, ReleaseSemaphore

        @do
        def double_acquirer(sem: Any):
            yield AcquireSemaphore(sem)
            yield AcquireSemaphore(sem)  # parks while holding the only permit
            return "H"

        @do
        def idle_releaser(sem: Any):
            yield ReleaseSemaphore(sem)  # non-holder release; runnable at IDLE
            return "R"

        @do
        def body():
            sem = yield CreateSemaphore(1)
            ep = yield CreateExternalPromise()
            t_h = yield Spawn(double_acquirer(sem))
            t_r = yield Spawn(idle_releaser(sem), priority=TaskPriority.IDLE)

            def completer():
                time.sleep(0.1)
                ep.complete("x")

            threading.Thread(target=completer, daemon=True).start()
            _ = yield Wait(ep.future)  # non-IDLE → placeholder cycles pick_next
            return (yield Gather(t_h, t_r))

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == ["H", "R"]

    @pytest.mark.realtime
    def test_semaphore_used_as_cross_task_signal_is_diagnosed_as_deadlock(self):
        """Documents the #495c detection model: permits are released by their
        holders. A semaphore used as a cross-task SIGNAL — the only holder
        double-acquires (parks holding its permit) while a NON-holder plans to
        release after an external event — is diagnosed as a deadlock instead
        of waiting for the foreign release. Loud-over-silent is deliberate
        (#495b requires detection despite live external waiters, which makes
        a sound 'anyone may release later' model impossible); use a Promise
        for cross-task signalling."""
        import time

        from doeff_core_effects import CreateSemaphore, ReleaseSemaphore, SchedulerDeadlockError

        @do
        def double_acquirer(sem: Any):
            yield AcquireSemaphore(sem)
            yield AcquireSemaphore(sem)  # parks while holding the only permit
            return "signalled"

        @do
        def foreign_releaser(sem: Any, ep: Any):
            _ = yield Wait(ep.future)
            yield ReleaseSemaphore(sem)  # release-by-non-holder (legal)
            return "released"

        @do
        def body():
            sem = yield CreateSemaphore(1)
            ep = yield CreateExternalPromise()
            t = yield Spawn(double_acquirer(sem))
            r = yield Spawn(foreign_releaser(sem, ep))

            def completer():
                time.sleep(0.15)
                ep.complete("go")

            threading.Thread(target=completer, daemon=True).start()
            return (yield Gather(t, r))

        with pytest.raises(SchedulerDeadlockError) as exc_info:
            _run_scheduled_with_timeout(body(), timeout=2.0)
        assert exc_info.value.semaphore_waiters

    @pytest.mark.realtime
    def test_stall_diagnostic_logged_while_blocking_on_external(self, monkeypatch, caplog):
        """#495b: a long block on external completions logs a stall warning
        with the parked-waiter summary, then keeps blocking (semantics
        unchanged: the run still completes once the completion arrives)."""
        import logging
        import time

        import doeff_core_effects._scheduler as sched_module

        monkeypatch.setattr(sched_module, "EXTERNAL_STALL_LOG_INTERVAL_SECONDS", 0.05)
        caplog.set_level(logging.WARNING, logger="doeff_core_effects._scheduler")

        @do
        def body():
            ep = yield CreateExternalPromise()

            def completer():
                time.sleep(0.3)
                ep.complete("late")

            threading.Thread(target=completer, daemon=True).start()
            return (yield Wait(ep.future))

        assert _run_scheduled_with_timeout(body(), timeout=5.0) == "late"
        stall_messages = [
            record.getMessage()
            for record in caplog.records
            if "scheduler stalled" in record.getMessage()
        ]
        assert stall_messages, "expected a stall warning while blocked >50ms"
        assert "parked waiters" in stall_messages[0]

    @pytest.mark.realtime
    @pytest.mark.parametrize("implementation", ["python", "rust"])
    def test_stall_diagnostic_counts_many_waiters_instead_of_naming_each(
        self, implementation, monkeypatch, caplog
    ):
        """A stalled service with 57,003 parked
        waiters wrote every one of them into each stall line (~2.7 MB, twice
        per interval). The line names the first STALL_LOG_WAITERS_SHOWN
        waiters and only counts the rest, by waiter type."""
        import logging
        import time

        import doeff_core_effects._scheduler as sched_module

        monkeypatch.setattr(sched_module, "EXTERNAL_STALL_LOG_INTERVAL_SECONDS", 0.05)
        caplog.set_level(logging.WARNING, logger="doeff_core_effects._scheduler")
        waiting = 300

        @do
        def child(ep):
            return (yield Wait(ep.future))

        @do
        def body():
            promises = ()
            for _ in range(waiting):
                promises = (*promises, (yield CreateExternalPromise()))
            tasks = ()
            for ep in promises:
                tasks = (*tasks, (yield Spawn(child(ep))))

            def completer():
                time.sleep(0.3)
                for index, ep in enumerate(promises):
                    ep.complete(index)

            threading.Thread(target=completer, daemon=True).start()
            return (yield Gather(*tasks))

        result = doeff_run(scheduled(body(), implementation=implementation))
        assert result == list(range(waiting))
        stall_messages = [
            record.getMessage()
            for record in caplog.records
            if "scheduler stalled" in record.getMessage()
        ]
        assert stall_messages, "expected a stall warning while blocked >50ms"
        message = stall_messages[0]
        assert len(message) < 4096, f"stall line is {len(message)} chars"
        assert f"wait_external {waiting}" in message
        assert message.count(") on ") == sched_module.STALL_LOG_WAITERS_SHOWN
        assert " more; semaphore waiters" in message

    @pytest.mark.realtime
    @pytest.mark.parametrize("implementation", ["python", "rust"])
    def test_watched_external_wait_with_a_live_source_is_not_stalled(
        self, implementation, monkeypatch, caplog
    ):
        """S1 (packages/doeff-core-effects/architecture.hy): an external wait
        whose completion source is registered and still live — a watched
        child's exit, ``source_alive`` — wakes the scheduler when the source
        ends, so blocking on it is not a stall (a courier job waiting on its tool child logged the
        stall warning every 30 s)."""
        import logging
        import time

        import doeff_core_effects._scheduler as sched_module

        monkeypatch.setattr(sched_module, "EXTERNAL_STALL_LOG_INTERVAL_SECONDS", 0.05)
        caplog.set_level(logging.WARNING, logger="doeff_core_effects._scheduler")

        @do
        def body():
            ep = yield CreateExternalPromise(source_alive=lambda: True)

            def completer():
                time.sleep(0.5)
                ep.complete("ended")

            threading.Thread(target=completer, daemon=True).start()
            return (yield Wait(ep.future))

        assert doeff_run(scheduled(body(), implementation=implementation)) == "ended"
        assert [
            record.getMessage()
            for record in caplog.records
            if "scheduler stalled" in record.getMessage()
        ] == []

    @pytest.mark.realtime
    @pytest.mark.parametrize("implementation", ["python", "rust"])
    def test_watched_external_wait_whose_source_ended_is_reported(
        self, implementation, monkeypatch, caplog
    ):
        """S1 counterexample: the watched source has ended (the child is
        gone) yet its completion never arrives — a lost wake, the hang #495b
        watches for. The scheduler must report it once one interval has
        passed since it saw the end. The completion arrives only when the
        stall is reported; if it never is, the completer gives up after 40
        intervals and the assertion fails."""
        import logging

        import doeff_core_effects._scheduler as sched_module

        monkeypatch.setattr(sched_module, "EXTERNAL_STALL_LOG_INTERVAL_SECONDS", 0.05)
        caplog.set_level(logging.WARNING, logger="doeff_core_effects._scheduler")
        reported = threading.Event()

        class OnStall(logging.Handler):
            def emit(self, record: logging.LogRecord) -> None:
                if "scheduler stalled" in record.getMessage():
                    reported.set()

        watcher = OnStall(level=logging.WARNING)
        logging.getLogger("doeff_core_effects._scheduler").addHandler(watcher)

        @do
        def body():
            ep = yield CreateExternalPromise(source_alive=lambda: False)

            def completer():
                reported.wait(timeout=0.05 * 40)
                ep.complete("woken")

            threading.Thread(target=completer, daemon=True).start()
            return (yield Wait(ep.future))

        try:
            assert doeff_run(scheduled(body(), implementation=implementation)) == "woken"
        finally:
            logging.getLogger("doeff_core_effects._scheduler").removeHandler(watcher)
        assert reported.is_set(), "a watched wait whose source ended must be reported as stalled"


# ---------------------------------------------------------------------------
# Root close-out (#501)
# ---------------------------------------------------------------------------

@pytest.fixture(params=["python", "rust"])
def scheduler_implementation(request, monkeypatch):
    """Run a test under each scheduler implementation:
    the root close-out must mean the same in both."""
    monkeypatch.setenv("DOEFF_SCHEDULER", request.param)
    return request.param


@pytest.mark.usefixtures("scheduler_implementation")
class TestRootCloseOut:
    """#501: root completion must not silently abandon in-flight work, and an
    empty Race() must fail loudly instead of leaking the caller continuation.

    Every test runs under both scheduler implementations (#2690)."""

    @pytest.mark.realtime
    def test_root_return_dropping_queued_work_warns(self):
        """Repro E from the #501 report: root returns while another task's
        fully-runnable work (spawned at IDLE behind the external-wait shield)
        is still pending — the run must emit a loud diagnostic. Semantics are
        unchanged: the result is still returned and W still never runs."""
        import time

        flag = {"w_ran_after_wait": False}

        @do
        def x_task(ep: Any):
            return (yield Wait(ep.future))

        @do
        def w_task(tx: Any):
            _ = yield Wait(tx)
            flag["w_ran_after_wait"] = True
            return "W"

        @do
        def body():
            ep = yield CreateExternalPromise()
            tx = yield Spawn(x_task(ep))
            _tw = yield Spawn(w_task(tx), priority=TaskPriority.IDLE)

            def completer():
                time.sleep(0.1)
                ep.complete("x-done")

            threading.Thread(target=completer, daemon=True).start()
            _ = yield Wait(tx)
            return "root-done"

        with pytest.warns(RuntimeWarning, match="abandon"):
            result = doeff_run(scheduled(body()))
        assert result == "root-done"
        assert flag["w_ran_after_wait"] is False, (
            "#501 fix is diagnostic-only: abandoned work must still not run"
        )

    def test_root_return_with_unstarted_idle_task_warns(self):
        """Deterministic no-thread variant: an IDLE spawn whose "new" entry is
        never popped before root returns is reported as abandoned."""
        @do
        def noop():
            return None

        @do
        def body():
            _ = yield Spawn(noop(), priority=TaskPriority.IDLE)
            return "done"

        with pytest.warns(RuntimeWarning, match="unstarted task"):
            assert doeff_run(scheduled(body())) == "done"

    def test_fully_awaited_run_does_not_warn(self):
        """A run that awaits all of its spawned work stays silent."""
        import warnings as warnings_mod

        @do
        def child():
            return 1

        @do
        def body():
            t = yield Spawn(child())
            return (yield Wait(t))

        with warnings_mod.catch_warnings():
            warnings_mod.simplefilter("error")
            assert doeff_run(scheduled(body())) == 1

    def test_daemon_queued_resume_abandoned_at_root_return_does_not_warn(self):
        """Sim-clock-driver shape: an IDLE daemon completes a promise (its own
        resume is queued at IDLE), the woken root returns first, and the
        daemon's queued resume is abandoned. That is the daemon lifecycle —
        it must not trip the #501 diagnostic, or every doeff-time sim run
        would warn."""
        import warnings as warnings_mod

        @do
        def completer(p: Any):
            yield CompletePromise(p, "tick")
            return "driver-done"  # resume queued at IDLE; routinely abandoned

        @do
        def body():
            p = yield CreatePromise()
            _ = yield Spawn(completer(p), priority=TaskPriority.IDLE, daemon=True)
            v = yield Wait(p.future)
            return v

        with warnings_mod.catch_warnings():
            warnings_mod.simplefilter("error")
            assert doeff_run(scheduled(body())) == "tick"

    def test_daemon_parked_listener_at_root_return_does_not_warn(self):
        """Listener pattern: a daemon parked on a never-completed external
        promise at root return is expected background work, not lost work."""
        import warnings as warnings_mod

        @do
        def listener(ep: Any):
            return (yield Wait(ep.future, priority=TaskPriority.IDLE))

        @do
        def body():
            ep = yield CreateExternalPromise()  # never completed
            _ = yield Spawn(listener(ep), daemon=True)
            return "done"

        with warnings_mod.catch_warnings():
            warnings_mod.simplefilter("error")
            assert doeff_run(scheduled(body())) == "done"

    def test_non_daemon_spawn_default_still_warns(self):
        """daemon defaults to False: the same abandoned-listener shape without
        the flag keeps the #501 diagnostic."""
        @do
        def listener(ep: Any):
            return (yield Wait(ep.future, priority=TaskPriority.IDLE))

        @do
        def body():
            ep = yield CreateExternalPromise()  # never completed
            _ = yield Spawn(listener(ep))
            return "done"

        with pytest.warns(RuntimeWarning, match="abandon"):
            assert doeff_run(scheduled(body())) == "done"

    def test_root_return_unwinds_an_abandoned_task_through_its_finally(self):
        """#2684: a task left parked when the root returns is cancelled and its
        finally runs to the end — including an effect inside the finally (the
        shape that returns a leased SQL connection). The #501 warning still
        names the unawaited work."""
        seen = {"cancelled": False, "finally_effect": False}

        @do
        def holder(ep: Any):
            try:
                return (yield Wait(ep.future))
            except TaskCancelledError:
                seen["cancelled"] = True
                raise
            finally:
                _ = yield CreatePromise()  # an effect in the finally
                seen["finally_effect"] = True

        @do
        def body():
            ep = yield CreateExternalPromise()  # never completed
            _ = yield Spawn(holder(ep))
            return "done"

        with pytest.warns(RuntimeWarning, match="cancelled at root return"):
            assert doeff_run(scheduled(body())) == "done"
        assert seen == {"cancelled": True, "finally_effect": True}, seen

    def test_root_close_out_failure_does_not_replace_the_answer(self):
        """#2684: a failure inside the close-out itself (here an ``on_cancel``
        callback that raises) is named by a warning; the run still returns the
        root's answer and the cancelled task still unwinds."""
        seen = {"finally": False}

        def broken_callback():
            raise RuntimeError("callback broke")

        @do
        def holder(ep: Any):
            try:
                return (yield Wait(ep.future))
            finally:
                seen["finally"] = True

        @do
        def body():
            ep = yield CreateExternalPromise()
            ep.on_cancel(broken_callback)
            _ = yield Spawn(holder(ep))
            return "done"

        with pytest.warns(RuntimeWarning, match="could not cancel task"):
            assert doeff_run(scheduled(body())) == "done"
        assert seen["finally"], "the cancelled task did not unwind"

    def test_root_body_raising_still_unwinds_the_work_it_left(self):
        """#2684: the error path returns resources too — the root body's
        exception propagates unchanged after the left work is unwound."""
        seen = {"finally": False}

        @do
        def holder(ep: Any):
            try:
                return (yield Wait(ep.future))
            finally:
                seen["finally"] = True

        @do
        def body():
            ep = yield CreateExternalPromise()
            _ = yield Spawn(holder(ep))
            raise ValueError("root body failed")

        with pytest.warns(RuntimeWarning, match="cancelled at root return and unwound"):
            with pytest.raises(ValueError, match="root body failed"):
                doeff_run(scheduled(body()))
        assert seen["finally"], "the left task did not unwind on the error path"

    def test_root_return_does_not_wait_forever_for_a_cleanup_that_never_ends(
        self, monkeypatch
    ):
        """#2684: unwinding is bounded — a finally that never finishes is
        abandoned after the grace period and named as still live."""
        import time as time_mod

        from doeff_core_effects import _scheduler as scheduler_mod

        monkeypatch.setattr(scheduler_mod, "ROOT_CLOSE_OUT_GRACE_SECONDS", 0.2)

        entered = {"finally": False}

        @do
        def stuck(ep: Any, never: Any):
            try:
                return (yield Wait(ep.future))
            finally:
                entered["finally"] = True
                _ = yield shielded(Wait(never.future))  # cleanup that never ends

        @do
        def body():
            ep = yield CreateExternalPromise()
            never = yield CreateExternalPromise()
            _ = yield Spawn(stuck(ep, never))
            return "done"

        started = time_mod.monotonic()
        with pytest.warns(RuntimeWarning, match="still live after"):
            assert doeff_run(scheduled(body())) == "done"
        assert time_mod.monotonic() - started < 2.0
        assert entered["finally"], "the abandoned task was never cancelled"

    def test_empty_race_raises_value_error(self):
        """Repro D from the #501 report: Race() with zero waitables used to
        silently leak the caller continuation and 'succeed' with None."""
        @do
        def body():
            r = yield Race()
            return ("raced", r)

        with pytest.raises(ValueError, match="Race"):
            _run_scheduled_with_timeout(body(), timeout=2.0)

    def test_empty_race_error_is_catchable_at_the_yield_site(self):
        @do
        def body():
            try:
                yield Race()
                return "unreachable"
            except ValueError as e:
                return f"caught:{e}"

        assert "caught:" in _run_scheduled_with_timeout(body(), timeout=2.0)


# ---------------------------------------------------------------------------
# Gather/Race external-promise wait shield (#505)
# ---------------------------------------------------------------------------

class TestGatherRaceExternalWaitShield:
    """#505: Gather/Race over pending external promises must hold the
    PRIORITY_EXTERNAL_WAIT shield exactly like Wait, so the DAEMON sim clock
    driver cannot advance past a pending external completion.

    The probes are spawned daemon=True because the shield may starve only
    daemon tasks: a non-daemon task below the shield is real work the run
    may need for progress (it may be the only producer of the awaited
    completion) and always runs — see
    test_race_resolves_with_in_run_idle_completer below."""

    @pytest.mark.realtime
    def test_gather_external_pending_blocks_idle_task(self):
        import time

        order: list[str] = []

        @do
        def idle_probe():
            order.append("idle_ran")

        @do
        def body():
            ep1 = yield CreateExternalPromise()
            ep2 = yield CreateExternalPromise()
            t_idle = yield Spawn(idle_probe(), priority=TaskPriority.IDLE, daemon=True)

            def completer():
                time.sleep(0.15)
                order.append("completions_fired")
                ep1.complete(1)
                ep2.complete(2)

            threading.Thread(target=completer, daemon=True).start()
            results = yield Gather(ep1.future, ep2.future)
            _ = yield Wait(t_idle)
            return results

        assert _run_scheduled_with_timeout(body(), timeout=5.0) == [1, 2]
        assert order == ["completions_fired", "idle_ran"], (
            f"IDLE task ran while Gathered external completions were pending "
            f"(#505): {order}"
        )

    @pytest.mark.realtime
    def test_race_external_pending_blocks_idle_task_and_drops_loser_placeholder(self):
        """The winner's completion must resolve the race while the shield held
        the IDLE task back; the loser's placeholder must be dropped on
        resolution or the run would hang on a completion that never comes."""
        import time

        order: list[str] = []

        @do
        def idle_probe():
            order.append("idle_ran")

        @do
        def body():
            win = yield CreateExternalPromise()
            lose = yield CreateExternalPromise()  # never completed
            t_idle = yield Spawn(idle_probe(), priority=TaskPriority.IDLE, daemon=True)

            def completer():
                time.sleep(0.15)
                order.append("completion_fired")
                win.complete("winner")

            threading.Thread(target=completer, daemon=True).start()
            value = yield Race(win.future, lose.future)
            _ = yield Wait(t_idle)
            return value

        assert _run_scheduled_with_timeout(body(), timeout=5.0) == "winner"
        assert order == ["completion_fired", "idle_ran"], (
            f"IDLE task ran while raced external completions were pending "
            f"(#505): {order}"
        )

    def test_race_resolves_with_in_run_idle_completer(self):
        """An in-run (non-daemon) IDLE task that completes the raced external
        promises must run even while the Race holds the external-wait shield
        (adversarial finding on #505): the shield may starve only daemon
        tasks. Starving the completer deadlocks the run on completions only
        that task can produce — this exact shape ran on the pre-#505
        scheduler."""

        @do
        def complete_both(first, second):
            first.complete("first")
            second.complete("second")

        @do
        def body():
            first = yield CreateExternalPromise()
            second = yield CreateExternalPromise()
            _ = yield Spawn(complete_both(first, second), priority=TaskPriority.IDLE)
            return (yield Race(first.future, second.future))

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == "first"

    def test_non_daemon_idle_completer_runs_below_pending_external_wait(self):
        """Same invariant for plain Wait: a non-daemon IDLE task below the
        PRIORITY_EXTERNAL_WAIT placeholder is real work and must run — here
        it is the only producer of the awaited completion, so starving it
        (as the pre-fix shield did to every IDLE entry) hangs the run."""

        @do
        def completer(ep):
            ep.complete("from-idle-task")

        @do
        def body():
            ep = yield CreateExternalPromise()
            t = yield Spawn(completer(ep), priority=TaskPriority.IDLE)
            value = yield Wait(ep.future)
            _ = yield Wait(t)
            return value

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == "from-idle-task"

    @pytest.mark.realtime
    def test_gather_external_failure_drops_sibling_placeholder(self):
        """Fail-fast Gather resolution must drop the placeholders of its
        still-pending external siblings, or the run would block forever on a
        completion nobody observes anymore."""
        import time

        @do
        def body():
            ep1 = yield CreateExternalPromise()
            ep2 = yield CreateExternalPromise()  # never completed

            def completer():
                time.sleep(0.1)
                ep1.fail(RuntimeError("boom"))

            threading.Thread(target=completer, daemon=True).start()
            try:
                yield Gather(ep1.future, ep2.future)
                return "unreachable"
            except RuntimeError as e:
                return str(e)

        assert _run_scheduled_with_timeout(body(), timeout=5.0) == "boom"


# ---------------------------------------------------------------------------
# Race park mode: priority=TaskPriority.IDLE
# ---------------------------------------------------------------------------

@pytest.mark.usefixtures("scheduler_implementation")
class TestRaceParkedWithoutShield:
    """``Race(..., priority=TaskPriority.IDLE)`` parks on a pending external
    promise without the PRIORITY_EXTERNAL_WAIT placeholder, as Wait's IDLE
    park does: DAEMON tasks (the sim clock driver) keep running, and the
    waiter still counts for the blocking drain.

    Every test runs under both scheduler implementations: the Rust version
    ignored the priority and always held the shield, so doeff-time's
    ``WaitWithin(..., park=True)`` never reached its deadline under the
    default scheduler."""

    def test_parked_race_on_external_promise_lets_a_daemon_run(self):
        """The external promise is never completed; only the IDLE daemon can
        decide the race. Holding the shield starves it and blocks the run
        on a completion that never comes."""

        @do
        def ring(bell: Promise[str]):
            yield CompletePromise(bell, "daemon-ran")

        @do
        def body():
            never = yield CreateExternalPromise()
            bell = yield CreatePromise()
            _ = yield Spawn(ring(bell), priority=TaskPriority.IDLE, daemon=True)
            return (yield Race(never.future, bell.future, priority=TaskPriority.IDLE))

        assert _run_scheduled_with_timeout(body(), timeout=2.0) == "daemon-ran"

    @pytest.mark.realtime
    def test_parked_race_still_blocks_for_the_external_completion(self):
        """Parking drops only the placeholder: with no other work, the run
        blocks on the external completion instead of naming a deadlock."""

        @do
        def body():
            ep = yield CreateExternalPromise()
            timer = threading.Timer(0.1, lambda: ep.complete("from-outside"))
            timer.daemon = True
            timer.start()
            return (yield Race(ep.future, priority=TaskPriority.IDLE))

        assert _run_scheduled_with_timeout(body(), timeout=5.0) == "from-outside"


# ---------------------------------------------------------------------------
# Terminal-entry sweep (#502)
# ---------------------------------------------------------------------------

@pytest.mark.usefixtures("scheduler_implementation")
class TestTerminalEntrySweep:
    """#502: terminal tasks/promises with no waiter and no live handle must be
    swept so long-lived runs do not grow scheduler state monotonically.

    Every test runs under both scheduler implementations: the sweep must mean
    the same in both, including the settled cancelled tasks of #3504 (the Rust
    scheduler had no such sweep before — it must have one before it becomes
    the default)."""

    def test_spawn_wait_cycles_do_not_grow_scheduler_state(self):
        from doeff_core_effects._scheduler import (
            HANDLE_SWEEP_INTERVAL,
            _SchedulerIntrospection,
        )

        cycles = 5000

        @do
        def child(i: int):
            return i

        @do
        def body():
            total = 0
            for i in range(cycles):
                t = yield Spawn(child(i))
                total += yield Wait(t)
                p = yield CreatePromise()
                yield CompletePromise(p, None)
                _ = yield Wait(p.future)
            counts = yield _SchedulerIntrospection()
            return total, counts

        total, counts = doeff_run(scheduled(body()))
        assert total == sum(range(cycles))
        # 2 ids per cycle; a sweep runs every HANDLE_SWEEP_INTERVAL ids, so at
        # most one unswept window (plus live handles) may remain — without the
        # sweep both dicts would hold ~5000 entries.
        assert counts["tasks"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["handle_refs"] <= 2 * HANDLE_SWEEP_INTERVAL, counts

    def test_cancelling_started_tasks_does_not_grow_scheduler_state(self):
        """Cancelling a task that already started must not leave its row (and
        its TaskCancelledError, whose traceback pins the task's frames) for
        the life of the run: once the task has unwound
        to its TaskCompleted nothing re-reads tasks[tid], so it is swept like
        a completed task. doeff-time's WaitWithin cancels its deadline timer
        every time the awaited future wins — a records service's long-poll
        waits grew ~15 MB a minute without this."""
        from doeff_core_effects import TaskCancelledError
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        cycles = 3000

        @do
        def parked(started, release):
            # Signal that the body is running, then park until cancelled.
            yield CompletePromise(started, None)
            yield Wait(release.future)

        @do
        def body():
            cancelled = 0
            for _ in range(cycles):
                started = yield CreatePromise()
                release = yield CreatePromise()
                t = yield Spawn(parked(started, release))
                yield Wait(started.future)  # the child is now parked on release
                yield Cancel(t)
                try:
                    yield Wait(t)
                except TaskCancelledError:
                    cancelled += 1
                yield CompletePromise(release, None)
            counts = yield _SchedulerIntrospection()
            return cancelled, counts

        cancelled, counts = doeff_run(scheduled(body()))
        assert cancelled == cycles
        # Without the settled sweep the tasks dict holds every cancelled child
        # (~3000 rows).
        assert counts["tasks"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL, counts

    @pytest.mark.parametrize("create", [CreatePromise, CreateExternalPromise], ids=["promise", "external"])
    def test_dropped_pending_promises_do_not_grow_scheduler_state(self, create):
        """A promise nobody completed and nobody holds stays pending for the
        life of the run: its row and its handles' weakrefs must go, as those
        of a completed one do (a host that ran conversations for 17 hours held
        8 million of them). A promise that is held, or that a task waits for,
        stays and completes."""
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        cycles = 3000

        @do
        def parked(future):
            return (yield Wait(future))

        @do
        def dropped_after_a_cancelled_wait():
            promise = yield create()
            task = yield Spawn(parked(promise.future))
            yield Wait((yield Spawn(Pure(None))))  # the task is now parked on the promise
            yield Cancel(task)

        @do
        def complete(promise, value):
            if create is CreatePromise:
                yield CompletePromise(promise, value)
            else:
                promise.complete(value)

        @do
        def body():
            held = yield create()
            awaited = yield create()
            waiter = yield Spawn(parked(awaited.future))
            for _ in range(cycles):
                yield create()
                yield dropped_after_a_cancelled_wait()
            yield self._sweeps()
            counts = yield _SchedulerIntrospection()
            yield complete(held, "held")
            yield complete(awaited, "awaited")
            return counts, (yield Wait(held.future)), (yield Wait(waiter))

        counts, held, awaited = doeff_run(scheduled(body()))
        assert (held, awaited) == ("held", "awaited")
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["handle_ref_total"] <= 4 * HANDLE_SWEEP_INTERVAL, counts

    @staticmethod
    @do
    def _sweeps():
        """Allocate ids until the sweep has run at least twice."""
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL

        for _ in range(2 * HANDLE_SWEEP_INTERVAL):
            yield Wait((yield Spawn(Pure(None))))

    def test_a_late_completion_reaches_a_future_whose_promise_another_thread_holds(self):
        """The run keeps the future only; the promise lives on the producer's
        thread, which completes it after the sweeps. Nobody waits meanwhile."""
        swept = threading.Event()

        @do
        def body():
            promise = yield CreateExternalPromise()
            future = promise.future

            def produce(held=promise):
                assert swept.wait(30)
                held.complete("late")

            producer = threading.Thread(target=produce)
            producer.start()
            del promise
            del produce
            yield self._sweeps()
            swept.set()
            answer = yield Wait(future)
            producer.join()
            return answer

        assert doeff_run(scheduled(body())) == "late"

    @pytest.mark.parametrize("combine", [Gather, Race], ids=["gather", "race"])
    def test_promises_a_group_waits_for_outlive_the_sweep(self, combine):
        """A task waits in a Gather / Race; the producer completes the
        promises after the sweeps."""

        @do
        def waits(promises):
            return (yield combine(*(promise.future for promise in promises)))

        @do
        def body():
            promises = []
            for _ in range(3):
                promises.append((yield CreatePromise()))
            waiter = yield Spawn(waits(tuple(promises)))
            yield self._sweeps()
            for index, promise in enumerate(promises):
                yield CompletePromise(promise, index)
            result = yield Wait(waiter)
            return result if combine is Gather else 0

        assert doeff_run(scheduled(body())) in ([0, 1, 2], (0, 1, 2), 0)

    def test_a_held_promise_outlives_the_cancel_of_its_waiter(self):
        """The waiter is cancelled; the promise is still held, so a second
        waiter after the sweeps reads the value it is completed with."""

        @do
        def parked(future):
            return (yield Wait(future))

        @do
        def body():
            promise = yield CreatePromise()
            first = yield Spawn(parked(promise.future))
            yield Wait((yield Spawn(Pure(None))))  # the first waiter is now parked
            yield Cancel(first)
            yield self._sweeps()
            second = yield Spawn(parked(promise.future))
            yield CompletePromise(promise, "kept")
            return (yield Wait(second))

        assert doeff_run(scheduled(body())) == "kept"

    def test_a_completion_that_meets_the_cancel_of_its_waiter_changes_nothing(self):
        """The completion is already queued when the only waiter is cancelled,
        and every handle dies: the waiter ends as cancelled, and the run goes
        on through the sweeps."""
        from doeff_core_effects import TaskCancelledError

        @do
        def parked(future):
            return (yield Wait(future))

        @do
        def one_round():
            promise = yield CreateExternalPromise()
            task = yield Spawn(parked(promise.future))
            yield Wait((yield Spawn(Pure(None))))
            promise.complete("too late or just in time")
            yield Cancel(task)
            try:
                return (yield Wait(task))
            except TaskCancelledError:
                return "cancelled"

        @do
        def body():
            ends = set()
            for _ in range(200):
                ends.add((yield one_round()))
            yield self._sweeps()
            return ends

        assert doeff_run(scheduled(body())) <= {"cancelled", "too late or just in time"}

    def test_cancelled_apart_runs_leave_no_ended_thread(self):
        """An apart run waits on a promise that knows its thread
        (``source_alive``). Cancelled runs left that promise pending, and with
        it the ended Thread and its stack."""
        import gc

        from doeff_core_effects import TaskCancelledError, run_apart_scheduled

        cycles = 40
        name = "doeff-apart-scheduled"

        @do
        def never_ends(started):
            started.complete(None)
            forever = yield CreateExternalPromise()
            yield Wait(forever.future)

        @do
        def body():
            for _ in range(cycles):
                started = yield CreateExternalPromise()
                task = yield Spawn(run_apart_scheduled()(never_ends(started)))
                yield Wait(started.future)
                yield Cancel(task)
                try:
                    yield Wait(task)
                except TaskCancelledError:
                    pass
            del started, task
            yield self._sweeps()
            gc.collect()
            return sum(1 for item in gc.get_objects() if isinstance(item, threading.Thread) and item.name == name)

        before = sum(1 for item in gc.get_objects() if isinstance(item, threading.Thread) and item.name == name)
        assert doeff_run(scheduled(body())) - before <= 3

    def test_a_completion_queued_by_a_handle_that_died_is_ignored(self):
        """An external promise completed from outside and dropped before the
        completion is drained: the sweep may take its row first, and the
        completion that arrives afterwards changes nothing."""
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        @do
        def body():
            for _ in range(2 * HANDLE_SWEEP_INTERVAL):
                promise = yield CreateExternalPromise()
                promise.complete("nobody reads this")
                del promise
            last = yield CreateExternalPromise()
            last.complete("read")
            answer = yield Wait(last.future)
            return answer, (yield _SchedulerIntrospection())

        answer, counts = doeff_run(scheduled(body()))
        assert answer == "read"
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL + 1, counts

    def test_the_cancel_callback_of_a_dropped_promise_is_released_uncalled(self):
        """Nobody waited, so there is no cancel to tell the producer about:
        the sweep drops the callback without a call, with what it holds."""
        import weakref

        calls = []

        class Producer:
            def stop(self):
                calls.append(self)

        @do
        def dropped():
            producer = Producer()
            promise = yield CreateExternalPromise()
            promise.on_cancel(producer.stop)
            return weakref.ref(producer)

        @do
        def body():
            producer = yield dropped()
            held_before = producer() is not None
            yield self._sweeps()
            return held_before, producer() is None

        assert doeff_run(scheduled(body())) == (True, True)
        assert calls == []

    @pytest.mark.parametrize("kill", [Cancel, Discard], ids=["cancel", "discard"])
    def test_killing_never_started_tasks_does_not_grow_scheduler_state(self, kill):
        """A task killed before it started is settled when pick_next skips its
        start — that skip is the last read of its row."""
        from doeff_core_effects import TaskCancelledError
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        cycles = 3000

        @do
        def never_started():
            raise AssertionError("a task killed before its start must not run")

        @do
        def noop():
            return None

        @do
        def body():
            killed = 0
            for _ in range(cycles):
                t = yield Spawn(never_started(), priority=TaskPriority.IDLE)
                yield kill(t)
                # The barrier queues behind the killed task's start at the same
                # priority, so waiting for it makes pick_next pass that start.
                barrier = yield Spawn(noop(), priority=TaskPriority.IDLE)
                yield Wait(barrier)
                try:
                    yield Wait(t)
                except TaskCancelledError:
                    killed += 1
            counts = yield _SchedulerIntrospection()
            return killed, counts

        killed, counts = doeff_run(scheduled(body()))
        assert killed == cycles
        assert counts["tasks"] <= HANDLE_SWEEP_INTERVAL, counts

    def test_discarding_started_tasks_does_not_grow_scheduler_state(self):
        """Discard drops the continuation the scheduler held, so the task never
        runs again and its row is settled."""
        from doeff_core_effects import TaskCancelledError
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        cycles = 3000

        @do
        def parked(started, release):
            yield CompletePromise(started, None)
            yield Wait(release.future)

        @do
        def body():
            discarded = 0
            for _ in range(cycles):
                started = yield CreatePromise()
                release = yield CreatePromise()
                t = yield Spawn(parked(started, release))
                yield Wait(started.future)  # the child is now parked on release
                yield Discard(t)
                try:
                    yield Wait(t)
                except TaskCancelledError:
                    discarded += 1
                yield CompletePromise(release, None)
            counts = yield _SchedulerIntrospection()
            return discarded, counts

        discarded, counts = doeff_run(scheduled(body()))
        assert discarded == cycles
        assert counts["tasks"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL, counts

    def test_self_discarding_tasks_do_not_grow_scheduler_state(self):
        """A task that Discards itself ends at that Discard; its row is settled
       ."""
        from doeff_core_effects import TaskCancelledError
        from doeff_core_effects._scheduler import HANDLE_SWEEP_INTERVAL, _SchedulerIntrospection

        cycles = 3000

        @do
        def worker(own):
            me = yield Wait(own.future)
            yield Discard(me)

        @do
        def body():
            discarded = 0
            for _ in range(cycles):
                own = yield CreatePromise()
                t = yield Spawn(worker(own))
                yield CompletePromise(own, t)
                try:
                    yield Wait(t)
                except TaskCancelledError:
                    discarded += 1
            counts = yield _SchedulerIntrospection()
            return discarded, counts

        discarded, counts = doeff_run(scheduled(body()))
        assert discarded == cycles
        assert counts["tasks"] <= HANDLE_SWEEP_INTERVAL, counts
        assert counts["promises"] <= HANDLE_SWEEP_INTERVAL, counts

    def test_live_handle_keeps_a_cancelled_task_readable_across_sweeps(self):
        """A settled cancelled task whose Task handle is still alive must keep
        raising TaskCancelledError on Wait across sweep boundaries."""
        from doeff_core_effects import TaskCancelledError

        @do
        def parked(started, release):
            yield CompletePromise(started, None)
            yield Wait(release.future)

        @do
        def noop():
            return None

        @do
        def body():
            started = yield CreatePromise()
            release = yield CreatePromise()
            t = yield Spawn(parked(started, release))
            yield Wait(started.future)
            yield Cancel(t)
            for _ in range(1200):  # cross at least one sweep boundary
                n = yield Spawn(noop())
                _ = yield Wait(n)
            try:
                yield Wait(t)
            except TaskCancelledError:
                return "cancelled"
            return "not cancelled"

        assert doeff_run(scheduled(body())) == "cancelled"

    def test_repeated_future_minting_on_pending_promise_prunes_dead_refs(self):
        """Minting `.future` repeatedly from one long-lived PENDING promise
        must not accumulate dead weakrefs until terminality (adversarial
        finding on #502): the sweep never scans non-terminal entries, so
        dead refs are pruned amortized at registration time instead."""
        from doeff_core_effects._scheduler import _SchedulerIntrospection

        mints = 1000

        @do
        def body():
            ep = yield CreateExternalPromise()
            for _ in range(mints):
                _ = ep.future  # minted and immediately dropped
            counts = yield _SchedulerIntrospection()
            return counts

        counts = doeff_run(scheduled(body()))
        # Without the prune the ep's refs list holds ~1000 dead weakrefs.
        assert counts["handle_ref_total"] < 64, counts

    def test_live_handle_prevents_sweep(self):
        """A terminal task whose Task handle is still alive must keep its
        result readable across sweep boundaries."""
        @do
        def child():
            return 42

        @do
        def noop():
            return None

        @do
        def spin(n: int):
            for _ in range(n):
                t = yield Spawn(noop())
                _ = yield Wait(t)

        @do
        def body():
            t = yield Spawn(child())
            _ = yield Wait(t)
            yield spin(1200)  # cross at least one sweep boundary
            return (yield Wait(t))

        assert doeff_run(scheduled(body())) == 42

    def test_wait_on_swept_id_raises_loud_keyerror(self):
        """Waiting on a swept id (reconstructed handle) must raise a KeyError
        that explains the sweep instead of a bare lookup failure."""
        @do
        def child():
            return 1

        @do
        def noop():
            return None

        @do
        def spin(n: int):
            for _ in range(n):
                t = yield Spawn(noop())
                _ = yield Wait(t)

        @do
        def body():
            t = yield Spawn(child())
            _ = yield Wait(t)
            tid = t.task_id
            del t  # drop the only live handle
            yield spin(1200)  # cross at least one sweep boundary
            return (yield Wait(Task(tid)))

        with pytest.raises(KeyError, match="swept"):
            doeff_run(scheduled(body()))


# ---------------------------------------------------------------------------
# Promise resolution guards (#507)
# ---------------------------------------------------------------------------

class TestPromiseResolutionGuards:
    """#507 minor 1: CompletePromise/FailPromise must guard already-resolved
    promises like the drain path does, and must reject external promises."""

    def test_double_complete_raises(self):
        @do
        def body():
            p = yield CreatePromise()
            yield CompletePromise(p, 1)
            try:
                yield CompletePromise(p, 2)
                return "unreachable"
            except RuntimeError as e:
                return str(e)

        assert "already completed" in doeff_run(scheduled(body()))

    def test_fail_after_complete_raises(self):
        from doeff_core_effects import FailPromise

        @do
        def body():
            p = yield CreatePromise()
            yield CompletePromise(p, 1)
            try:
                yield FailPromise(p, RuntimeError("late"))
                return "unreachable"
            except RuntimeError as e:
                return str(e)

        assert "already completed" in doeff_run(scheduled(body()))

    def test_double_resolution_does_not_rewrite_result(self):
        """The first resolution stays authoritative for late waiters."""
        @do
        def body():
            p = yield CreatePromise()
            yield CompletePromise(p, "first")
            rejected = False
            try:
                yield CompletePromise(p, "second")
            except RuntimeError:
                rejected = True
            assert rejected, "second resolution must be rejected"
            return (yield Wait(p.future))

        assert doeff_run(scheduled(body())) == "first"

    def test_internal_complete_on_external_promise_raises(self):
        @do
        def body():
            ep = yield CreateExternalPromise()
            try:
                yield CompletePromise(ep, 1)
                return "unreachable"
            except RuntimeError as e:
                return str(e)

        assert "external" in doeff_run(scheduled(body()))

    def test_internal_fail_on_external_promise_raises(self):
        from doeff_core_effects import FailPromise

        @do
        def body():
            ep = yield CreateExternalPromise()
            try:
                yield FailPromise(ep, RuntimeError("boom"))
                return "unreachable"
            except RuntimeError as e:
                return str(e)

        assert "external" in doeff_run(scheduled(body()))


# ---------------------------------------------------------------------------
# BaseException in a task (#507)
# ---------------------------------------------------------------------------

class TestBaseExceptionInTask:
    """#507 minor 2: KeyboardInterrupt/SystemExit raised inside a spawned task
    must record the task failure and wake its waiters, then keep unwinding out
    of the whole run — never be converted into an ordinary (potentially
    unawaited, #485-silent) task failure."""

    @pytest.mark.parametrize("interrupt_type", [KeyboardInterrupt, SystemExit])
    def test_interrupt_in_task_propagates_out_of_run(self, interrupt_type):
        @do
        def interrupting_task():
            raise interrupt_type("from-task")
            yield

        @do
        def body():
            t = yield Spawn(interrupting_task())
            try:
                _ = yield Wait(t)
                return "wait-returned"
            except interrupt_type:
                # If the interrupt were delivered as a normal task failure,
                # this waiter would swallow it and the run would return.
                return "interrupt-swallowed-at-wait-site"

        with pytest.raises(interrupt_type):
            doeff_run(scheduled(body()))
