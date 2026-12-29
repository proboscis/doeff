"""Regression test: a commit that marks a Python test realtime without listing it in tests/realtime_tests.toml is stopped at commit time.

Twice a marked test reached main without its row, and the miss first showed as a failure of every Python version of the GitHub workflow.
scripts/check_realtime_registry.py judges the staged snapshot, and both commit hook routes run it: the realtime-registry entry of
.pre-commit-config.yaml and the plain hook scripts/git-hooks/pre-commit.
"""

from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

pytest.importorskip("pre_commit", reason="venv without pre-commit (the Python Compatibility CI installs only maturin and pyright of the dev group)")

from tests._commit_hook_model import HookRoute, copy_hooks, git, hook_env, run_route  # noqa: E402

TEST_FILE = "packages/sample/tests/test_wait.py"
LISTED = f"{TEST_FILE}::test_listed"
ADDED = f"{TEST_FILE}::test_added"
SUITE = "packages/sample/tests/blackbox"


def _marked(*names: str) -> str:
    return "import pytest\n" + "".join(f"\n@pytest.mark.realtime\ndef {name}():\n    pass\n" for name in names)


def _write(repo: Path, relative: str, text: str) -> None:
    (repo / relative).parent.mkdir(parents=True, exist_ok=True)
    (repo / relative).write_text(text, encoding="utf-8")


def _list(repo: Path, *keys: str) -> None:
    rows = "".join(f'"{key}" = "sample"\n' for key in keys)
    _write(repo, "tests/realtime_tests.toml", f'[tests]\n{rows}\n[suites]\n"{SUITE}" = "sample"\n')


@pytest.fixture
def model(tmp_path: Path) -> Path:
    """A model repo with one marked and listed test committed, and the tracked hooks."""
    repo = tmp_path / "repo"
    copy_hooks(repo)
    _write(repo, TEST_FILE, _marked("test_listed"))
    _list(repo, LISTED)
    git(repo, "init", "-q")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "base")  # no hook is installed in the fresh model repo
    return repo


@pytest.fixture(params=tuple(HookRoute), ids=lambda route: route.value)
def route(request: pytest.FixtureRequest) -> HookRoute:
    """Each of the two hook routes."""
    return request.param


def _commit_check(route: HookRoute, model: Path, tmp_path: Path) -> subprocess.CompletedProcess[str]:
    return run_route(route, "realtime-registry", model, hook_env(tmp_path))


def test_a_mark_without_a_row_stops_the_commit_and_shows_the_row(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _write(model, TEST_FILE, _marked("test_listed", "test_added"))
    git(model, "add", "-A")
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert f'"{ADDED}" = "' in output, output
    assert LISTED not in output, output


def test_a_mark_with_its_row_passes(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _write(model, TEST_FILE, _marked("test_listed", "test_added"))
    _list(model, LISTED, ADDED)
    git(model, "add", "-A")
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode == 0, output


def test_a_row_that_is_not_staged_does_not_count(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _write(model, TEST_FILE, _marked("test_listed", "test_added"))
    git(model, "add", "-A")
    _list(model, LISTED, ADDED)
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode != 0 and ADDED in output, output


def test_changes_without_a_counted_mark_pass(model: Path, tmp_path: Path, route: HookRoute) -> None:
    """A test without the mark, and a marked file in a registered suite, need no row."""
    _write(model, "packages/sample/tests/test_plain.py", "def test_plain():\n    pass\n")
    _write(model, f"{SUITE}/test_box.py", _marked("test_box"))
    git(model, "add", "-A")
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode == 0, output


def test_a_staged_row_without_its_mark_stops_the_commit(model: Path, tmp_path: Path, route: HookRoute) -> None:
    gone = "packages/sample/tests/test_gone.py"
    _list(model, LISTED, ADDED, gone, "packages/sample/tests/test_other.hy::test_hy")
    git(model, "add", "-A")
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert f"lists {ADDED}," in output and f"lists {gone}," in output, output
    assert LISTED not in output and "test_other.hy" not in output, output


def test_an_unreadable_marked_file_stops_the_commit(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _write(model, TEST_FILE, _marked("test_listed") + "def broken(:\n")
    git(model, "add", "-A")
    result = _commit_check(route, model, tmp_path)
    output = result.stdout + result.stderr
    assert result.returncode != 0 and "cannot read the staged files" in output, output
