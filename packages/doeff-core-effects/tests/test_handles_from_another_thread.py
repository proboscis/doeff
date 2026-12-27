"""The handles of a run work on another thread while its scheduler waits for that thread.

The Rust scheduler held its lock for as long as it waited for an external completion. ``promise.future`` and ``on_cancel`` need the same lock,
so when the thread it waited for used either, neither went on. With the GIL the stopped thread also kept every other thread of the process from
running, so a watchdog inside the process could not report it: each case runs in a process of its own.
"""

import subprocess
import sys

import pytest

pytestmark = pytest.mark.realtime

HEAD = """
import sys
import threading
import time

from doeff import Await, do, run
from doeff_core_effects import (
    Cancel, CompletePromise, CreateExternalPromise, CreatePromise, Spawn, TaskCancelledError, Wait, await_handler, run_apart, scheduled,
)


@do
def wait_for(future):
    return (yield Wait(future))


def on_a_thread(work):
    # The sleep puts the work inside the scheduler's wait.
    threading.Thread(target=lambda: (time.sleep(0.3), work()), daemon=True).start()

"""

READS_FUTURE = """
@do
def program():
    ours = yield CreatePromise()
    told = yield CreateExternalPromise()
    on_a_thread(lambda: told.complete((ours.future, told.future)))
    ours_there, told_there = yield Wait(told.future)
    waiting = yield Spawn(wait_for(ours_there))
    yield CompletePromise(ours, "ours")
    return (yield Wait(waiting)), len((yield Wait(told_there)))
"""

REGISTERS_ON_CANCEL = """
@do
def program():
    stopped = []
    work = yield CreateExternalPromise()
    told = yield CreateExternalPromise()
    on_a_thread(lambda: (work.on_cancel(lambda: stopped.append("stopped")), told.complete(None)))
    waiting = yield Spawn(wait_for(work.future))
    yield Wait(told.future)
    yield Cancel(waiting)
    try:
        yield Wait(waiting)
    except TaskCancelledError:
        pass
    late = []
    work.on_cancel(lambda: late.append("late"))
    return stopped, late
"""

AWAITS_APART = """
async def answer():
    return "awaited"


@do
def awaiting():
    return (yield Await(answer()))


def program():
    return run_apart(await_handler(awaiting()))
"""

# Two threads read .future of the same promises at once, while the scheduler makes and sweeps other promises. Of each promise only the last
# future read on one of the two is kept: the entry must outlive every other handle for as long as that one is alive.
READS_DURING_SWEEPS = """
PROMISES = 4_000


@do
def program():
    promises = []
    for _ in range(PROMISES):
        promises.append((yield CreatePromise()))
    kept = []
    told = (yield CreateExternalPromise()), (yield CreateExternalPromise())
    together = threading.Barrier(2)

    def read(n, promises):
        for i, promise in enumerate(promises):
            together.wait()
            for _ in range(1 + i % 24):
                last = promise.future
            if i % 2 == n:
                kept.append(last)
        told[n].complete(None)

    for n in range(2):
        threading.Thread(target=read, args=(n, tuple(promises)), daemon=True).start()
    for one in told:
        for _ in range(1_100):
            yield CreatePromise()
        yield Wait(one.future)
    for promise in promises:
        yield CompletePromise(promise, 1)
    del promise
    promises.clear()
    for _ in range(3_000):
        yield CreatePromise()
    answers = 0
    for future in kept:
        answers += yield Wait(future)
    return answers
"""


def _answer_of(case: str, implementation: str) -> str:
    """What the case's program answers on that scheduler, as printed by a process of its own."""
    tail = "\nprint(run(scheduled(program(), implementation=sys.argv[1])))\n"
    done = subprocess.run(
        [sys.executable, "-c", HEAD + case + tail, implementation], capture_output=True, text=True, timeout=60, check=False
    )
    assert done.returncode == 0, done.stderr
    return done.stdout.strip()


@pytest.mark.parametrize("implementation", ["rust", "python"])
@pytest.mark.parametrize(
    ("case", "answer"),
    [
        (READS_FUTURE, "('ours', 2)"),
        (REGISTERS_ON_CANCEL, "(['stopped'], ['late'])"),
        (AWAITS_APART, "awaited"),
        (READS_DURING_SWEEPS, "4000"),
    ],
    ids=["reads-future", "registers-on-cancel", "awaits-apart", "reads-during-sweeps"],
)
def test_the_run_goes_on(case: str, answer: str, implementation: str) -> None:
    assert _answer_of(case, implementation) == answer
