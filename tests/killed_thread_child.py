"""Child of test_killed_thread_inside_a_run.py: ends the main thread while a daemon thread is inside a doeff run.

argv: the scene, and the seconds the call the thread is in goes on. The interpreter finalizes for longer than that, so the call comes back
while it does — the moment Python up to 3.13 ends the thread with pthread_exit.
"""

import sys
import threading

from doeff_core_effects import scheduled
from doeff_core_effects._offloaded_call import ReusedThreads, ThreadPerCall

from doeff import do, run

INSIDE = threading.Event()
SECONDS = float(sys.argv[2])
#: Nobody releases it, so a timed acquire waits. A lock is built in: it still works after the interpreter has dropped the modules.
HELD = threading.Lock()
HELD.acquire()


class EndsSlowly:
    """Kept by a module, so it is dropped after the interpreter has begun to finalize."""

    def __del__(self, wait=HELD.acquire, seconds=SECONDS + 0.5):
        wait(True, seconds)


sys.ends_slowly = EndsSlowly()


def block() -> None:
    INSIDE.set()
    HELD.acquire(timeout=SECONDS)


@do
def body():
    block()
    return 1
    yield


@do
def caller():
    return (yield body())


@do
def catches():
    try:
        yield raises()
    except ValueError:
        block()


@do
def raises():
    raise ValueError("caught by the caller")
    yield


def nested() -> None:
    run(body())


@do
def runs_another():
    nested()
    return 1
    yield


@do
def without_yield():
    block()
    return 1


@do
def calls_without_yield():
    return (yield without_yield())


SCENES = {
    "body": lambda: run(body()),
    "called": lambda: run(caller()),
    "except": lambda: run(catches()),
    "nested": lambda: run(runs_another()),
    "without_yield": lambda: run(calls_without_yield()),
    "scheduled": lambda: run(scheduled(caller())),
    "reused_threads": lambda: ReusedThreads().submit(run, body()),
    "thread_per_call": lambda: ThreadPerCall().submit(run, body()),
}

threading.Thread(target=SCENES[sys.argv[1]], daemon=True).start()
if not INSIDE.wait(20):
    sys.exit("the thread never got inside the run")
print("main ends", flush=True)
