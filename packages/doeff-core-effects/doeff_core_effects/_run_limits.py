"""The limits that end by name a run which grows without an end.

A program that keeps calling itself wakes no task, so the scheduler's step budget never sees it, and its frames are on
the heap, so Python's recursion limit does not either. The VM counts what the run holds instead. No limit is armed unless
someone asks (production runs are unchanged); doeff-hy-pytest arms the defaults around every test.
"""

from collections.abc import Callable
from dataclasses import dataclass

from doeff._vm import native


class RecursionDepthExceeded(BaseException):
    """Raised by the VM when programs nest deeper than the armed limit: a program that keeps calling itself.

    Such a program wakes no task, so the step budget never sees it; its frames are on the heap, so
    Python's recursion limit does not either, and it would grow until the process is out of memory.
    ``arm_run_limits`` sets this limit.

    A ``BaseException`` for the same reason as ``StepBudgetExceeded``. It ends the run: no program is
    given the error to catch. ``depth`` is the number of program frames on the fiber that passed
    ``limit``; ``place`` is the innermost call as (function, file, line), or None when no frame has a
    source location.
    """

    def __init__(self, depth: int, limit: int, place: tuple[str, str, int] | None) -> None:
        """The error for a fiber of ``depth`` frames, whose message names the limit with the innermost call."""
        self.depth = depth
        self.limit = limit
        self.place = place
        where = "" if place is None else f", innermost call {place[0]} at {place[1]}:{place[2]}"
        super().__init__(
            f"recursion depth exceeded: {depth} program frames nested without returning, limit {limit}{where}"
        )


class LiveFibersExceeded(BaseException):
    """Raised by the VM when a run holds more fibers at a time than the armed limit.

    The VM starts a fiber for each handler a program installs and one for its body, and frees them when
    the body returns. A program that calls itself under a handler of its own therefore never nests deep on
    one fiber (``RecursionDepthExceeded`` does not see it), and a program that keeps starting tasks which
    never end holds the fibers of all of them. ``arm_run_limits`` sets this limit.

    A ``BaseException`` that ends the run, like ``RecursionDepthExceeded``. ``live`` is the number of
    fibers when the run passed ``limit``; ``place`` is the innermost call as (function, file, line), or None
    when no frame has a source location, as in a task that is only starting.
    """

    def __init__(self, live: int, limit: int, place: tuple[str, str, int] | None) -> None:
        """The error for a run that holds ``live`` fibers, whose message names the limit with the innermost call."""
        self.live = live
        self.limit = limit
        self.place = place
        where = "" if place is None else f", innermost call {place[0]} at {place[1]}:{place[2]}"
        super().__init__(
            f"live fibers exceeded: {live} fibers held at a time, limit {limit}{where} "
            "(a program that calls itself under a handler of its own, or tasks that are started and never end)"
        )


# How deep programs may nest while the run limits are armed, unless the caller says otherwise. The deepest
# test measured nests 4,864 frames; 100,000 frames of a contracted ``defk`` take about 135 MiB.
DEFAULT_RECURSION_DEPTH = 100_000

# How many fibers a run may hold while the run limits are armed, unless the caller says otherwise. The most any
# test measured holds is 22,311; 200,000 fibers of a recursion through handlers take about 240 MiB.
DEFAULT_LIVE_FIBERS = 200_000


@dataclass(frozen=True)
class RunLimits:
    """How much a run may hold while it grows: ``recursion_depth`` program frames nested on one fiber, ``live_fibers`` fibers at a time."""

    recursion_depth: int
    live_fibers: int


def arm_run_limits(
    recursion_depth: int = DEFAULT_RECURSION_DEPTH, live_fibers: int = DEFAULT_LIVE_FIBERS
) -> RunLimits:
    """Arm the VM's limits that end by name a run which grows without an end.

    The VM fails a run that nests programs deeper than ``recursion_depth`` (``RecursionDepthExceeded``), or
    that holds more than ``live_fibers`` fibers at a time (``LiveFibersExceeded``). The defaults are far above
    what any test holds, so they need no choice by the caller, unlike the step budget.
    """
    if recursion_depth <= 0:
        raise ValueError(f"recursion depth must be a positive number of program frames, got {recursion_depth}")
    if live_fibers <= 0:
        raise ValueError(f"live fibers must be a positive number of fibers, got {live_fibers}")
    _vm_run_limits_switch()(((recursion_depth, RecursionDepthExceeded), (live_fibers, LiveFibersExceeded)))
    return RunLimits(recursion_depth=recursion_depth, live_fibers=live_fibers)


def disarm_run_limits() -> None:
    """Remove the limits ``arm_run_limits`` set."""
    _vm_run_limits_switch()(None)


_VmRunLimits = tuple[tuple[int, type[RecursionDepthExceeded]], tuple[int, type[LiveFibersExceeded]]]


def _vm_run_limits_switch() -> Callable[[_VmRunLimits | None], None]:
    """The VM's limits on nested program frames and on live fibers.

    Refuses with an ImportError when the Rust extension is too old to carry the limits, like
    the step budget's switch: limits that are silently not set would let the run they
    are meant to stop go on.
    """
    try:
        return native._set_run_limits
    except AttributeError as error:
        raise ImportError(
            "the run limits need a doeff_vm extension that carries them "
            "(_set_run_limits): rebuild the Rust extension (`make sync` in a doeff "
            "checkout, or reinstall doeff-vm)"
        ) from error
