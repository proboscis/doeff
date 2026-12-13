"""Static closure checks of ``disk_usage`` / ``ReadDiskFree`` / ``ReadDiskUsage`` under ``os_file_handler``.

Regression target: ``reread_free`` in ``doeff_core_effects._os_file`` used to receive a
platform-selected reader function as a parameter and call ``(reader probe)``. Static
``CheckCoverage`` cannot resolve a call through a function parameter to a module-level name,
leaving ``yielded a call whose target is not a module-level name: reader`` in ``unresolved``
for every downstream job that performs ``ReadDiskFree`` or ``ReadDiskUsage``.

With ``reread_free`` branching on the platform name and calling ``darwin_volume_free``
directly by module name, both ``disk_usage`` itself and a Program yielding ``ReadDiskFree`` /
``ReadDiskUsage`` under ``os_file_handler`` resolve with zero ``unresolved`` items and zero gaps.
"""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path
from typing import TypeVar

import hy  # noqa: F401 - enables importing Hy modules from doeff_core_effects
from doeff_core_effects import DiskUsage, ReadDiskFree, ReadDiskUsage, os_file_handler
from doeff_core_effects._os_file import disk_usage

from doeff import EffectBase, EffectGenerator, do, run, with_handlers

if importlib.util.find_spec("doeff_effect_analyzer") is None:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "doeff-effect-analyzer" / "python"))

from doeff_effect_analyzer import (  # noqa: E402
    AnalyzeProgram,
    CheckCoverage,
    Coverage,
    FoldCarried,
    ProgramEffects,
    effect_analysis,
)

FOLD = FoldCarried(declared=True)
_Answer = TypeVar("_Answer")


def _answered(effect: EffectBase[_Answer]) -> _Answer:
    """Evaluate one static analysis effect without running the target Program."""
    return run(effect_analysis()(effect))


@do
def _reads_disk_space(path: str) -> EffectGenerator[tuple[int | object, DiskUsage | object]]:
    """Minimal Program performing ReadDiskFree and ReadDiskUsage under os_file_handler."""
    free = yield with_handlers([os_file_handler], ReadDiskFree(path))
    usage = yield with_handlers([os_file_handler], ReadDiskUsage(path))
    return (free, usage)


def test_disk_usage_closure_has_no_unresolved_calls() -> None:
    """``disk_usage`` (including its platform branch) resolves every yielded call statically."""
    report: ProgramEffects = _answered(AnalyzeProgram(disk_usage))
    coverage: Coverage = _answered(CheckCoverage(report, fold=FOLD))
    assert coverage.unresolved == (), coverage.unresolved
    assert coverage.unknown_handlers == (), coverage.unknown_handlers
    assert coverage.gaps == (), coverage.gaps


def test_read_disk_free_and_usage_under_os_file_handler_are_closed() -> None:
    """A Program performing ReadDiskFree and ReadDiskUsage under os_file_handler is closed."""
    report: ProgramEffects = _answered(AnalyzeProgram(_reads_disk_space))
    coverage: Coverage = _answered(CheckCoverage(report, fold=FOLD))
    assert coverage.unresolved == (), coverage.unresolved
    assert coverage.unknown_handlers == (), coverage.unknown_handlers
    assert coverage.gaps == (), coverage.gaps
