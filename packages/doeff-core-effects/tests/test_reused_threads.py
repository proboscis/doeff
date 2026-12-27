"""ReusedThreads hands each call to an idle thread and starts a thread only when none is idle.

postgres-sql-handler used to start one thread per driver call (``ThreadPerCall``). Starting a thread
costs milliseconds on the caller's thread, and in the custody service that cost was a fifth of its
idle CPU. ``ReusedThreads`` keeps a finished thread waiting for the next
call. It keeps ThreadPerCall's other promises: no upper bound on threads (a call that waits inside its
thread for a connection permit must not starve the permit holder's next call), daemon threads, and a
future cancelled before it starts never runs.
"""

from __future__ import annotations

import gc
import sys
import threading
import weakref
from concurrent.futures import Future

from doeff_core_effects._offloaded_call import STARTER, ReusedThreads, ThreadPerCall, retire_threads

# Upper bound on any wait in these tests, so a broken pool fails by name instead of hanging pytest.
SETTLE_SECONDS = 20.0


def test_calls_in_a_row_run_on_one_thread() -> None:
    pool = ReusedThreads()

    idents = {pool.submit(threading.get_ident).result(SETTLE_SECONDS) for _ in range(50)}

    assert pool.started == 1, f"{pool.started} threads started for 50 calls in a row"
    assert len(idents) == 1, idents


def test_calls_blocked_on_each_other_all_run_at_once() -> None:
    # Failure case for a bounded pool: every call waits until all of them run, so a pool with fewer
    # threads than calls never finishes (the shape of a statement waiting for a connection permit
    # while the permit holder's next statement waits for a thread).
    calls = 16
    barrier = threading.Barrier(calls, timeout=SETTLE_SECONDS)
    pool = ReusedThreads()

    futures = [pool.submit(barrier.wait) for _ in range(calls)]

    assert sorted(future.result(SETTLE_SECONDS) for future in futures) == list(range(calls))
    assert pool.started == calls


def test_threads_are_daemons() -> None:
    pool = ReusedThreads()

    assert pool.submit(lambda: threading.current_thread().daemon).result(SETTLE_SECONDS) is True


def test_a_thread_idle_past_its_limit_ends_and_a_later_call_starts_another() -> None:
    pool = ReusedThreads(idle_seconds=0.05)
    first = pool.submit(threading.current_thread).result(SETTLE_SECONDS)

    first.join(SETTLE_SECONDS)

    assert not first.is_alive()
    assert pool.waiters == []
    assert pool.submit(lambda: 1).result(SETTLE_SECONDS) == 1
    assert pool.started == 2


def test_a_call_handed_over_as_the_idle_wait_ends_still_runs() -> None:
    # The race the idle wait guards: a call is given to a thread just as its wait times out. With an
    # idle limit near zero most calls land on that edge; every one must still run.
    pool = ReusedThreads(idle_seconds=0.0001)

    answers = [pool.submit(lambda n=n: n).result(SETTLE_SECONDS) for n in range(500)]

    assert answers == list(range(500))


def test_a_future_cancelled_before_it_starts_never_runs() -> None:
    pool = ReusedThreads()
    for _ in range(200):
        ran = threading.Event()
        future = pool.submit(ran.set)
        removed = future.cancel()
        if not removed:
            future.result(SETTLE_SECONDS)
        assert ran.is_set() is not removed


class Answer:
    """An answer whose liveness a weakref can watch."""


def test_an_idle_thread_keeps_no_answer() -> None:
    pool = ReusedThreads()
    future: Future[Answer] = pool.submit(Answer)
    ref = weakref.ref(future.result(SETTLE_SECONDS))
    # Wait until the thread has gone back to waiting for the next call.
    pool.submit(lambda: None).result(SETTLE_SECONDS)

    del future
    gc.collect()

    assert ref() is None, "the idle thread still holds the last answer"


def test_threads_left_from_a_burst_end_while_calls_keep_coming_one_at_a_time() -> None:
    # A burst of calls that wait on each other starts one thread per call. Afterwards calls come one
    # at a time, more often than idle_seconds divided by the number of threads. If an idle thread
    # were picked in turn, every thread of the burst would get a call within its idle limit and none
    # would end: the pool would keep the burst's threads (and each thread's allocator heap) for as
    # long as calls keep coming. The custody service kept 74 to 116 driver threads this way and its
    # idle memory grew with them. The thread that went idle last must take the next call, so the
    # other threads stay idle and end.
    calls = 16
    idle_seconds = 0.5
    barrier = threading.Barrier(calls, timeout=SETTLE_SECONDS)
    pool = ReusedThreads(idle_seconds=idle_seconds)

    def wait_for_all() -> threading.Thread:
        barrier.wait()
        return threading.current_thread()

    burst = [future.result(SETTLE_SECONDS) for future in [pool.submit(wait_for_all) for _ in range(calls)]]
    trickle = threading.Event()
    for _ in range(int(4 * idle_seconds / 0.01)):
        pool.submit(lambda: None).result(SETTLE_SECONDS)
        trickle.wait(0.01)

    alive = [thread for thread in burst if thread.is_alive()]
    assert len(alive) <= 2, f"{len(alive)} of the burst's {calls} threads still alive"
    assert pool.started == calls


def test_on_start_runs_once_per_thread_before_its_first_call() -> None:
    started_on: list[int] = []
    pool = ReusedThreads(on_start=lambda: started_on.append(threading.get_ident()))

    idents = {pool.submit(threading.get_ident).result(SETTLE_SECONDS) for _ in range(20)}

    assert started_on == list(idents), (started_on, idents)


