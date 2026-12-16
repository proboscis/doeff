"""A handler that answers effects and also performs effects around its body declares both.

``run-apart-scheduled`` answers RunOutside and runs its body inside a loop that performs
CreateExternalPromise, CreatePromise, CompletePromise, Wait, Spawn, Cancel, ShieldEnter and ShieldExit
(``__doeff_body_effects__``).  The loop performs them whether or not the body ever performs RunOutside, so
they are the handler's ``performs`` (what leaves toward the handlers outside it), not what its RunOutside
clause emits.  A factory that puts the declaration on the factory function itself (as the other factories
of doeff-core-effects do) is read as declared; a handler that declares nothing stays unread.
"""

import importlib

import pytest
from doeff_effect_analyzer._handler_effects import Basis, analyze_handler, check_coverage

pytest.importorskip("doeff")

EFFECTS_PY = """\
from doeff import EffectBase


class Answered(EffectBase):
    pass


class Around(EffectBase):
    pass


class Emitted(EffectBase):
    pass
"""

HANDLERS_PY = """\
from doeff import do

from {pkg}.effects import Answered, Around, Emitted

HANDLES = (Answered,)
EFFECTS = (Emitted,)
BODY_EFFECTS = (Around,)


def _installer(body):
    return body


def declared_factory():
    applied = do(_installer)
    applied.__doeff_handles__ = HANDLES
    applied.__doeff_effects__ = EFFECTS
    applied.__doeff_body_effects__ = BODY_EFFECTS
    return applied


declared_factory.__doeff_handles__ = HANDLES
declared_factory.__doeff_effects__ = EFFECTS
declared_factory.__doeff_body_effects__ = BODY_EFFECTS


def declared_without_body_effects():
    return do(_installer)


declared_without_body_effects.__doeff_handles__ = HANDLES
declared_without_body_effects.__doeff_effects__ = EFFECTS


def undeclared_factory():
    applied = do(_installer)
    applied.__doeff_handles__ = HANDLES
    applied.__doeff_effects__ = EFFECTS
    applied.__doeff_body_effects__ = BODY_EFFECTS
    return applied


def wrapper_with_both():
    return do(_installer)


wrapper_with_both.__doeff_handles__ = ()
wrapper_with_both.__doeff_effects__ = (Emitted,)
wrapper_with_both.__doeff_body_effects__ = BODY_EFFECTS


def body_effects_not_a_type():
    return do(_installer)


body_effects_not_a_type.__doeff_handles__ = HANDLES
body_effects_not_a_type.__doeff_effects__ = EFFECTS
body_effects_not_a_type.__doeff_body_effects__ = (Around, "CreateExternalPromise")
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "handlers.py": HANDLERS_PY})


def _short(names) -> set[str]:
    return {name.rsplit(".", 1)[-1] for name in names}


def _types(classes) -> set[str]:
    return {cls.__name__ for cls in classes}


def _declaration_problems(handler) -> list[str]:
    """What the marks got wrong (a declared handler also keeps the "no clause found" line of the read)."""
    return [u.reason for u in handler.unresolved if "__doeff_" in u.reason]


def test_the_body_effects_of_a_declaring_handler_are_what_it_performs(pkg: str) -> None:
    handler = analyze_handler(f"{pkg}.handlers:declared_factory")

    assert handler.basis is Basis.DECLARED
    assert _types(handler.handled) == {"Answered"}
    # What the clause for Answered emits is __doeff_effects__; the body effects are not in it.
    [clause] = handler.clauses
    assert _short(clause.emits.effect_names) == {"Emitted"}
    assert handler.performs is not None
    assert _short(handler.performs.effect_names) == {"Around"}
    assert _declaration_problems(handler) == []


def test_a_body_effect_with_no_answer_outside_is_a_gap_though_the_body_never_performs_the_answered_one(
    pkg: str,
) -> None:
    handler = analyze_handler(f"{pkg}.handlers:declared_factory")

    # Nothing is performed in the body, so Answered is never raised: Around is still a gap.
    bare = check_coverage([], [handler])
    assert "Around" in _types(gap.effect for gap in bare.gaps)

    effects = importlib.import_module(f"{pkg}.effects")
    assert effects.Around in {gap.effect for gap in bare.gaps}


def test_without_the_body_effects_a_declaring_handler_performs_nothing_around_its_body(pkg: str) -> None:
    # Counter-example: the same declaration without __doeff_body_effects__ keeps performs empty.
    handler = analyze_handler(f"{pkg}.handlers:declared_without_body_effects")

    assert handler.basis is Basis.DECLARED
    assert handler.performs is None
    assert "Around" not in _types(gap.effect for gap in check_coverage([], [handler]).gaps)


def test_an_empty_handles_wrapper_performs_its_effects_and_its_body_effects(pkg: str) -> None:
    handler = analyze_handler(f"{pkg}.handlers:wrapper_with_both")

    assert handler.basis is Basis.DECLARED
    assert handler.handled == frozenset()
    assert handler.performs is not None
    assert _short(handler.performs.effect_names) == {"Emitted", "Around"}


def test_a_body_effect_that_is_not_an_effect_class_is_unresolved(pkg: str) -> None:
    handler = analyze_handler(f"{pkg}.handlers:body_effects_not_a_type")

    assert handler.performs is not None
    assert _short(handler.performs.effect_names) == {"Around"}
    assert any("__doeff_body_effects__" in u.reason for u in handler.unresolved)
    assert any("CreateExternalPromise" in u.text for u in handler.unresolved)


def test_a_factory_with_no_declaration_stays_unread(pkg: str) -> None:
    # Counter-example: undeclared_factory sets the marks only on the value it returns, in its body, so
    # the factory itself is not marked (the shape run-apart-scheduled had) and stays unread.
    handler = analyze_handler(f"{pkg}.handlers:undeclared_factory")

    assert handler.basis is Basis.UNREAD
    assert handler.performs is None


def test_run_apart_scheduled_is_read_from_its_declaration() -> None:
    core = pytest.importorskip("doeff_core_effects")
    pytest.importorskip("hy")

    handler = analyze_handler(core.run_apart_scheduled)

    assert handler.basis is Basis.DECLARED
    assert handler.handled == frozenset({core.RunOutside})
    assert _declaration_problems(handler) == []
    [clause] = handler.clauses
    assert clause.handles is core.RunOutside
    assert clause.emits.effect_names == []
    assert handler.performs is not None
    assert _short(handler.performs.effect_names) == {
        "CreateExternalPromise",
        "CreatePromise",
        "CompletePromise",
        "Wait",
        "Spawn",
        "Cancel",
        "ShieldEnter",
        "ShieldExit",
    }
    # No handler outside it: what it performs around the body is a gap, RunOutside needs no answer.
    gaps = _types(gap.effect for gap in check_coverage([], [handler]).gaps)
    assert "CreateExternalPromise" in gaps
    assert "RunOutside" not in gaps
