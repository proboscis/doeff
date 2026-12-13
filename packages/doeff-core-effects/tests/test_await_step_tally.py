"""The opt-in step tally of the Await bridge: per coroutine name, the Awaits, steps and thread CPU seconds.

- Off (the default): the book stays empty and the answer is the same.
- On: a coroutine that suspends three times on ``asyncio.sleep(0)`` is one Await of four steps.
- A coroutine's exception reaches the caller unchanged and is still tallied.
- An Await cancelled before it started raises no "never awaited" warning.
- ``_take_await_step_tally`` empties the book.

CPU seconds depend on the clock, so only ``>= 0`` is checked.
"""

from __future__ import annotations

import asyncio
import gc
import threading
import warnings
from collections.abc import Iterator
from typing import Any

import pytest
from doeff_core_effects import (
    AwaitStepTally,
    Cancel,
    CloseAwaitStepTally,
    CreateExternalPromise,
    OpenAwaitStepTally,
    Spawn,
    Wait,
    scheduled,
)
from doeff_core_effects._handlers import (
    _get_await_bridge_loop,  # pyright: ignore[reportPrivateUsage]
    _set_await_step_tally,  # pyright: ignore[reportPrivateUsage]
    _take_await_step_tally,  # pyright: ignore[reportPrivateUsage]
    _await_step_tally_enabled,  # pyright: ignore[reportPrivateUsage]
    await_handler,
    await_step_tally_handler,
)

from doeff import Await, do
from doeff import run as doeff_run
from doeff.program import handler as _program_handler

RUN_TIMEOUT_SECONDS = 10


def _run(program: Any) -> Any:
    return doeff_run(scheduled(_program_handler(await_handler)(program)))


@pytest.fixture(autouse=True)
def _clean_tally() -> Iterator[None]:
    _set_await_step_tally(False)
    _take_await_step_tally()
    yield
    _set_await_step_tally(False)
    _take_await_step_tally()


async def _three_sleeps() -> str:
    await asyncio.sleep(0)
    await asyncio.sleep(0)
    await asyncio.sleep(0)
    return "done"


async def _fails() -> None:
    await asyncio.sleep(0)
    raise ValueError("boom")


def _await_once(coroutine: Any):
    @do
    def body():
        return (yield Await(coroutine))

    return body()


def test_tally_helpers_are_not_exported_at_root() -> None:
    import doeff_core_effects

    # The plain functions stay private; the way in is the effects and the handler.
    for name in ("set_await_step_tally", "take_await_step_tally"):
        assert not hasattr(doeff_core_effects, name)
    for name in (
        "AwaitStepTally",
        "AwaitStepTallyBook",
        "OpenAwaitStepTally",
        "CloseAwaitStepTally",
        "await_step_tally_handler",
    ):
        assert hasattr(doeff_core_effects, name)


def _open_awaits_close(coroutine: Any, *, raises: bool = False):
    @do
    def body():
        book = yield OpenAwaitStepTally()
        try:
            yield Await(coroutine)
            if raises:
                raise RuntimeError("body failed")
        finally:
            yield CloseAwaitStepTally()
        return book

    return body()


def _run_with_tally_handler(program: Any) -> Any:
    return doeff_run(scheduled(_program_handler(await_handler)(_program_handler(await_step_tally_handler)(program))))


def test_the_effects_turn_the_tally_on_and_off_and_the_book_reads_it() -> None:
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    # Closed again after the body.
    assert _await_step_tally_enabled() is False
    rows = book.take()
    assert [(row.name, row.awaits, row.steps) for row in rows] == [("_three_sleeps", 1, 4)]
    assert isinstance(rows[0], AwaitStepTally)
    assert book.take() == ()


def test_the_tally_is_off_after_a_failing_body() -> None:
    with pytest.raises(RuntimeError, match="body failed"):
        _run_with_tally_handler(_open_awaits_close(_three_sleeps(), raises=True))
    assert _await_step_tally_enabled() is False


def test_the_book_is_emptied_by_each_take() -> None:
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    assert len(book.take()) == 1
    assert book.take() == ()
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    assert [(row.awaits, row.steps) for row in book.take()] == [(1, 4)]


def test_off_leaves_the_book_empty_and_the_answer_unchanged() -> None:
    assert _run(_await_once(_three_sleeps())) == "done"
    assert _take_await_step_tally() == ()


def test_on_counts_one_await_and_four_steps() -> None:
    _set_await_step_tally(True)
    assert _run(_await_once(_three_sleeps())) == "done"
    rows = _take_await_step_tally()
    assert len(rows) == 1
    row = rows[0]
    assert row.name.endswith("_three_sleeps")
    assert (row.awaits, row.steps) == (1, 4)
    assert row.cpu_seconds >= 0


def test_exception_reaches_the_caller_and_is_tallied() -> None:
    _set_await_step_tally(True)
    with pytest.raises(ValueError, match="boom"):
        _run(_await_once(_fails()))
    rows = _take_await_step_tally()
    assert [(r.awaits, r.steps) for r in rows] == [(1, 2)]
    assert rows[0].name.endswith("_fails")
    assert rows[0].cpu_seconds >= 0


def test_cancel_before_start_raises_no_never_awaited_warning() -> None:
    _set_await_step_tally(True)
    loop_busy = threading.Event()
    release_loop = threading.Event()
    _get_await_bridge_loop().call_soon_threadsafe(
        lambda: (loop_busy.set(), release_loop.wait(RUN_TIMEOUT_SECONDS))
    )
    assert loop_busy.wait(RUN_TIMEOUT_SECONDS)

    @do
    def worker(parked):
        parked.complete(None)
        return (yield Await(_three_sleeps()))

    @do
    def body():
        parked = yield CreateExternalPromise()
        task = yield Spawn(worker(parked))
        yield Wait(parked.future)
        yield Cancel(task)
        release_loop.set()
        return "requested"

    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        try:
            assert _run(body()) == "requested"
        finally:
            release_loop.set()
        asyncio.run_coroutine_threadsafe(asyncio.sleep(0), _get_await_bridge_loop()).result(
            RUN_TIMEOUT_SECONDS
        )
        gc.collect()
    assert [w for w in caught if "never awaited" in str(w.message)] == []
    assert all(row.steps == 0 or row.steps >= 1 for row in _take_await_step_tally())


def test_take_empties_the_book() -> None:
    _set_await_step_tally(True)
    _run(_await_once(_three_sleeps()))
    assert len(_take_await_step_tally()) == 1
    assert _take_await_step_tally() == ()
