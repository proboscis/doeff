"""Regression test: a commit that adds a workspace package without registering it in both package tables is stopped at commit time.

Four packages reached main without a row in the contract table ([[tool.doeff.contract-tests]] of pyproject.toml) or the release
tables (docs/release-publish-runbook.md), and each miss first showed in the daily full run. scripts/check_package_registration.py
judges the staged snapshot, and both commit hook routes run it: the package-registration entry of .pre-commit-config.yaml and the
plain hook scripts/git-hooks/pre-commit. In a model repo, staging an unregistered package must fail on both routes and name the
package -- for a contract-table-only miss and for a release-table-only miss -- and staging it registered in both must pass.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from enum import Enum
from pathlib import Path

import pytest

pytest.importorskip("pre_commit", reason="venv without pre-commit (the Python Compatibility CI installs only maturin and pyright of the dev group)")

ROOT = Path(__file__).resolve().parents[1]
NEW = "doeff-unregistered-sample"
# uv.lock of the model repo: the plain hook calls pre-commit (and the semgrep entries call semgrep) at the uv.lock version.
FAKE_LOCK = "".join(
    f'\n[[package]]\nname = "{name}"\nversion = "0.0.0-fake"\nsource = {{ registry = "https://pypi.org/simple" }}\n'
    for name in ("pre-commit", "semgrep")
)
# A fake uv. `uv tool run --python V --from <tool>==<version> <tool> ...` (scripts/precommit_locked.py, scripts/semgrep_locked.py) runs this
# environment's pre-commit, and answers for semgrep with no findings (the semgrep entries are not under test here). The hook entries
# `uv run --no-project --python 3.12 python <script> ...` run the script with this interpreter.
FAKE_UV = f"""#!{sys.executable}
import os, sys
args = sys.argv[1:]
if args[:2] == ["tool", "run"]:
    if args[6] == "pre-commit":
        os.execv({sys.executable!r}, [{sys.executable!r}, "-m", "pre_commit", *args[7:]])
    raise SystemExit(0)
rest = args[args.index("python") + 1:]
os.execv({sys.executable!r}, [{sys.executable!r}, *rest])
"""


def _git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
        check=True, capture_output=True, text=True,
    )


def _package(repo: Path, name: str) -> None:
    (repo / "packages" / name).mkdir(parents=True, exist_ok=True)
    (repo / "packages" / name / "pyproject.toml").write_text(f'[project]\nname = "{name}"\n', encoding="utf-8")


def _tables(repo: Path, *, contract: list[str], release: list[str]) -> None:
    rows = "".join(
        f'\n[[tool.doeff.contract-tests]]\nprefix = "packages/{name}/"\nreason = "sample"\n' for name in contract
    )
    (repo / "pyproject.toml").write_text(
        '[project]\nname = "model"\n\n[tool.uv.workspace]\nmembers = ["packages/*"]\n' + rows, encoding="utf-8"
    )
    independent = "| `doeff-other-public` | x |\n" + "".join(f"| `{name}` | x |\n" for name in release if name != "doeff")
    (repo / "docs").mkdir(exist_ok=True)
    (repo / "docs" / "release-publish-runbook.md").write_text(
        "# Runbook\n\n### Packages released by the root tag\n\n| Package | Note |\n|---|---|\n| `doeff` | x |\n\n"
        f"### Packages released independently\n\n| Package | Note |\n|---|---|\n{independent}\n"
        "### Packages not published\n\n| Package | Note |\n|---|---|\n| `doeff-private` | x |\n",
        encoding="utf-8",
    )


@pytest.fixture
def model(tmp_path: Path) -> Path:
    """A model repo with one registered package committed, the tracked scripts/ (the check and both hook routes) and the hook config."""
    repo = tmp_path / "repo"
    tracked = subprocess.run(["git", "ls-files", "scripts"], cwd=ROOT, capture_output=True, text=True, check=True).stdout.split()
    for rel in (*tracked, ".pre-commit-config.yaml"):
        (repo / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / rel, repo / rel)
    (repo / "uv.lock").write_text("version = 1\n" + FAKE_LOCK, encoding="utf-8")
    _package(repo, "doeff")
    _tables(repo, contract=["doeff"], release=["doeff"])
    _git(repo, "init", "-q")
    _git(repo, "add", "-A")
    _git(repo, "commit", "-q", "-m", "base")  # no hook is installed in the fresh model repo
    return repo


def _env(tmp_path: Path) -> dict[str, str]:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    (bin_dir / "uv").write_text(FAKE_UV, encoding="utf-8")
    (bin_dir / "uv").chmod(0o755)
    # A closed environment: the fake uv first, then the dirs of the tools the hooks call (git, sh, this python).
    tool_dirs = [str(bin_dir), *(str(Path(shutil.which(tool) or tool).parent) for tool in ("git", "sh")), str(Path(sys.executable).parent)]
    return {"PATH": os.pathsep.join(tool_dirs), "HOME": str(tmp_path), "PYTHONDONTWRITEBYTECODE": "1", "PRE_COMMIT_HOME": str(tmp_path / "pc")}


class HookRoute(Enum):
    """The two commit hook routes that run the check: the plain hook file, and the pre-commit entry of the config."""

    PLAIN = "plain"
    PRE_COMMIT = "pre-commit"


def _route_command(route: HookRoute) -> list[str]:
    """Return the command that fires one hook route at the model repo's root."""
    match route:
        case HookRoute.PLAIN:
            return ["sh", "scripts/git-hooks/pre-commit"]
        case HookRoute.PRE_COMMIT:
            return [sys.executable, "-m", "pre_commit", "run", "package-registration"]


