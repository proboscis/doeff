"""The limits that end a test which never finishes by itself.

The doeff scheduler and VM carry the limits (``arm_step_budget`` of ``doeff_core_effects._scheduler``): how many steps a
run may take, and, in a newer doeff, how much it may hold while it grows. ``_budget`` arms them around the call of a Hy test judged by steps.
A test they are not armed for can spin or grow until the machine stops it, so the end of the run says how many tests
that was and why.
"""

from collections import Counter
from collections.abc import Callable
from dataclasses import dataclass


@dataclass(frozen=True)
class SchedulerStepGuard:
    """Hook for the doeff scheduler's step cap (``arm_step_budget`` /
    ``disarm_step_budget`` in ``doeff_core_effects._scheduler`` — #3143). While armed, a run that tries to wake a task past the cap is dropped with ``StepBudgetExceeded``."""

    arm: Callable[[int], object]
    disarm: Callable[[], None]


@dataclass(frozen=True)
class NoSchedulerStepGuard:
    """The scheduler has no step-cap hook (with a reason — cannot import, or a version older than the hook). The in-flight cap is not armed."""

    reason: str


StepGuard = SchedulerStepGuard | NoSchedulerStepGuard


def read_step_guard() -> StepGuard:
    """Look up the scheduler step-cap hook once at session start (this plugin does not depend on doeff, so if absent it simply does not arm)."""
    try:
        import doeff_core_effects._scheduler as scheduler
    except ImportError as exc:
        return NoSchedulerStepGuard(f"cannot import doeff_core_effects._scheduler: {exc}")
    arm = getattr(scheduler, "arm_step_budget", None)
    disarm = getattr(scheduler, "disarm_step_budget", None)
    if arm is None or disarm is None:
        return NoSchedulerStepGuard("doeff_core_effects._scheduler has no arm_step_budget (version older than the step-cap hook)")
    return SchedulerStepGuard(arm, disarm)


@dataclass(frozen=True)
class MissingLimit:
    """A test's call ran without one of the limits, for ``reason``."""

    reason: str


@dataclass(frozen=True)
class ArmedCall:
    """The limits to arm around this test's call, with the step cap at ``steps``."""

    guard: SchedulerStepGuard
    steps: int

    def arm(self) -> MissingLimit | None:
        """Arm the limits this doeff carries.

        The answer is the one it is too old to carry, or None when it carries all of them.
        """
        budget = self.guard.arm(self.steps)
        if not hasattr(budget, "recursion_depth"):
            return MissingLimit("only the step cap is armed (doeff older than the recursion limit)")
        if not hasattr(budget, "live_fibers"):
            return MissingLimit("no limit on live fibers is armed (doeff older than that limit)")
        return None

    def disarm(self) -> None:
        """Remove the limits after the call."""
        self.guard.disarm()


@dataclass(frozen=True)
class UnarmedCall:
    """No limit is armed around this test's call, for ``reason``."""

    reason: str

    def arm(self) -> MissingLimit:
        """Answer why nothing is armed."""
        return MissingLimit(self.reason)

    def disarm(self) -> None:
        """Leave the limits as they are: none was armed."""


CallArming = ArmedCall | UnarmedCall


def missing_limits_line(missing: Counter[MissingLimit]) -> str | None:
    """The one line on the tests that ran without all of the limits, the most common reason first (None when every test had them)."""
    if not missing:
        return None
    named = "; ".join(f"{limit.reason} ({count})" for limit, count in missing.most_common())
    return f"tests that ran without all runaway limits: {missing.total()}: {named}"
