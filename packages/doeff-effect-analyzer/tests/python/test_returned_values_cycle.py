"""A pure Program function read again through its own arguments ends the reading.

Regression target: agora-controllers' CLI host job closure (``host-job-with-production-parts`` read
through ``cli-host-job-foundation``) stopped with ``RecursionError``.  ``_returned_values`` read the
call's arguments (``_call_bindings`` → ``_argument_value`` → ``_is_program_expr`` → ``_picked_value``)
before it marked the (function, call) as being read, so two locals bound to the answers of calls
that take each other (``a = pick(b)`` / ``b = pick(a)``) were read again for ever.  A call met again
while its arguments are being read answers ``UNBOUND`` (the visiting set of a depth-first walk), and
what is left to read is still read.
"""

import sys

import pytest
from doeff_effect_analyzer._program_effects import analyze_program

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")

EFFECTS_PY = """\
from dataclasses import dataclass

from doeff import EffectBase


@dataclass(frozen=True)
class Seen(EffectBase):
    pass
"""

READS_HY = """\
(require doeff-hy.macros [defk <-])
(import doeff [Program])
(import {pkg}.effects [Seen])

(defk pick [x]
  {:pre [(: x Program)] :post [(: % "None")]}
  x)

(defk crossed []
  {:pre [] :post [(: % "None")]}
  (<- (Seen))
  (<- left (pick right))
  (<- right (pick left))
  (<- answer left)
  answer)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package({"effects.py": EFFECTS_PY, "reads.hy": READS_HY})


def test_two_locals_bound_to_calls_that_take_each_other_end_the_reading(pkg: str) -> None:
    limit = sys.getrecursionlimit()
    sys.setrecursionlimit(min(limit, 1000))
    try:
        report = analyze_program(f"{pkg}.reads:crossed")
    finally:
        sys.setrecursionlimit(limit)

    assert {name.rsplit(".", 1)[-1] for name in report.effect_names} == {"Seen"}
