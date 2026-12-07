"""An effect class written with its type argument: ``CreatePromise[T](…)`` is a call of ``CreatePromise``.

Regression target: agora-controllers' CLI host writes ``((get CreatePromise NoneType))`` (Hy for
``CreatePromise[NoneType]()``). The reader took the subscript for an element of a Program sequence,
found none, and the closure check showed ``yielded a call whose target is not a module-level name:
CreatePromise[T](…)``. A subscript on a generic class names that class; the argument is a type.
"""

import pytest
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

EFFECTS_PY = """\
from dataclasses import dataclass
from typing import Generic, TypeVar

from doeff import EffectBase

T = TypeVar("T")


@dataclass(frozen=True)
class MakePromise(EffectBase, Generic[T]):
    pass


@dataclass(frozen=True)
class Plain(EffectBase):
    pass
"""

READS_HY = """\
(require doeff-hy.macros [defk <-])
(import {pkg}.effects [MakePromise Plain])

(defk make-promise []
  {:pre [] :post [(: % "None")]}
  (<- ((get MakePromise None)))
  None)

(defk make-promise-of-union []
  {:pre [] :post [(: % "None")]}
  (<- ((get MakePromise (| str None))))
  None)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "reads.hy": READS_HY})


def _short(names) -> set[str]:
    return {name.rsplit(".", 1)[-1] for name in names}


@pytest.mark.parametrize("job", ["make_promise", "make_promise_of_union"])
def test_a_generic_effect_written_with_its_type_argument_is_an_effect_call(pkg: str, job: str) -> None:
    report = analyze_program(f"{pkg}.reads:{job}")

    assert report.unresolved == ()
    assert _short(report.effect_names) == {"MakePromise"}
