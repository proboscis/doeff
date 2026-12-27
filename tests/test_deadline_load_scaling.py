"""Counterexamples for ADR-DOE-ENFORCE-001 R6 (load-scaled test deadlines).

A wall-clock deadline exists to catch a HANG.  On an oversubscribed machine
it stops measuring "hung" and starts measuring "busy", and the gate turns red
on correct work — measured 2026-08-17: five consecutive land-gate failures on
this machine (18 cores, load 60-156), each on a different subprocess-spawning
test, all reproducing on pristine main.

The tests below pin the three properties that make the deadline mean "hang"
again, and the one that keeps the two deadlines from crossing.
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from pathlib import Path
from typing import Any

import pytest
import pytest_timeout

pytest_plugins = ["pytester"]

REPO_ROOT = Path(__file__).resolve().parents[1]


def _root_conftest() -> Any:
    """Import the ROOT conftest as a module (it is not importable by name)."""
    spec = importlib.util.spec_from_file_location(
        "doeff_root_conftest", REPO_ROOT / "conftest.py"
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_deadline_scales_with_oversubscription(monkeypatch: pytest.MonkeyPatch) -> None:
    """The factor is load per usable CPU, floored at 1 and capped.

    Counterexample: a constant deadline.  At load 100 on 18 cores every
    subprocess-spawning test takes ~5.5x longer while the budget stays 60 s,
    so the gate reports "timeout" for work that would pass on an idle machine.
    """
    conftest = _root_conftest()

    monkeypatch.setattr(conftest, "usable_cpus", lambda: 10.0)
    monkeypatch.setattr(conftest.os, "getloadavg", lambda: (50.0, 0.0, 0.0))
    assert conftest.deadline_scale("auto", 8.0) == pytest.approx(5.0)

    # An idle machine never SHRINKS the deadline — the floor is 1.
    monkeypatch.setattr(conftest.os, "getloadavg", lambda: (0.2, 0.0, 0.0))
    assert conftest.deadline_scale("auto", 8.0) == pytest.approx(1.0)


def test_scale_is_capped_so_a_real_hang_still_fails(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Counterexample: an uncapped factor.

    Scaling without a ceiling turns "catch a hang" into "wait forever on a
    thrashing machine" — the run never ends and nobody learns anything.
    """
    conftest = _root_conftest()

    monkeypatch.setattr(conftest, "usable_cpus", lambda: 10.0)
    monkeypatch.setattr(conftest.os, "getloadavg", lambda: (10_000.0, 0.0, 0.0))
    assert conftest.deadline_scale("auto", 8.0) == pytest.approx(8.0)


def test_scaling_can_be_turned_off(monkeypatch: pytest.MonkeyPatch) -> None:
    """CI controls its own load, so it must be able to hold the deadline fixed."""
    conftest = _root_conftest()

    monkeypatch.setattr(conftest, "usable_cpus", lambda: 10.0)
    monkeypatch.setattr(conftest.os, "getloadavg", lambda: (50.0, 0.0, 0.0))
    assert conftest.deadline_scale("off", 8.0) == pytest.approx(1.0)


def _machine(
    monkeypatch: pytest.MonkeyPatch, conftest: Any, *, cores: int, affinity: int, load1: float
) -> None:
    """A machine of ``cores`` cores, this process allowed on ``affinity`` of them, at ``load1``."""
    monkeypatch.setattr(conftest.os, "cpu_count", lambda: cores)
    # macOS has no affinity call (the root conftest falls back to os.cpu_count() there).
    monkeypatch.setattr(
        conftest.os, "sched_getaffinity", lambda _pid: set(range(affinity)), raising=False
    )
    monkeypatch.setattr(conftest.os, "getloadavg", lambda: (load1, 0.0, 0.0))


def _cgroup_v2(
    monkeypatch: pytest.MonkeyPatch,
    conftest: Any,
    root: Path,
    proc_self_cgroup: str | None,
    cpu_max: dict[str, str],
) -> None:
    """Point the root conftest at a cgroup view under ``root``.

    ``proc_self_cgroup`` is what /proc/self/cgroup says (None = no such file, as on macOS);
    ``cpu_max`` maps a directory under the cgroup mount ("" = the mount itself) to its cpu.max.
    """
    proc = root / "proc-self-cgroup"
    if proc_self_cgroup is not None:
        proc.write_text(proc_self_cgroup)
    mount = root / "sys-fs-cgroup"
    mount.mkdir()
    for directory, line in cpu_max.items():
        (mount / directory).mkdir(parents=True, exist_ok=True)
        (mount / directory / "cpu.max").write_text(f"{line}\n")
    monkeypatch.setattr(conftest, "_PROC_SELF_CGROUP", proc)
    monkeypatch.setattr(conftest, "_CGROUP_MOUNT", mount)


