"""The limits that end a test whose program grows without an end, in force around every test.

The doeff VM carries them (``run_limits`` of ``doeff_core_effects._run_limits``): how deep programs may nest, and how
many fibers a run may hold. Their defaults are far above what any test holds, so there is nothing for a repo to choose
and no setting to forget: a repo that never configured this plugin is covered like the others. A doeff too old to carry
them is named once at the end of the run.
"""

from collections.abc import Callable, Generator
from contextlib import AbstractContextManager
from dataclasses import dataclass

import pytest


@dataclass(frozen=True)
class DefaultRunLimits:
    """The limits at their defaults, in force inside the block that ``block`` opens."""

    block: Callable[[], AbstractContextManager[object]]


@dataclass(frozen=True)
class NoRunLimits:
    """This doeff cannot set the limits, for ``reason``."""

    reason: str


def _seen_to_work(block: Callable[[], AbstractContextManager[object]]) -> DefaultRunLimits:
    """The limits that ``block`` sets, tried once: a doeff-vm extension older than them refuses only when they are set."""
    with block():
        return DefaultRunLimits(block)


def read_run_limits() -> DefaultRunLimits | NoRunLimits:
    """Look up limits that work in the installed doeff."""
    try:
        from doeff_core_effects._run_limits import run_limits

        limits: DefaultRunLimits | NoRunLimits = _seen_to_work(run_limits)
    except ImportError as error:
        limits = NoRunLimits(str(error))
    return limits


_LIMITS_KEY = pytest.StashKey[DefaultRunLimits | NoRunLimits]()


@pytest.hookimpl(wrapper=True)
def pytest_runtest_protocol(item: pytest.Item) -> Generator[None, object, object]:
    """Keep the limits in force from the test's setup to its teardown."""
    if _LIMITS_KEY not in item.config.stash:
        item.config.stash[_LIMITS_KEY] = read_run_limits()
    match item.config.stash[_LIMITS_KEY]:
        case NoRunLimits():
            return (yield)
        case DefaultRunLimits(block=block):
            with block():
                return (yield)


def pytest_terminal_summary(terminalreporter: pytest.TerminalReporter, config: pytest.Config) -> None:
    """Say in one line why the tests ran without the limits."""
    match config.stash.get(_LIMITS_KEY, None):
        case NoRunLimits(reason=reason):
            terminalreporter.line(f"no test had a limit on how much its program may grow: {reason}")
