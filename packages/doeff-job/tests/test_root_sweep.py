"""The rules on a worker's environment roots as Python calls them: roots are read by attribute, as the worker's `RootInfo`."""

from collections.abc import Callable
from dataclasses import dataclass, replace
from types import SimpleNamespace

import doeff_job
import pytest

MIB = 1024 * 1024


@dataclass(frozen=True)
class RootInfo:
    key: str
    project: str
    made_ms: int
    last_used_ms: int
    bytes: int
    owned: bool = True
    build_memory_bytes: int | None = None


ROOTS = tuple(RootInfo(f"env-{n}", "p", n, n, 100 * MIB) for n in range(1, 5))
NONE: frozenset[str] = frozenset()


def test_the_choice_names_keys_in_the_order_they_go() -> None:
    assert doeff_job.roots_bytes(ROOTS) == 400 * MIB
    assert doeff_job.sweep_candidates(ROOTS, NONE) == ("env-1", "env-2")
    assert doeff_job.reclaimable_bytes(ROOTS, frozenset({"env-1"})) == 100 * MIB
    assert doeff_job.sweep_choice(ROOTS, NONE, 350 * MIB, 0, 0) == ("env-1",)
    assert doeff_job.sweep_target(1000) == 950


def test_a_size_is_reused_only_for_the_same_completion() -> None:
    known = (*ROOTS, RootInfo("env-lost", "p", 9, 9, 0))
    assert doeff_job.kept_bytes(known, "env-1", 1) == 100 * MIB
    assert [doeff_job.kept_bytes(known, key, made) for key, made in (("env-1", 2), ("env-new", 1), ("env-lost", 9), ("env-1", 0))] == [None] * 4


def test_a_held_root_says_every_reason_and_the_summary_cuts_the_list() -> None:
    roots = (RootInfo("lost+found", "", 0, 0, 0, owned=False), *ROOTS)
    sources = SimpleNamespace(desired=frozenset({"env-1"}), running=frozenset({"env-1"}), warm=NONE, preparing=NONE)
    holds = doeff_job.held_roots(roots, frozenset({"env-1", "env-2"}), sources=sources, users=frozenset({"env-4"}))
    assert [(hold.key, hold.reasons) for hold in holds] == [
        ("env-1", ["desired", "running"]), ("env-2", ["pinned"]), ("env-3", ["recent-per-project"]), ("env-4", ["in-use", "recent-per-project"]), ("lost+found", ["unowned"]),
    ]
    assert doeff_job.held_roots_summary(holds, 2) == "1(100MiB:desired,running), 2(100MiB:pinned), +3"
    assert doeff_job.held_roots_summary(()) == ""


def test_the_next_root_is_estimated_from_the_latest_of_its_project() -> None:
    measured = (replace(ROOTS[0], build_memory_bytes=7), *ROOTS[1:3], replace(ROOTS[3], bytes=5))
    assert (doeff_job.root_estimate(measured, "p"), doeff_job.build_memory_estimate(measured, "p")) == (5, 7)
    assert (doeff_job.root_estimate(measured, "q"), doeff_job.build_memory_estimate(ROOTS, "p")) == (doeff_job.DEFAULT_ROOT_BYTES, doeff_job.DEFAULT_BUILD_MEMORY_BYTES)


def without(field: str) -> SimpleNamespace:
    """The first root with one attribute missing."""
    return SimpleNamespace(**{name: value for name, value in vars(ROOTS[0]).items() if name != field})


@pytest.mark.parametrize(
    ("ask", "field"),
    [
        (doeff_job.roots_bytes, "bytes"),
        (doeff_job.roots_bytes, "owned"),
        (lambda roots: doeff_job.sweep_candidates(roots, NONE), "last_used_ms"),
        (lambda roots: doeff_job.root_estimate(roots, "p"), "project"),
        (lambda roots: doeff_job.build_memory_estimate(roots, "p"), "build_memory_bytes"),
    ],
)
def test_a_root_without_a_field_the_rule_reads_is_refused(ask: Callable[[list[SimpleNamespace]], object], field: str) -> None:
    with pytest.raises((AttributeError, TypeError), match=field):
        ask([without(field)])
