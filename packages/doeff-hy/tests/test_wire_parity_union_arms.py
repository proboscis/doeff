"""Tests of the comparison tool for union arms (doeff_hy._wire_parity): arms that the same comparison also compares on their own are broken once per kind, the others in full,
and the comparison gives the same report on one thread and on several, building every pydantic decoder once."""

import importlib
import re
import sys
from pathlib import Path

import doeff_hy  # noqa: F401  # enable the Hy import hook
import pytest

pytest.importorskip("pydantic", reason="venv without pydantic (the parity extra of doeff-hy; the Python Compatibility CI installs no extra of it)")
from doeff_hy import _wire_parity as wire_parity  # noqa: E402 - after the skip above

TESTS_DIR = Path(__file__).resolve().parent
if str(TESTS_DIR) not in sys.path:
    sys.path.insert(0, str(TESTS_DIR))

types = importlib.import_module("wire_codec_types")

#: The type with the union, the arms that are compared on their own, and the arm that is not.
ALONE = frozenset({types.PickA, types.PickB})
COMPARED = [types.Picks, types.PickA, types.PickB]
ARM_NAME = re.compile(r"arm\[(?P<arm>\w+)\]\.(?P<mutation>.+)")


def _arm_cases(inputs: list[tuple[str, str | bytes]]) -> dict[str, list[tuple[str, str | bytes]]]:
    """The cases that break the inside of one arm of the union, per arm name (the names are `picks.0.arm[<arm>].<mutation>`)."""
    found: dict[str, list[tuple[str, str | bytes]]] = {}
    for case, text in inputs:
        named = ARM_NAME.search(case)
        if named is not None:
            found.setdefault(named["arm"], []).append((case, text))
    return found


def _wires(arm_type: type) -> list[str]:
    """The wire names of a type, longest first (what _mutation_kind reads)."""
    return sorted((field.wire for field in wire_parity.codec_of(arm_type).node.fields), key=len, reverse=True)


@pytest.mark.parametrize("arm_type", [types.PickA, types.PickB])
def test_an_arm_that_is_compared_on_its_own_keeps_every_kind_of_break_once(arm_type: type) -> None:
    node = wire_parity.codec_of(arm_type).node
    sample = wire_parity._object_sample(node, 1, True)
    every = [(name, value) for name, value in wire_parity._mutations(node, sample, 2) if value != sample]
    shrink = wire_parity._ArmShrink(ALONE)
    kept = list(wire_parity._arm_representatives(node, sample, 2, shrink))
    wires = _wires(arm_type)
    kinds_every = [wire_parity._mutation_kind(name, wires) for name, _ in every]
    kinds_kept = [wire_parity._mutation_kind(name, wires) for name, _ in kept]
    assert set(kinds_kept) == set(kinds_every)  # every kind of break is still made
    assert len(kinds_kept) == len(set(kinds_kept)) < len(kinds_every)  # once each
    assert all(case in every for case in kept)  # nothing new: the cases are some of the full ones
    assert (shrink.mut_arms, shrink.mut_dropped) == (1, len(list(wire_parity._mutations(node, sample, 2))) - len(kept))


def test_the_inputs_of_a_union_with_alone_arms_are_some_of_the_full_inputs() -> None:
    full = wire_parity.inputs_for(types.Picks)
    shrunk = wire_parity.inputs_for(types.Picks, standalone=ALONE)
    assert {text for _, text in shrunk} < {text for _, text in full}
    # Union-level cases (the value of each arm) are not touched.
    sample = re.compile(r"arm\[\w+\]\d+$")
    union_level = {case for case, _ in full if sample.search(case)}
    assert len(union_level) >= 3
    assert union_level <= {case for case, _ in shrunk}


def test_an_arm_that_is_not_compared_on_its_own_is_broken_in_full() -> None:
    full = _arm_cases(wire_parity.inputs_for(types.Picks))
    shrunk = _arm_cases(wire_parity.inputs_for(types.Picks, standalone=ALONE))
    assert shrunk["OutsideArm"] == full["OutsideArm"]
    assert len(full["OutsideArm"]) > 1
    # With no standalone type (the default) nothing is shrunk.
    assert _arm_cases(wire_parity.inputs_for(types.Picks, standalone=frozenset())) == full