def test_retiring_the_idle_threads_ends_them_now_and_lets_go_of_what_they_hold() -> None:
    # A thread holds its thread-local values until it ends, and an idle one ends only at its idle
    # limit. retire ends every idle thread now and hands them back to join.
    pool = ReusedThreads(idle_seconds=60.0)
    held = threading.local()

    def hold() -> weakref.ref[object]:
        held.value = Future()
        return weakref.ref(held.value)

    kept = pool.submit(hold).result(SETTLE_SECONDS)
    threads = pool.retire()
    for thread in threads:
        thread.join(SETTLE_SECONDS)

    assert len(threads) == 1 and not threads[0].is_alive(), threads
    assert kept() is None, "the retired thread's thread-local value is still alive"
    assert pool.waiters == []
    # A thread ident can be given again once its thread ended, so the new thread is read from the count.
    pool.submit(lambda: None).result(SETTLE_SECONDS)
    assert pool.started == 2


def test_a_retired_thread_is_not_handed_a_later_call() -> None:
    pool = ReusedThreads(idle_seconds=60.0)
    pool.submit(lambda: None).result(SETTLE_SECONDS)

    (retired,) = pool.retire()

    assert pool.submit(lambda: 7).result(SETTLE_SECONDS) == 7
    retired.join(SETTLE_SECONDS)
    assert not retired.is_alive()
    assert pool.started == 2


def test_retiring_waits_for_a_busy_thread_to_leave_its_call() -> None:
    # A thread still inside its call when the interpreter finalizes is ended by pthread_exit before
    # Python 3.14, and inside a VM run that aborts the process. The exit hook joins what retire hands
    # back, so a busy thread must be among them, and it must end after its call without taking another.
    pool = ReusedThreads(idle_seconds=60.0)
    entered, leave = threading.Event(), threading.Event()

    def busy() -> bool:
        entered.set()
        return leave.wait(SETTLE_SECONDS)

    answer = pool.submit(busy)
    assert entered.wait(SETTLE_SECONDS)
    (retired,) = pool.retire()
    assert retired.is_alive()
    leave.set()
    retired.join(SETTLE_SECONDS)

    assert not retired.is_alive()
    assert answer.result(SETTLE_SECONDS) is True
    assert pool.submit(lambda: 7).result(SETTLE_SECONDS) == 7
    assert pool.started == 2


def test_a_call_handed_over_as_the_pool_is_retired_still_runs() -> None:
    # A retire between the moment submit takes an idle thread and the moment it hands the call over
    # must queue behind the call; otherwise the thread ends first and the Future never completes.
    pool = ReusedThreads(idle_seconds=60.0)
    done = threading.Event()

    def retire_over_and_over() -> None:
        while not done.is_set():
            pool.retire()

    retiring = threading.Thread(target=retire_over_and_over, daemon=True)
    interval = sys.getswitchinterval()
    sys.setswitchinterval(1e-6)
    try:
        retiring.start()
        answers = [pool.submit(lambda n=n: n).result(SETTLE_SECONDS) for n in range(2000)]
    finally:
        done.set()
        sys.setswitchinterval(interval)
    retiring.join(SETTLE_SECONDS)

    assert answers == list(range(2000))


def test_the_exit_waits_for_a_thread_that_has_not_started_yet() -> None:
    # A thread handed to the starter and not started yet would begin its call after the exit hook
    # returned, while the interpreter finalizes. It counts as one of the pool's threads from submit on.
    blocked, starting = threading.Event(), threading.Event()

    class SlowStart(threading.Thread):
        def start(self) -> None:
            starting.set()
            blocked.wait(SETTLE_SECONDS)

    STARTER.hand(SlowStart(daemon=True), Future())
    assert starting.wait(SETTLE_SECONDS)
    pools = [ReusedThreads(idle_seconds=60.0), ThreadPerCall()]
    ran_on = [pool.submit(threading.current_thread) for pool in pools]
    ended: Future[int] = Future()
    exiting = threading.Thread(target=lambda: ended.set_result(retire_threads(SETTLE_SECONDS)), daemon=True)
    exiting.start()
    assert not any(future.done() for future in ran_on)
    blocked.set()

    assert ended.result(SETTLE_SECONDS) >= len(pools)
    assert [future.result(SETTLE_SECONDS).is_alive() for future in ran_on] == [False, False]


class _StartProbe(threading.Thread):
    """A thread whose start, run by the starter, waits until the test has dropped the Future
    handed with it and then reads whether the Future is still alive (the starter's hold on it)."""

    def __init__(self, dropped: threading.Event, kept: weakref.ref[Future[None]]) -> None:
        super().__init__(target=lambda: None, daemon=True)
        self.dropped = dropped
        self.kept = kept
        self._mut_alive_after_start: bool | None = None
        self.read = threading.Event()

    def start(self) -> None:
        super().start()
        self.dropped.wait(SETTLE_SECONDS)
        gc.collect()
        self._mut_alive_after_start = self.kept() is not None
        self.read.set()


def test_the_starter_does_not_hold_the_future_of_a_thread_it_is_starting() -> None:
    # The first call of a new ReusedThreads thread can answer its Future before Thread.start
    # returns on the starter; a starter that held the Future then kept the answer alive after
    # the caller had let go of it (test_an_idle_thread_keeps_no_answer failing now and then).
    dropped = threading.Event()
    future: Future[None] = Future()
    kept = weakref.ref(future)
    probe = _StartProbe(dropped, kept)

    STARTER.hand(probe, future)
    del future
    dropped.set()

    assert probe.read.wait(SETTLE_SECONDS)
    assert probe._mut_alive_after_start is False, "the starter still holds the Future while starting"
