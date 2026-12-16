"""The declarations of run-apart-scheduled: one module constant for the factory and the handler it returns.

run-apart-scheduled makes its handler in its body, so the analyzer cannot read the clauses: it declares the effect it answers (__doeff_handles__), what its clause emits (__doeff_effects__) and what the
loop around the program performs whether or not the program performs RunOutside (__doeff_body_effects__). The declaration used to sit only on the returned value, so the factory stayed an unreadable handler.
A bundle of stacked_handlers carries only the first two marks, so a bundle with this handler must not declare them (what it performs around the body would be dropped).
"""

from doeff import K, handler, stacked_handlers
from doeff_core_effects import (
    Cancel,
    CompletePromise,
    CreateExternalPromise,
    CreatePromise,
    RunOutside,
    ShieldEnter,
    ShieldExit,
    Spawn,
    Wait,
    run_apart_scheduled,
)
from doeff_core_effects import _apart_call


def test_the_factory_and_its_value_declare_the_same_module_constants() -> None:
    applied = run_apart_scheduled()
    for holder in (run_apart_scheduled, applied):
        assert holder.__doeff_handles__ is _apart_call.APART_SCHEDULED_HANDLES
        assert holder.__doeff_effects__ is _apart_call.APART_SCHEDULED_EFFECTS
        assert holder.__doeff_body_effects__ is _apart_call.APART_SCHEDULED_BODY_EFFECTS


def test_the_declared_effects_are_the_ones_the_loop_performs() -> None:
    assert run_apart_scheduled.__doeff_handles__ == (RunOutside,)
    assert run_apart_scheduled.__doeff_effects__ == ()
    assert set(run_apart_scheduled.__doeff_body_effects__) == {
        CreateExternalPromise,
        CreatePromise,
        CompletePromise,
        Wait,
        Spawn,
        Cancel,
        ShieldEnter,
        ShieldExit,
    }


def test_a_bundle_with_run_apart_scheduled_declares_nothing_and_stays_unreadable() -> None:
    # Counter-example: a bundle of a handler without __doeff_body_effects__ gets the two marks (the http installer).
    bundle = stacked_handlers(run_apart_scheduled())

    assert not hasattr(bundle, "__doeff_handles__")
    assert not hasattr(bundle, "__doeff_effects__")


def test_a_bundle_of_a_handler_with_only_the_two_marks_declares_them() -> None:
    # Counter-example: the bundle is declared as before when the handler has no __doeff_body_effects__.
    @handler
    def marked(effect: object, k: K):
        return (yield from ())

    marked.__doeff_handles__ = (Spawn,)
    marked.__doeff_effects__ = ()

    bundle = stacked_handlers(marked)

    assert bundle.__doeff_handles__ == (Spawn,)
    assert bundle.__doeff_effects__ == ()
