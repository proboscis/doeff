"""Regression test: a commit that adds a workspace package without registering it in both package tables is stopped at commit time.

Four packages reached main without a row in the contract table ([[tool.doeff.contract-tests]] of pyproject.toml) or the release
tables (docs/release-publish-runbook.md), and each miss first showed in the daily full run. scripts/check_package_registration.py
judges the staged snapshot, and both commit hook routes run it: the package-registration entry of .pre-commit-config.yaml and the
plain hook scripts/git-hooks/pre-commit. In a model repo, staging an unregistered package must fail on both routes and name the
package -- for a contract-table-only miss and for a release-table-only miss -- and staging it registered in both must pass.
"""

from __future__ import annotations

from pathlib import Path

import pytest

pytest.importorskip("pre_commit", reason="venv without pre-commit (the Python Compatibility CI installs only maturin and pyright of the dev group)")

from tests._commit_hook_model import HookRoute, copy_hooks, git, hook_env, run_route  # noqa: E402

NEW = "doeff-unregistered-sample"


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
    copy_hooks(repo)
    _package(repo, "doeff")
    _tables(repo, contract=["doeff"], release=["doeff"])
    git(repo, "init", "-q")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "base")  # no hook is installed in the fresh model repo
    return repo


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
    git(model, "add", "-A")
    result = run_route(route, "package-registration", model, hook_env(tmp_path))
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert NEW in output and missing_from in output, output


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
def test_package_registered_in_both_tables_passes(model: Path, tmp_path: Path, route: HookRoute) -> None:
    _package(model, NEW)
    _tables(model, contract=["doeff", NEW], release=["doeff", NEW])
    git(model, "add", "-A")
    result = run_route(route, "package-registration", model, hook_env(tmp_path))
    assert result.returncode == 0, result.stdout + result.stderr


@pytest.mark.parametrize("route", ROUTES, ids=[route.value for route in ROUTES])
def test_the_staged_snapshot_is_judged_not_the_working_tree(model: Path, tmp_path: Path, route: HookRoute) -> None:
    """A registration written in the working tree but not staged does not pass the commit."""
    _package(model, NEW)
    git(model, "add", "-A")
    _tables(model, contract=["doeff", NEW], release=["doeff", NEW])
    result = run_route(route, "package-registration", model, hook_env(tmp_path))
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
    git(model, "add", "-A")
    result = run_route(route, "package-registration", model, hook_env(tmp_path))
    output = result.stdout + result.stderr
    assert result.returncode != 0, output
    assert "non-empty" in output, output
