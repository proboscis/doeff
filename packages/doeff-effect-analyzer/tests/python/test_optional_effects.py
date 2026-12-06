"""Optional effects declared with ``__doeff_optional_effects__``.

Regression target: ``doeff_stream.fold`` (called by ``fold_handler``) checks ``caller_measures()``
(``GetOuterHandlers``) and yields ``FoldMeasured`` only when an outer handler answers it. Before
this mark, ``doeff-effect-analyzer`` counted ``FoldMeasured`` as an unconditional effect, causing
false coverage gaps on ``fold_handler`` (and on catch-all ``EffectBase`` fences wrapping it) in
every closure check without a ``FoldMeasured`` handler.

With ``__doeff_optional_effects__``:
- Source clauses still win in ``_decide``: undeclared effects performed by the handler or loop
  (``WaitForEvent``, ``Spawn``, ``CountQueued``, ``GetMonotonic``, ...) stay required gaps.
- Declared optional effects do not become gaps when no outer handler answers them, and do not
  falsely trigger catch-all ``EffectBase`` clauses.
- When a specific outer handler answers an optional effect, its clause still runs in coverage
  checking so any effect that handler emits must be covered.
- An unguarded ``yield FoldMeasured(...)`` outside the declaring function/handler is still a gap,
  even alongside ``fold_handler``.
"""

import pytest
from doeff_effect_analyzer._effects import FoldCarried
from doeff_effect_analyzer._handler_effects import Basis, analyze_env, analyze_handler, check_coverage
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("doeff_stream")

EFFECTS_PY = """\
from doeff import EffectBase


class Opt(EffectBase):
    pass


class Required(EffectBase):
    pass


class Metric(EffectBase):
    pass


class LeaseCheck(EffectBase):
    pass


class Trigger(EffectBase):
    pass
"""

PROGRAMS_PY = """\
from doeff import EffectBase, K, Pass, Resume, Transfer, do, handler, with_handlers
from doeff_core_effects import Cancel, Spawn, Wait
from doeff_core_effects._scheduler import ShieldEnter, ShieldExit
from doeff_events import (
    ArmTimerEffect,
    CountQueuedEffect,
    DisarmTimerEffect,
    PublishEffect,
    WaitForEventEffect,
)
from doeff_stream import Answered, Finish, Fold, FoldMeasured, Next, fold_handler
from doeff_time import GetMonotonicEffect, GetTimeEffect

from {pkg}.effects import LeaseCheck, Metric, Opt, Required, Trigger


def step(state, event):
    match event:
        case Answered():
            return Next(state, (Finish(state),))
        case _:
            return Next(state + 1)


@do
def folds_under_handler(inputs):
    return (yield with_handlers([fold_handler], Fold(step, 0, inputs)))


@do
def unguarded_fold_measured():
    yield FoldMeasured(0, 0, 0.0)


@do
def folds_and_unguarded_fold_measured(inputs):
    yield with_handlers([fold_handler], Fold(step, 0, inputs))
    yield FoldMeasured(0, 0, 0.0)


@handler
def bus_handler(effect: WaitForEventEffect | CountQueuedEffect | PublishEffect, k: K):
    return (yield Resume(k, None))


@handler
def bus_without_count_queued(effect: WaitForEventEffect | PublishEffect, k: K):
    return (yield Resume(k, None))


@handler
def bus_without_wait(effect: CountQueuedEffect | PublishEffect, k: K):
    return (yield Resume(k, None))


@handler
def scheduler_handler(effect: Spawn | Cancel | Wait | ShieldEnter | ShieldExit, k: K):
    return (yield Resume(k, None))


@handler
def time_handler(
    effect: GetTimeEffect | GetMonotonicEffect | ArmTimerEffect | DisarmTimerEffect, k: K
):
    return (yield Resume(k, None))


@handler
def time_without_monotonic(effect: GetTimeEffect | ArmTimerEffect | DisarmTimerEffect, k: K):
    return (yield Resume(k, None))


@handler
def measures_handler(effect: FoldMeasured, k: K):
    yield Metric()
    return (yield Resume(k, None))


@handler
def metric_handler(effect: Metric, k: K):
    return (yield Resume(k, None))


def write_fence(write_types):
    @handler
    def dispatch(effect, k):
        if isinstance(effect, EffectBase):
            if not isinstance(effect, write_types):
                yield Pass(effect, k)
            else:
                yield LeaseCheck()
                answer = yield effect
                return (yield Resume(k, answer))

    return dispatch


def base_env():
    return [time_handler, scheduler_handler, bus_handler]


def env_without_wait():
    return [time_handler, scheduler_handler, bus_without_wait]


def env_without_count_queued():
    return [time_handler, scheduler_handler, bus_without_count_queued]


def env_without_monotonic():
    return [time_without_monotonic, scheduler_handler, bus_handler]


def env_with_fence():
    return [write_fence((Trigger,)), time_handler, scheduler_handler, bus_handler]


def env_with_measures_no_metric():
    return [measures_handler, time_handler, scheduler_handler, bus_handler]


def env_with_measures_and_metric():
    return [metric_handler, measures_handler, time_handler, scheduler_handler, bus_handler]


@do
def folds_with_fenced_trigger(inputs):
    yield Trigger()
    return (yield with_handlers([fold_handler], Fold(step, 0, inputs)))


@handler
def custom_handler(effect: Trigger, k: K):
    yield Opt()
    yield Required()
    return (yield Transfer(k, None))


# Also attach __doeff_handles__ / __doeff_effects__ to verify _decide keeps source-clauses-win:
# Required must still be detected as a gap even when __doeff_effects__ omits it.
custom_handler.__doeff_handles__ = (Trigger,)
custom_handler.__doeff_effects__ = ()
custom_handler.__doeff_optional_effects__ = (Opt,)


@do
def runs_custom_handler():
    return (yield with_handlers([custom_handler], Trigger()))


@do
def shared_opt_helper():
    yield Opt()


@do
def optional_caller():
    yield shared_opt_helper()


optional_caller.__doeff_optional_effects__ = (Opt,)


@do
def mixed_caller():
    yield optional_caller()
    yield shared_opt_helper()


@handler
def bad_mark_handler(effect: Trigger, k: K):
    return (yield Resume(k, None))


bad_mark_handler.__doeff_optional_effects__ = ("not_an_effect_class",)


@do
def bad_mark_program():
    yield Opt()


bad_mark_program.__doeff_optional_effects__ = ("not_an_effect_class",)
"""

