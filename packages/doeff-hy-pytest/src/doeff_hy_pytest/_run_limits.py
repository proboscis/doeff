"""The limits that end a test whose program grows without an end, armed around every test.

The doeff VM carries them (``arm_run_limits`` of ``doeff_core_effects._scheduler``): how deep programs may nest, and how
many fibers a run may hold. Their defaults are far above what any test holds, so there is nothing for a repo to choose
and no setting to forget: a repo that never configured this plugin is covered like the others. A doeff too old to carry
them is named once at the end of the run.
"""

from collections.abc import Callable, Generator
from dataclasses import dataclass

import pytest


@dataclass(frozen=True)
class RunLimitSwitch:
    """The VM's switch for the limits: ``arm`` sets them at their defaults, ``disarm`` removes them."""

    arm: Callable[[], object]
    disarm: Callable[[], None]


@dataclass(frozen=True)
class NoRunLimitSwitch:
    """This doeff cannot arm the limits, for ``reason``."""

    reason: str


def read_run_limit_switch() -> RunLimitSwitch | NoRunLimitSwitch:
    """Look up the switch, and try it once: a doeff-vm extension older than the limits refuses only when they are armed."""
    try:
        import doeff_core_effects._scheduler as scheduler

        switch = RunLimitSwitch(scheduler.arm_run_limits, scheduler.disarm_run_limits)
        switch.arm()
        switch.disarm()
    except (ImportError, AttributeError) as error:
        return NoRunLimitSwitch(str(error))
    return switch


_SWITCH_KEY = pytest.StashKey[RunLimitSwitch | NoRunLimitSwitch]()


@pytest.hookimpl(wrapper=True)
def pytest_runtest_protocol(item: pytest.Item) -> Generator[None, object, object]:
    """Arm the limits before the test's setup and remove them after its teardown."""
    if _SWITCH_KEY not in item.config.stash:
        item.config.stash[_SWITCH_KEY] = read_run_limit_switch()
    switch = item.config.stash[_SWITCH_KEY]
    if isinstance(switch, NoRunLimitSwitch):
        return (yield)
    switch.arm()
    try:
        return (yield)
    finally:
        switch.disarm()


def pytest_terminal_summary(terminalreporter: pytest.TerminalReporter, config: pytest.Config) -> None:
    """Say in one line that the tests ran without the limits, and why."""
    match config.stash.get(_SWITCH_KEY, None):
        case NoRunLimitSwitch(reason=reason):
            terminalreporter.line(f"no test had a limit on how much its program may grow: {reason}")
