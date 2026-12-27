"""Doorbell.wait_for — woken by the change, never by a clock tick, and nothing is left hanging."""

import threading
import time
from collections.abc import Callable

import pytest
from doeff_core_effects import Cancel, Gather, Spawn, scheduled
from doeff_time import Delay, DelayEffect, Doorbell, GetTime, sim_time_handler, sync_time_handler
from time_test_support import listen, run_with_handlers, sim_time

from doeff import do, run


def _on_the_virtual_clock(program):
    return run_with_handlers(sim_time_handler(start_time=sim_time(0.0))(program))


@do
def _change_and_ring(doorbell: Doorbell, change: Callable[[], None], at: float):
    yield Delay(at)
    change()
    doorbell.ring()


@do
def _timed(doorbell: Doorbell, ready: Callable[[], bool], seconds: float):
    answer = yield doorbell.wait_for(ready, seconds)
    now = yield GetTime()
    return answer, now


def test_the_wait_ends_when_the_state_changes_and_ignores_rings_that_change_nothing() -> None:
    @do
    def _program():
        doorbell, state = Doorbell(), set()
        yield Spawn(_change_and_ring(doorbell, lambda: state.add("other"), 1.0))
        yield Spawn(_change_and_ring(doorbell, lambda: state.add("mine"), 2.0))
        return (yield _timed(doorbell, lambda: "mine" in state, 5.0))

    assert _on_the_virtual_clock(_program()) == (True, sim_time(2.0))


def test_a_wait_whose_state_never_changes_ends_at_the_deadline() -> None:
    assert _on_the_virtual_clock(_timed(Doorbell(), lambda: False, 5.0)) == (False, sim_time(5.0))


def test_a_state_that_already_holds_is_answered_at_once() -> None:
    assert _on_the_virtual_clock(_timed(Doorbell(), lambda: True, 5.0)) == (True, sim_time(0.0))


def test_one_ring_wakes_every_waiter() -> None:
    @do
    def _program():
        doorbell, state = Doorbell(), set()
        waits = []
        for _ in range(3):
            waits = [*waits, (yield Spawn(_timed(doorbell, lambda: "up" in state, 5.0)))]
        yield Spawn(_change_and_ring(doorbell, lambda: state.add("up"), 1.0))
        return (yield Gather(*waits))

    assert list(_on_the_virtual_clock(_program())) == [(True, sim_time(1.0))] * 3


def test_a_change_between_the_first_read_and_the_hanging_is_not_missed() -> None:
    doorbell, reads = Doorbell(), []

    def ready() -> bool:
        reads.append(None)
        if len(reads) == 1:
            doorbell.ring()  # the change comes right after this read: nobody hangs a bell yet
            return False
        return True

    assert _on_the_virtual_clock(_timed(doorbell, ready, 5.0)) == (True, sim_time(0.0))


def test_a_ring_from_another_thread_wakes_the_wait_on_the_real_clock_without_a_tick() -> None:
    doorbell, state = Doorbell(), set()

    def change() -> None:
        state.add("up")
        doorbell.ring()

    timer = threading.Timer(0.05, change)
    timer.start()
    started = time.monotonic()
    answer, delays = run(
        scheduled(sync_time_handler()(listen(doorbell.wait_for(lambda: "up" in state, 30.0), types=(DelayEffect,))))
    )
    assert answer is True
    assert time.monotonic() - started < 10.0
    assert delays == []


@pytest.mark.parametrize("ending", ["deadline", "change", "cancel", "error"])
def test_a_wait_that_ended_leaves_no_bell_behind(ending: str) -> None:
    doorbell, state = Doorbell(), set()

    def ready() -> bool:
        if "broken" in state:
            raise RuntimeError("the state cannot be read")
        return "up" in state

    @do
    def _program():
        waiting = yield Spawn(doorbell.wait_for(ready, 5.0))
        yield Delay(1.0)
        waited = doorbell.waiting
        if ending == "cancel":
            yield Cancel(waiting)
        elif ending != "deadline":
            word = "up" if ending == "change" else "broken"
            yield _change_and_ring(doorbell, lambda: state.add(word), 0.0)
        yield Delay(10.0)
        return waited

    assert _on_the_virtual_clock(_program()) == 1
    assert doorbell.waiting == 0
