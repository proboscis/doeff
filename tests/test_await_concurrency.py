"""Test: are Await effects actually concurrent under Spawn+Gather?

並行かどうかは実時間でなく、同時に sleep 中の task 数の最大で判じる
(直列なら最大が 1 になる。実時間は machine の負荷で伸びるため使わない)。
"""

from __future__ import annotations

import asyncio

import pytest

from doeff import (
    AcquireSemaphore,
    Await,
    CreateSemaphore,
    Gather,
    ReleaseSemaphore,
    Spawn,
    do,
)
from tests._run_helpers import run_with_defaults

# REMOVED: from doeff_core_effects._handlers import sqlite_cache_handler

# All 3 tests check in real time that Await runs concurrently on a real asyncio loop (#2882).
pytestmark = pytest.mark.realtime


class _SleepTracker:
    """今 sleep 中の task 数と、その最大を数える(test ごとに新しく作る)。"""

    def __init__(self) -> None:
        self.mut_current = 0
        self.mut_max_concurrent = 0

    def enter(self) -> None:
        self.mut_current += 1
        self.mut_max_concurrent = max(self.mut_max_concurrent, self.mut_current)

    def exit(self) -> None:
        self.mut_current -= 1


async def _async_sleep(duration: float, tracker: _SleepTracker | None = None) -> str:
    if tracker is not None:
        tracker.enter()
    try:
        await asyncio.sleep(duration)
    finally:
        if tracker is not None:
            tracker.exit()
    return "done"


@do
def _sleep_task(i: int, duration: float, tracker: _SleepTracker | None = None):
    result = yield Await(_async_sleep(duration, tracker))
    return f"{i}:{result}"


@do
def _spawn_gather_n(n: int, duration: float, tracker: _SleepTracker | None = None):
    tasks = []
    for i in range(n):
        t = yield Spawn(_sleep_task(i, duration, tracker))
        tasks.append(t)
    return list((yield Gather(*tasks)))


def test_10_tasks_are_concurrent():
    """10 tasks sleeping 0.5s each. 並行なら同時に sleep 中の最大が 10、直列なら 1。"""
    n = 10
    tracker = _SleepTracker()

    r = run_with_defaults(_spawn_gather_n(n, 0.5, tracker))

    assert r.is_ok(), f"Failed: {r.error}"
    assert len(r.value) == n
    assert tracker.mut_max_concurrent == n, (
        f"Tasks appear serial! max concurrent sleepers={tracker.mut_max_concurrent}, expected {n}"
    )


def test_50_tasks_are_concurrent():
    """50 tasks sleeping 0.5s. 並行なら同時に sleep 中の最大が 50、直列なら 1。"""
    n = 50
    tracker = _SleepTracker()

    r = run_with_defaults(_spawn_gather_n(n, 0.5, tracker))

    assert r.is_ok(), f"Failed: {r.error}"
    assert len(r.value) == n
    assert tracker.mut_max_concurrent == n, (
        f"Tasks appear serial! max concurrent sleepers={tracker.mut_max_concurrent}, expected {n}"
    )


# --- With cache() --- (REMOVED: cache decorator no longer available)

# REMOVED: @cache(lifecycle="persistent")
@do
def _cached_sleep_task(i: int, duration: float):
    result = yield Await(_async_sleep(duration))
    return f"{i}:{result}"


@do
def _spawn_gather_cached_n(n: int, duration: float):
    tasks = []
    for i in range(n):
        t = yield Spawn(_cached_sleep_task(i, duration))
        tasks.append(t)
    return list((yield Gather(*tasks)))




# --- With semaphore (like throttled_gather) ---

@do
def _throttled_sleep_task(i: int, duration: float, semaphore, tracker: _SleepTracker | None = None):
    yield AcquireSemaphore(semaphore)
    result = yield Await(_async_sleep(duration, tracker))
    yield ReleaseSemaphore(semaphore)
    return f"{i}:{result}"


@do
def _spawn_gather_throttled(n: int, duration: float, concurrency: int, tracker: _SleepTracker | None = None):
    sem = yield CreateSemaphore(concurrency)
    tasks = []
    for i in range(n):
        t = yield Spawn(_throttled_sleep_task(i, duration, sem, tracker))
        tasks.append(t)
    return list((yield Gather(*tasks)))


def test_20_tasks_with_semaphore_concurrency_10():
    """20 tasks, sem=10, sleep 0.5s. 同時に sleep 中の最大がちょうど 10(越えず、届く)。"""
    n = 20
    concurrency = 10
    tracker = _SleepTracker()

    r = run_with_defaults(_spawn_gather_throttled(n, 0.5, concurrency, tracker))

    assert r.is_ok(), f"Failed: {r.error}"
    assert len(r.value) == n
    assert tracker.mut_max_concurrent <= concurrency, (
        f"Semaphore exceeded! max concurrent sleepers={tracker.mut_max_concurrent} > {concurrency}"
    )
    assert tracker.mut_max_concurrent == concurrency, (
        f"Throttled tasks not concurrent within batch! max concurrent sleepers={tracker.mut_max_concurrent}, expected {concurrency}"
    )


# --- cache + semaphore (matches real pipeline) ---

@do
def _cached_throttled_sleep(i: int, duration: float, semaphore):
    yield AcquireSemaphore(semaphore)
    result = yield _cached_sleep_task(i, duration)
    yield ReleaseSemaphore(semaphore)
    return result


@do
def _spawn_gather_cached_throttled(n: int, duration: float, concurrency: int):
    sem = yield CreateSemaphore(concurrency)
    tasks = []
    for i in range(n):
        t = yield Spawn(_cached_throttled_sleep(i, duration, sem))
        tasks.append(t)
    return list((yield Gather(*tasks)))
