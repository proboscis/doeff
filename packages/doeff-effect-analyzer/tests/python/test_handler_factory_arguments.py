"""A handler factory call binds its arguments while the factory's clauses are read.

``(with-handlers [(runs-hook hook)] …)``: a clause of ``runs-hook`` that calls its parameter
``hook`` runs what the call passed, so the effects ``hook`` performs are read as the clause's own.
A parameter the call gives an expression the reader cannot bind stays unbound and is reported as
unresolved, as before.
"""

import pytest
from doeff_effect_analyzer._handler_effects import analyze_handler
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

EFFECTS_PY = """\
from dataclasses import dataclass

from doeff import EffectBase


@dataclass(frozen=True)
class Tick(EffectBase):
    pass


@dataclass(frozen=True)
class Zap(EffectBase):
    pass
"""

PROGRAMS_HY = """\
(require doeff-hy.macros [defk <-])
(require doeff-hy.handle [defhandler with-handler])
(import collections.abc [Callable])
(import {pkg}.effects [Tick Zap])

(defk body [] {:pre [] :post [(: % int)]} (<- (Tick)) 1)

(defk zapper [] {:pre [] :post [(: % None)]} (<- (Zap)) None)
(defk quiet [] {:pre [] :post [(: % None)]} None)

(defhandler runs-hook [hook]
  (Tick [] (<- (hook)) (resume None)))

(defk with-zapper [] {:pre [] :post [(: % int)]}
  (<- r (with-handler [(runs-hook zapper)] (body)))
  r)

(defk with-quiet [] {:pre [] :post [(: % int)]}
  (<- r (with-handler [(runs-hook quiet)] (body)))
  r)

(defk with-unbound [made] {:pre [(: made Callable)] :post [(: % int)]}
  (<- r (with-handler [(runs-hook (made))] (body)))
  r)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "programs.hy": PROGRAMS_HY})


def test_a_hook_the_factory_calls_is_read_as_what_the_call_passed(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:with_zapper")
    assert report.unresolved == ()
    assert {t.__name__ for t in report.effect_types} == {"Zap"}


def test_a_quiet_hook_performs_nothing(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:with_quiet")
    assert report.unresolved == ()
    assert report.effect_types == frozenset()


def test_a_factory_read_without_its_call_leaves_the_hook_unresolved(pkg: str) -> None:
    import importlib

    programs = importlib.import_module(f"{pkg}.programs")
    handler = analyze_handler(programs.runs_hook, name="runs-hook")
    assert any(clause.emits.unresolved for clause in handler.clauses)