def test_the_load_is_divided_by_the_cpus_this_process_may_use(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    """Counterexample: dividing the load by the machine's cores.

    Measured 2026-10-11 20:00 JST (the daily doeff run on node-a): the worker Pod is limited
    to 8 CPUs (cgroup cpu.max 800000 100000) on a 16-core machine, and it sat at 7.3-8.0
    cores from 20:10 to 20:40.  load1 / os.cpu_count() halves what the Pod lives through:
    at load 12 it reads 0.75 and holds every deadline fixed, while the Pod's 8 CPUs are
    1.5 times oversubscribed — and a 30 s child of
    packages/doeff-adr/tests/test_indexed_collection.py was killed.
    """
    conftest = _root_conftest()
    _machine(monkeypatch, conftest, cores=16, affinity=16, load1=12.0)
    _cgroup_v2(monkeypatch, conftest, tmp_path, "0::/\n", {"": "800000 100000"})
    assert conftest.deadline_scale("auto", 8.0) == pytest.approx(1.5)


@pytest.mark.parametrize(
    ("affinity", "proc_self_cgroup", "cpu_max", "usable"),
    [
        # A limit on an ancestor binds its descendants: the tightest one on the way up wins.
        (
            16,
            "0::/kubepods/pod/ctr\n",
            {"kubepods/pod": "400000 100000", "kubepods/pod/ctr": "max 100000"},
            4.0,
        ),
        # An affinity narrower than the quota (taskset, a static CPU manager) is the bound.
        (2, "0::/\n", {"": "800000 100000"}, 2.0),
        # A fractional quota stays a fraction of a CPU.
        (16, "0::/\n", {"": "250000 100000"}, 2.5),
        # No quota, cgroup v1 only, or no cgroup at all: the affinity.
        (16, "0::/\n", {"": "max 100000"}, 16.0),
        (16, "4:cpu,cpuacct:/kubepods/pod/ctr\n", {}, 16.0),
        (16, None, {}, 16.0),
    ],
)
def test_usable_cpus_is_the_tightest_bound(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    affinity: int,
    proc_self_cgroup: str | None,
    cpu_max: dict[str, str],
    usable: float,
) -> None:
    """The CPUs the load is divided by: the affinity, cut by every cgroup CPU quota above us."""
    conftest = _root_conftest()
    _machine(monkeypatch, conftest, cores=16, affinity=affinity, load1=0.0)
    _cgroup_v2(monkeypatch, conftest, tmp_path, proc_self_cgroup, cpu_max)
    assert conftest.usable_cpus() == pytest.approx(usable)


def test_watchdog_never_fires_before_the_per_test_deadline() -> None:
    """Counterexample: scaling one deadline and not the other.

    The watchdog does not fail one test and go on — it ends the process, and
    every test after the hung one goes unrun.  If the per-test deadline is
    raised past the watchdog, a merely-slow test stops producing one red test
    and starts producing an ended run (observed 2026-08-17, when the watchdog
    still used SIGKILL: PYTEST_TIMEOUT=600 against the unscaled 90 s watchdog
    killed the battery at 45%).  The watchdog must therefore always sit above
    the per-test deadline, at every scale.
    """
    conftest = _root_conftest()

    for scale in (1.0, 2.0, 5.5, 8.0):
        for per_test in (1.0, 60.0, 600.0):
            watchdog = conftest.scaled_watchdog_timeout(90.0, per_test, scale)
            assert watchdog > per_test * scale, (
                f"watchdog {watchdog}s would SIGKILL before the "
                f"{per_test * scale}s per-test deadline (scale x{scale})"
            )

    # ...and it still grows with the machine, so it is not just a big constant.
    assert conftest.scaled_watchdog_timeout(
        90.0, 60.0, 4.0
    ) > conftest.scaled_watchdog_timeout(90.0, 60.0, 1.0)


# A test that waits in C code without letting go of the GIL (ctypes.PyDLL keeps it held during a call).
_HOLDS_THE_GIL = """
import ctypes, importlib.util, sys, types
spec = importlib.util.spec_from_file_location("root_conftest", sys.argv[1])
conftest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(conftest)
conftest._NATIVE_WATCHDOG_GRACE = 1
config = types.SimpleNamespace(
    pluginmanager=types.SimpleNamespace(getplugin=lambda name: None, get_plugin=lambda name: None)
)

def test_stuck():
    ctypes.PyDLL(None).sleep(300)

conftest._reset_watchdog(config, "test_stuck", 1)
test_stuck()
"""


def test_a_test_stuck_with_the_gil_held_is_ended_and_named(deadline_scale_factor: float) -> None:
    """Counterexample: a watchdog that is only a Python thread.

    It never runs while the hung code holds the GIL, so the process stays silent until something
    outside kills it (2026-12-27: the Python Compatibility runs, cancelled at their 30-minute limit).
    """
    done = subprocess.run(
        [sys.executable, "-c", _HOLDS_THE_GIL, str(REPO_ROOT / "conftest.py")],
        capture_output=True,
        text=True,
        timeout=40 * deadline_scale_factor,
        check=False,
    )
    assert done.returncode == 1, done.stderr[-2000:]
    assert "test_stuck" in done.stdout + done.stderr


def test_explicit_caller_deadline_is_scaled_not_replaced(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """An env var or --timeout from the caller is the number they meant.

    Counterexample: reading only the ini.  A caller who raised the deadline on
    purpose would silently get 60 s back, which makes the escape hatch a lie.
    """
    conftest = _root_conftest()

    class _Config:
        class option:  # noqa: N801 - mimics pytest's Config.option namespace
            timeout: float | None = None

        @classmethod
        def getvalue(cls, name: str) -> object:
            # pytest-timeout reads --timeout here; its other options are not given.
            return cls.option.timeout if name == "timeout" else None

        @staticmethod
        def getini(name: str) -> str:
            # Only the per-test deadline is declared in the ini (pyproject.toml).
            return "60" if name == "timeout" else ""

    monkeypatch.setenv("PYTEST_TIMEOUT", "300")
    assert conftest._per_test_base_seconds(_Config) == pytest.approx(300.0)

    # Both given: --timeout beats the env var, in pytest-timeout's own precedence.
    _Config.option.timeout = 120
    assert conftest._per_test_base_seconds(_Config) == pytest.approx(120.0)

    monkeypatch.delenv("PYTEST_TIMEOUT")
    _Config.option.timeout = 120
    assert conftest._per_test_base_seconds(_Config) == pytest.approx(120.0)

    _Config.option.timeout = None
    assert conftest._per_test_base_seconds(_Config) == pytest.approx(60.0)


DECLARED_DEADLINES = """
import pytest


@pytest.mark.timeout(10)
def test_declared():
    pass


@pytest.mark.timeout(10, "thread")
def test_declared_with_a_method():
    pass


@pytest.mark.timeout(timeout=10)
def test_declared_by_keyword():
    pass
"""


def test_a_declared_deadline_is_scaled_where_pytest_timeout_reads_it(
    pytester: pytest.Pytester, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Counterexample: adding the scaled marker behind the declared one.

    pytest-timeout reads only the closest (first) timeout marker, so a scaled
    marker appended after ``@pytest.mark.timeout(10)`` was never read: at load
    x1.4 the markers were [(10,), (14.19,)] and pytest-timeout enforced 10 s
    (measured 2026-09-26; unnoticed since 2026-08-17).
    The enforced deadline is read here through pytest-timeout's own resolution,
    with the load factor fixed so the answer does not depend on this machine.
    """
    conftest = _root_conftest()
    monkeypatch.setattr(conftest, "_DEADLINE_SCALE", 2.0)
    monkeypatch.setattr(conftest, "_WATCHDOG_TIMEOUT", 90)
    items = pytester.getitems(DECLARED_DEADLINES)

    conftest.pytest_collection_modifyitems(items[0].config, items)

    for item in items:
        enforced = pytest_timeout._get_item_settings(item).timeout
        assert enforced == pytest.approx(20.0), f"{item.name}: pytest-timeout enforces {enforced}"
        # The root conftest's own reading is the number pytest-timeout enforces...
        assert conftest.enforced_deadline(item) == pytest.approx(enforced)
        # ...and the watchdog stays at least 30 s above it.
        assert conftest._watchdog_timeout_for_item(item) >= enforced + 30.0
    # The scaled marker keeps the declared method.
    assert pytest_timeout._get_item_settings(items[1]).method == "thread"


@pytest.mark.timeout(123)
def test_a_test_reads_the_deadline_pytest_timeout_enforces_on_it(
    request: pytest.FixtureRequest, per_test_deadline: float | None
) -> None:
    """The root conftest's per_test_deadline fixture — what a test budgets a subprocess
    from — is the deadline pytest-timeout enforces on that very test, at this run's load."""
    enforced = pytest_timeout._get_item_settings(request.node).timeout
    assert per_test_deadline == pytest.approx(enforced)
    assert enforced >= 123