SPAWN = FoldCarried(names=("Spawn",))


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "programs.py": PROGRAMS_PY})


def _gap_names(coverage) -> set[str]:
    return {gap.effect.__name__ for gap in coverage.gaps}


def test_fold_handler_has_no_fold_measured_gap_without_measures_handler(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:folds_under_handler")
    env = analyze_env(f"{pkg}.programs:base_env")
    coverage = check_coverage(report, env, include=SPAWN)

    assert coverage.gaps == ()
    assert coverage.unresolved == ()


def test_fold_handler_still_reports_missing_required_effects(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:folds_under_handler")

    no_wait = check_coverage(report, analyze_env(f"{pkg}.programs:env_without_wait"), include=SPAWN)
    assert _gap_names(no_wait) == {"WaitForEventEffect"}
    assert not no_wait.complete

    # Boundary check: CountQueued and GetMonotonic are standard bus/clock effects, not optional.
    no_count = check_coverage(
        report, analyze_env(f"{pkg}.programs:env_without_count_queued"), include=SPAWN
    )
    assert _gap_names(no_count) == {"CountQueuedEffect"}

    no_monotonic = check_coverage(
        report, analyze_env(f"{pkg}.programs:env_without_monotonic"), include=SPAWN
    )
    assert _gap_names(no_monotonic) == {"GetMonotonicEffect"}


def test_optional_fold_measured_does_not_trigger_catch_all_effect_base_fence(pkg: str) -> None:
    # Regression target: leases_fence (EffectBase clause with runtime :when guard) outer to
    # fold_handler must not emit FoldMeasured or its own LeaseCheck when no write arrives.
    fence = analyze_handler(f"{pkg}.programs:write_fence")
    assert fence.basis is Basis.CLAUSES

    report = analyze_program(f"{pkg}.programs:folds_under_handler")
    env = analyze_env(f"{pkg}.programs:env_with_fence")
    coverage = check_coverage(report, env, include=SPAWN)

    assert coverage.gaps == ()
    assert coverage.unresolved == ()
    assert not any("write_fence" in name for name in coverage.unknown_handlers)

    # Counter-case: a required effect still triggers the fence and requires LeaseCheck coverage.
    with_trigger = analyze_program(f"{pkg}.programs:folds_with_fenced_trigger")
    triggered = check_coverage(with_trigger, env, include=SPAWN)
    assert {"LeaseCheck", "Trigger"} <= _gap_names(triggered)


def test_specific_outer_measures_handler_still_runs_and_checks_its_emits(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:folds_under_handler")

    missing_metric = check_coverage(
        report, analyze_env(f"{pkg}.programs:env_with_measures_no_metric"), include=SPAWN
    )
    assert _gap_names(missing_metric) == {"Metric"}
    assert not missing_metric.complete

    covered = check_coverage(
        report, analyze_env(f"{pkg}.programs:env_with_measures_and_metric"), include=SPAWN
    )
    assert covered.gaps == ()
    assert covered.unresolved == ()


def test_unguarded_fold_measured_is_still_a_gap(pkg: str) -> None:
    env = analyze_env(f"{pkg}.programs:base_env")

    direct = check_coverage(analyze_program(f"{pkg}.programs:unguarded_fold_measured"), env)
    assert _gap_names(direct) == {"FoldMeasured"}

    # Even alongside fold_handler (which emits optional FoldMeasured), the unguarded one stays a gap.
    both = check_coverage(
        analyze_program(f"{pkg}.programs:folds_and_unguarded_fold_measured"), env, include=SPAWN
    )
    assert _gap_names(both) == {"FoldMeasured"}


def test_optional_mark_preserves_source_clauses_win_and_does_not_hide_undeclared_effects(
    pkg: str,
) -> None:
    analyzed = analyze_handler(f"{pkg}.programs:custom_handler")
    assert analyzed.basis is Basis.CLAUSES

    coverage = check_coverage(analyze_program(f"{pkg}.programs:runs_custom_handler"), [])
    assert _gap_names(coverage) == {"Required"}
    assert not coverage.complete


def test_optional_function_mark_does_not_mask_unconditional_call_to_shared_helper(
    pkg: str,
) -> None:
    opt_only = check_coverage(analyze_program(f"{pkg}.programs:optional_caller"), [])
    assert opt_only.gaps == ()
    assert opt_only.complete

    mixed = check_coverage(analyze_program(f"{pkg}.programs:mixed_caller"), [])
    assert _gap_names(mixed) == {"Opt"}
    assert not mixed.complete


def test_invalid_optional_effects_mark_is_reported_as_unresolved(pkg: str) -> None:
    bad_handler = analyze_handler(f"{pkg}.programs:bad_mark_handler")
    assert any("__doeff_optional_effects__" in u.reason for u in bad_handler.unresolved)

    bad_prog = check_coverage(analyze_program(f"{pkg}.programs:bad_mark_program"), [])
    assert not bad_prog.complete
    assert any("__doeff_optional_effects__" in u.reason for u in bad_prog.unresolved)