def test_every_arm_and_kind_is_compared_and_the_counts_are_in_the_report() -> None:
    report = wire_parity.compare_types(COMPARED, workers=1)
    assert report.mismatches == (), wire_parity.summary(report)
    assert report.types == len(COMPARED)
    assert report.unbuildable == {}
    assert report.shrunk_arms == 2
    # What was left out is exactly the difference of the two input sets (before the same string is counted once).
    full = _arm_cases(wire_parity.inputs_for(types.Picks))
    shrunk = _arm_cases(wire_parity.inputs_for(types.Picks, standalone=ALONE))
    assert 0 < report.dropped_cases
    assert report.dropped_cases >= len(full["PickA"]) + len(full["PickB"]) - len(shrunk["PickA"]) - len(shrunk["PickB"])
    assert f"shrunk-arms={report.shrunk_arms} dropped-cases={report.dropped_cases}" in wire_parity.summary(report)


def test_the_report_is_the_same_on_one_thread_and_on_several_and_decoders_are_built_once() -> None:
    one = wire_parity.compare_types(COMPARED, workers=1)
    several = wire_parity.compare_types(COMPARED, workers=4)
    assert several.workers == 4 and one.workers == 1
    assert (several.types, several.inputs, several.accepted, several.mismatches) == (
        one.types,
        one.inputs,
        one.accepted,
        one.mismatches,
    )
    assert (several.shrunk_arms, several.dropped_cases) == (one.shrunk_arms, one.dropped_cases)
    builds = wire_parity.adapter_builds()
    assert {wire_type: builds[wire_type] for wire_type in COMPARED} == dict.fromkeys(COMPARED, 1)


def test_threads_ask_for_one_decoder_and_it_is_built_once() -> None:
    from concurrent.futures import ThreadPoolExecutor

    wire_parity._ADAPTERS.pop(types.OutsideArm, None)
    before = wire_parity.adapter_builds().get(types.OutsideArm, 0)
    with ThreadPoolExecutor(max_workers=8) as pool:
        got = list(pool.map(lambda _: wire_parity.adapter_of(types.OutsideArm), range(64)))
    assert len({id(adapter) for adapter in got}) == 1
    assert wire_parity.adapter_builds()[types.OutsideArm] == before + 1


def test_an_exception_in_a_thread_is_raised_and_not_retried(monkeypatch: pytest.MonkeyPatch) -> None:
    calls: list[tuple[type, str]] = []

    def broken(wire_type: type, case: str, text: object, *, values: bool) -> object:
        calls.append((wire_type, case))
        raise RuntimeError("the comparison itself broke")

    monkeypatch.setattr(wire_parity, "compare_input", broken)
    with pytest.raises(RuntimeError, match="the comparison itself broke"):
        wire_parity.compare_types(COMPARED, workers=4)
    assert calls
    assert len(calls) == len(set(calls))  # no input was compared twice (nothing was run again after the error)


def test_default_workers_follow_the_gil_and_the_cpu_quota(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    for bad in (0, -2):
        with pytest.raises(ValueError):
            wire_parity.compare_types([types.OutsideArm], workers=bad)
    # With the GIL on, threads do not run in parallel: one thread, and the report says so.
    monkeypatch.setattr(sys, "_is_gil_enabled", lambda: True, raising=False)
    assert wire_parity.default_workers() == 1
    assert wire_parity.compare_types([types.OutsideArm]).workers == 1
    # With the GIL off: the cgroup quota when there is one, else the CPUs the process may use, never more than the cap.
    monkeypatch.setattr(sys, "_is_gil_enabled", lambda: False, raising=False)
    monkeypatch.setattr(wire_parity.os, "sched_getaffinity", lambda _pid: set(range(16)))
    monkeypatch.setattr(wire_parity, "_cpu_quota", lambda: 2)
    assert wire_parity.default_workers() == 2
    monkeypatch.setattr(wire_parity, "_cpu_quota", lambda: None)
    assert wire_parity.default_workers() == wire_parity._MAX_WORKERS
    monkeypatch.setattr(wire_parity.os, "sched_getaffinity", lambda _pid: {0})
    assert wire_parity.default_workers() == 1