def _run_route(route: HookRoute, repo: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    """Run one hook route in the model repo and return its result."""
    command = _route_command(route)
    return subprocess.run(command, cwd=repo, env={**env, "DOEFF_PRE_COMMIT_FROM_TREE": "1"}, capture_output=True, text=True, check=False)


ROUTES = tuple(HookRoute)


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
@pytest.mark.parametrize(
    ("contract", "release", "missing_from"),
    [
        (["doeff"], ["doeff", NEW], "[[tool.doeff.contract-tests]]"),
        (["doeff", NEW], ["doeff"], "docs/release-publish-runbook.md"),
    ],
    ids=["contract-table-missing", "release-table-missing"],
)
def test_unregistered_package_stops_the_commit(
    model: Path, tmp_path: Path, route: HookRoute, contract: list[str], release: list[str], missing_from: str
) -> None:
    _package(model, NEW)
    _tables(model, contract=contract, release=release)
    _git(model, "add", "-A")
    result = _run_route(route, model, _env(tmp_path))
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert NEW in output and missing_from in output, output


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
def test_package_registered_in_both_tables_passes(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _package(model, NEW)
    _tables(model, contract=["doeff", NEW], release=["doeff", NEW])
    _git(model, "add", "-A")
    result = _run_route(route, model, _env(tmp_path))
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
def test_the_staged_snapshot_is_judged_not_the_working_tree(model: Path, tmp_path: Path, route: HookRoute) -> None:
    """A registration written in the working tree but not staged does not pass the commit."""
    _package(model, NEW)
    _git(model, "add", "-A")
    _tables(model, contract=["doeff", NEW], release=["doeff", NEW])
    result = _run_route(route, model, _env(tmp_path))
    assert result.returncode != 0 and NEW in result.stdout + result.stderr


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
def test_an_exemption_without_a_reason_stops_the_commit(model: Path, tmp_path: Path, route: HookRoute) -> None:
    """The check reads the contract table with the row checks of the test selection's reader (scripts/run_changed_tests.py), so an
    exemption row with an empty reason stops the commit instead of first failing the daily run."""
    _package(model, NEW)
    _tables(model, contract=["doeff", NEW], release=["doeff", NEW])
    pyproject = model / "pyproject.toml"
    registered = f'prefix = "packages/{NEW}/"\nreason = "sample"'
    pyproject.write_text(pyproject.read_text(encoding="utf-8").replace(registered, f'prefix = "packages/{NEW}/"\nreason = ""'), encoding="utf-8")
    _git(model, "add", "-A")
    result = _run_route(route, model, _env(tmp_path))
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert "non-empty" in output, output
