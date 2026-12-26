"""The step cap that ends a test which spins without an end.

The doeff scheduler carries it (``arm_step_budget`` of ``doeff_core_effects._scheduler``). How many steps are too many
differs by repo, so ``_budget`` arms it only around the call of a Hy test judged by steps. A test it is not armed for can
spin until the machine stops it, so the end of the run says how many tests that was and why. (A test that grows without
an end is stopped without any setting: ``_run_limits``.)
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
class MissingStepCap:
    """A test's call ran without the step cap, for ``reason``."""

    reason: str


@dataclass(frozen=True)
class ArmedCall:
    """The step cap to arm around this test's call, at ``steps``."""

    guard: SchedulerStepGuard
    steps: int

    def arm(self) -> None:
        """Arm the cap."""
        self.guard.arm(self.steps)

    def disarm(self) -> None:
        """Remove the cap after the call."""
        self.guard.disarm()


@dataclass(frozen=True)
class UnarmedCall:
    """No step cap is armed around this test's call, for ``reason``."""

    reason: str

    def arm(self) -> MissingStepCap:
        """Answer why nothing is armed."""
        return MissingStepCap(self.reason)

    def disarm(self) -> None:
        """Leave the scheduler as it is: no cap was armed."""


CallArming = ArmedCall | UnarmedCall


def missing_step_caps_line(missing: Counter[MissingStepCap]) -> str | None:
    """The one line on the tests that ran without the step cap, the most common reason first (None when every test had it)."""
    if not missing:
        return None
    named = "; ".join(f"{cap.reason} ({count})" for cap, count in missing.most_common())
    return f"tests that ran without a step cap: {missing.total()}: {named}"
