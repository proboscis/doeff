"""The opt-in step tally of the Await bridge: per coroutine name, the Awaits, steps and thread CPU seconds.

- Off (the default): the book stays empty and the answer is the same.
- On: a coroutine that suspends three times on ``asyncio.sleep(0)`` is one Await of four steps.
- A coroutine's exception reaches the caller unchanged and is still tallied.
- An Await cancelled before it started raises no "never awaited" warning.
- ``AwaitStepTallyBook.take`` empties the book.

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
    AwaitStepTallyBook,
    Cancel,
    CloseAwaitStepTally,
    CreateExternalPromise,
    OpenAwaitStepTally,
    Spawn,
    Wait,
    await_handler,
    await_step_tally_handler,
    scheduled,
)
from doeff_core_effects._handlers import (
    _get_await_bridge_loop,  # pyright: ignore[reportPrivateUsage]
)

from doeff import Await, do
from doeff import run as doeff_run
from doeff.program import handler as _program_handler

RUN_TIMEOUT_SECONDS = 10


def _run(program: Any) -> Any:
    return doeff_run(scheduled(_program_handler(await_handler)(program)))


def _run_with_tally_handler(program: Any) -> Any:
    return doeff_run(scheduled(_program_handler(await_handler)(_program_handler(await_step_tally_handler)(program))))


@do
def _open_only():
    return (yield OpenAwaitStepTally())


@do
def _close_only():
    yield CloseAwaitStepTally()


def _open_book() -> AwaitStepTallyBook:
    """Turn the tally on through the public effect; it stays on until ``_close_tally``."""
    return _run_with_tally_handler(_open_only())


def _close_tally() -> None:
    _run_with_tally_handler(_close_only())


@pytest.fixture(autouse=True)
def _clean_tally() -> Iterator[None]:
    _open_book().take()
    _close_tally()
    yield
    _close_tally()
    _open_book().take()
    _close_tally()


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


def test_the_effects_turn_the_tally_on_and_off_and_the_book_reads_it() -> None:
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    rows = book.take()
    assert [(row.name, row.awaits, row.steps) for row in rows] == [("_three_sleeps", 1, 4)]
    assert isinstance(rows[0], AwaitStepTally)
    assert book.take() == ()
    # Closed again after the body: a later Await is not tallied.
    assert _run(_await_once(_three_sleeps())) == "done"
    assert book.take() == ()


def test_the_tally_is_off_after_a_failing_body() -> None:
    book = _open_book()
    _close_tally()
    with pytest.raises(RuntimeError, match="body failed"):
        _run_with_tally_handler(_open_awaits_close(_three_sleeps(), raises=True))
    # The failing body's own Await was tallied; once it is taken, nothing more is gathered.
    assert len(book.take()) == 1
    assert _run(_await_once(_three_sleeps())) == "done"
    assert book.take() == ()


def test_the_book_is_emptied_by_each_take() -> None:
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    assert len(book.take()) == 1
    assert book.take() == ()
    book = _run_with_tally_handler(_open_awaits_close(_three_sleeps()))
    assert [(row.awaits, row.steps) for row in book.take()] == [(1, 4)]


def test_off_leaves_the_book_empty_and_the_answer_unchanged() -> None:
    book = _open_book()
    _close_tally()
    assert _run(_await_once(_three_sleeps())) == "done"
    assert book.take() == ()


def test_on_counts_one_await_and_four_steps() -> None:
    book = _open_book()
    assert _run(_await_once(_three_sleeps())) == "done"
    rows = book.take()
    assert len(rows) == 1
    row = rows[0]
    assert row.name.endswith("_three_sleeps")
    assert (row.awaits, row.steps) == (1, 4)
    assert row.cpu_seconds >= 0


def test_exception_reaches_the_caller_and_is_tallied() -> None:
    book = _open_book()
    with pytest.raises(ValueError, match="boom"):
        _run(_await_once(_fails()))
    rows = book.take()
    assert [(r.awaits, r.steps) for r in rows] == [(1, 2)]
    assert rows[0].name.endswith("_fails")
    assert rows[0].cpu_seconds >= 0


def test_cancel_before_start_raises_no_never_awaited_warning() -> None:
    book = _open_book()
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
    assert all(row.steps == 0 or row.steps >= 1 for row in book.take())


def test_take_empties_the_book() -> None:
    book = _open_book()
    _run(_await_once(_three_sleeps()))
    assert len(book.take()) == 1
    assert book.take() == ()


def test_a_cancelled_timed_await_does_not_keep_its_error_in_its_frame() -> None:
    """An error thrown into the inner awaitable and raised back out is not held by the awaitable's frame.

    Failure case: keeping the thrown error in a local of ``_StepTimedAwaitable.__await__`` makes
    error -> traceback -> frame -> error a cycle per cancelled Await, which only the cycle
    collector frees (about 22 objects each — 200,000 objects per collection on a busy process).
    The frame is read directly: counting garbage with gc.collect does not work under pytest.
    """
    from types import FrameType

    from doeff_core_effects._handlers import (
        _StepTimedAwaitable,  # pyright: ignore[reportPrivateUsage]
    )

    async def waits_forever(started: asyncio.Future[None]) -> None:
        started.set_result(None)
        await asyncio.get_running_loop().create_future()

    async def cancelled_error() -> BaseException:
        started: asyncio.Future[None] = asyncio.get_running_loop().create_future()
        task = asyncio.ensure_future(_StepTimedAwaitable(waits_forever(started)))
        await started
        task.cancel()
        try:
            await task
        except asyncio.CancelledError as error:
            return error
        raise AssertionError("the cancelled Await finished")

    error = asyncio.run(cancelled_error())
    frames: list[FrameType] = []
    tb = error.__traceback__
    while tb is not None:
        if tb.tb_frame.f_code.co_name == "__await__":
            frames.append(tb.tb_frame)
        tb = tb.tb_next
    assert frames, "the traceback does not pass through _StepTimedAwaitable.__await__"
    assert not any(value is error for frame in frames for value in frame.f_locals.values())
