"""Check that ``SubscriberQueue.count`` does not walk the queue.

An event loop that asks several ``CountQueued`` per event over a queue of hundreds of signals pays the queue length on
every event when the count walks the queue, so draining the queue becomes quadratic in its length.

- ``count`` reads the queue zero times, for a queue of 50 or 500 signals alike.
- After places, merges, takes and take-alls, ``count`` still equals counting the queued signals one by one (subtypes
  included — the same ``isinstance`` answer as before).

Counterexample: returning ``count`` to ``sum(1 for event in self._pending if isinstance(event, wanted))`` reads the queue
once per call and fails the first test.
"""

from collections.abc import Iterator
from dataclasses import dataclass

from doeff_events import TimerFired
from doeff_events._handlers.memory import SubscriberQueue


@dataclass(frozen=True)
class Rang:
    """A signal that is never merged."""

    room: str


@dataclass(frozen=True)
class LoudRang(Rang):
    """A subtype of ``Rang`` (counted when ``Rang`` is asked)."""


@dataclass(frozen=True)
class Changed:
    """A mergeable signal: same type and fields apart from ``keys`` become one in the queue."""

    keys: tuple[str, ...]
    table: str


class _CountedList(list[object]):
    """The queue's list, counting how many times it is walked from the head."""

    walks = 0

    def __iter__(self) -> Iterator[object]:
        _CountedList.walks += 1
        return super().__iter__()


def _queue_of(n: int) -> SubscriberQueue:
    """A queue of ``n`` signals (half ``Rang``, half ``LoudRang``) whose list counts its walks."""
    queue = SubscriberQueue((Rang, Changed, TimerFired))
    object.__setattr__(queue, "_pending", _CountedList())
    for i in range(n):
        queue.offer(LoudRang(f"r{i}") if i % 2 else Rang(f"r{i}"))
    return queue


def test_count_does_not_walk_the_queue() -> None:
    for n in (50, 500):
        queue = _queue_of(n)
        _CountedList.walks = 0
        assert queue.count((Rang,)) == n
        assert queue.count((LoudRang,)) == n // 2
        assert queue.count((Changed, TimerFired)) == 0
        assert _CountedList.walks == 0, (n, _CountedList.walks)


def test_count_matches_the_queue_after_places_merges_and_takes() -> None:
    queue = SubscriberQueue((Rang, Changed, TimerFired))
    for i in range(6):
        queue.offer(LoudRang(f"r{i}") if i % 2 else Rang(f"r{i}"))
    queue.offer(Changed(("a",), "t"))
    queue.offer(Changed(("b",), "t"))  # merged into the first one
    queue.offer(Changed(("c",), "u"))
    queue.offer(TimerFired("deadline"))
    assert (queue.count((Rang,)), queue.count((LoudRang,)), queue.count((Changed,)), queue.count((TimerFired,))) == (6, 3, 2, 1)
    queue.take((LoudRang,))
    queue.take((TimerFired,))
    assert (queue.count((Rang,)), queue.count((LoudRang,)), queue.count((TimerFired,))) == (5, 2, 0)
    assert len(queue.take_all((Changed,))) == 2
    queue.offer(Changed(("d",), "t"))
    assert (queue.count((Changed,)), queue.count((Rang, Changed))) == (1, 6)
    drained = queue.take_all((Rang, Changed))
    assert len(drained) == 6
    assert queue.count((Rang, Changed, TimerFired)) == 0
