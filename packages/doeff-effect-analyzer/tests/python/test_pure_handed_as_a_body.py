"""A ``Pure(value)`` handed to a Program function as its body is a Program that performs nothing.

Regression target: agora-controllers' question reads hand ``(Pure (ReadFailure ...))`` to a ``defk``
(``question-page-read``) that runs its argument ``recorded`` through the replica read
(``(<- answered object from-records)``). ``Pure`` is a doeff-vm type, and the reader took only an
effect class, ``Perform(...)`` and a function call for a Program argument, so the ``Pure(...)`` call
stayed an unread value and the place that runs it showed ``yielded a value that is not a call:
from_records`` in the job's closure check. ``Pure(value)`` builds the Program that performs nothing and
answers ``value`` -- the same as the one yielded there, which the reader already takes as it is.
"""

import pytest
from doeff_effect_analyzer._handler_effects import check_coverage
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

EFFECTS_PY = """\
from dataclasses import dataclass

from doeff import EffectBase


@dataclass(frozen=True)
class Noted(EffectBase):
    pass
"""

PROGRAMS_HY = """\
(require doeff-hy.macros [defk <-])
(import doeff [Pure Program EffectBase])
(import {pkg}.effects [Noted])

(defk run-recorded [recorded]
  {:pre [(: recorded (| Program EffectBase))] :post [(: % "answer of recorded")]}
  (<- answered object recorded)
  (<- (Noted))
  answered)

;; the measured form: the caller hands a Pure
(defk pure-caller []
  {:pre [] :post [(: % "answer of run-recorded")]}
  (<- answer (run-recorded (Pure 1)))
  answer)

;; the same body written as a Program function's call (what the Pure must read as: nothing added by the body)
(defk nothing []
  {:pre [] :post [(: % "None")]}
  None)

(defk function-caller []
  {:pre [] :post [(: % "answer of run-recorded")]}
  (<- answer (run-recorded (nothing)))
  answer)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "programs.hy": PROGRAMS_HY})


def _names(gaps) -> set[str]:
    return {gap.effect.__name__ for gap in gaps}


def _coverage(pkg: str, program: str):
    """The program's own handler applied to what it performs (the closure check's reading)."""
    return check_coverage(analyze_program(f"{pkg}.programs:{program}"), [])


def test_a_pure_handed_as_a_body_is_read_where_it_runs(pkg: str) -> None:
    coverage = _coverage(pkg, "pure_caller")

    assert coverage.unresolved == ()


def test_a_pure_handed_as_a_body_adds_no_effect_to_the_callee(pkg: str) -> None:
    pure = _coverage(pkg, "pure_caller")
    function = _coverage(pkg, "function_caller")

    assert function.unresolved == ()
    assert "Noted" in _names(pure.gaps)
    assert _names(pure.gaps) == _names(function.gaps)
