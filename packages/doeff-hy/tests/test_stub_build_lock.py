"""The --build runs of one uv sync expand one package at a time (doeff_hy._static_stub.build_lock).

uv builds the hooked packages of a sync side by side and each --build starts up to four expansion children, so a cold sync held about 1.4 GiB
at once; under one lock per uv process it held 0.56 GiB. Two syncs keep their own lock and do not wait on each other.
"""

import fcntl
import types
from pathlib import Path

import pytest

from doeff_hy import _static_stub

STATS = {30: "30 (python) S 20 1 1", 20: "20 (uv) S 10 1 1", 10: "10 (bash) S 1 1 1", 31: "31 (python) S 21 1 1", 21: "21 (uv) S 10 1 1"}


def test_installer_pid_walks_up_to_the_nearest_uv() -> None:
    assert _static_stub.installer_pid(30, STATS.get) == 20
    assert _static_stub.installer_pid(10, STATS.get) is None
    assert _static_stub.installer_pid(99, STATS.get) is None


def test_builds_of_one_uv_share_a_lock_and_two_uvs_do_not(tmp_path: Path) -> None:
    both = {**STATS, 32: "32 (python) S 20 1 1"}
    assert _static_stub.build_lock(tmp_path, 30, both.get) == _static_stub.build_lock(tmp_path, 32, both.get)
    assert _static_stub.build_lock(tmp_path, 30, both.get) != _static_stub.build_lock(tmp_path, 31, both.get)
    assert _static_stub.build_lock(tmp_path, 10, both.get).name == "stub-build-pid-10.lock"


def test_build_holds_the_lock_while_it_expands(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    # While build_stubs runs, a second taker of the same lock file is refused; once --build returns, the lock is free again.
    lock_path = tmp_path / "stub-build-uv-7.lock"
    monkeypatch.setattr(_static_stub, "default_cache_dir", lambda: tmp_path)
    monkeypatch.setattr(_static_stub, "build_lock", lambda lock_dir, pid: lock_dir / lock_path.name)
    seen = types.SimpleNamespace(refused=False)

    def build(root: Path, directories: list[Path], out: Path | None = None) -> _static_stub.Built:
        with lock_path.open("a") as other:
            try:
                fcntl.flock(other, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                seen.refused = True
        return _static_stub.Built((), (), (), ())

    monkeypatch.setattr(_static_stub, "build_stubs", build)
    assert _static_stub.main(["--build", "--root", str(tmp_path), str(tmp_path)]) == 0
    assert seen.refused
    with lock_path.open("a") as after:
        fcntl.flock(after, fcntl.LOCK_EX | fcntl.LOCK_NB)
