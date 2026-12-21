"""Commit-time check that every workspace package is registered in both hand-kept package tables.

The two tables:

1. the contract table `[[tool.doeff.contract-tests]]` of the root pyproject.toml (a contract set or an exemption with a reason
   per package -- read by scripts/run_changed_tests.py), and
2. the release classification tables of docs/release-publish-runbook.md (root tag / independent / not published).

Four packages in a row reached main without a row in one of them, and the miss first showed in the daily full test run: the two
tests that check the tables (tests/test_contract_table_follows_packages.py, tests/test_release_publish_contract.py) are not run
by the commit hooks. This script is the one judgment shared by the commit hooks (the package-registration entry of
.pre-commit-config.yaml and scripts/git-hooks/pre-commit) and by those two daily tests, so the three cannot disagree.

Usage (at the repo root): `python scripts/check_package_registration.py` -- judges the staged snapshot (the git index), not the
working tree, and only when the commit stages a `packages/*/pyproject.toml` or one of the two tables. It reads files only (no
test, no build). Exit 0 = registered (or nothing relevant staged), 1 = gaps named on stderr, 2 = the index could not be read.
Standard library only.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from run_changed_tests import (  # noqa: E402
    ContractExemption,
    ContractRow,
    ContractTable,
    PackageUnits,
    StopError,
    table_gaps,
    workspace_packages,
)

ROOT_PYPROJECT = "pyproject.toml"
RUNBOOK = "docs/release-publish-runbook.md"
PACKAGE_PYPROJECT = re.compile(r"^packages/[^/]+/pyproject\.toml$")

# The runbook's three release classification tables.
ROOT_RELEASE_TABLE = "### Packages released by the root tag"
INDEPENDENT_RELEASE_TABLE = "### Packages released independently"
NOT_PUBLISHED_TABLE = "### Packages not published"
RELEASE_TABLES = (ROOT_RELEASE_TABLE, INDEPENDENT_RELEASE_TABLE, NOT_PUBLISHED_TABLE)


@dataclass(frozen=True)
class RegistrationGaps:
    """Packages missing from each table: contract = dir prefixes (`packages/<name>/`), release = project names."""

    contract: tuple[str, ...]
    release: tuple[str, ...]

    @property
    def empty(self) -> bool:
        """Return True when neither table is missing a package."""
        return not self.contract and not self.release


def markdown_package_table(runbook_text: str, heading: str) -> set[str]:
    """Package names in the first cell (written as `name` in backticks) of the table under one runbook heading."""
    lines = runbook_text.splitlines()
    try:
        start = lines.index(heading)
    except ValueError as exc:
        raise AssertionError(f"Runbook is missing heading: {heading}") from exc
    packages: set[str] = set()
    for line in lines[start + 1 :]:
        if line.startswith(("## ", "### ")):
            break
        if not line.startswith("|") or "---" in line:
            continue
        match = re.fullmatch(r"`([^`]+)`", line.split("|")[1].strip())
        if match:
            packages.add(match.group(1))
    if not packages:
        raise AssertionError(f"Runbook table under {heading} has no package rows")
    return packages


def release_classified_packages(repo: Path) -> set[str]:
    """Every package name classified by one of the runbook's three release tables."""
    text = (repo / RUNBOOK).read_text(encoding="utf-8")
    return set().union(*(markdown_package_table(text, heading) for heading in RELEASE_TABLES))


def workspace_package_names(repo: Path) -> set[str]:
    """The project names of `packages/*/pyproject.toml`."""
    return {
        tomllib.loads(path.read_text(encoding="utf-8"))["project"]["name"]
        for path in repo.glob("packages/*/pyproject.toml")
    }


def contract_table_prefixes(repo: Path) -> ContractTable:
    """Return the contract table rows read by prefix only, without requiring the listed test files that a tables-only snapshot lacks.

    The full reader (read_contract_table) also requires every listed test file; the daily test checks that requirement.
    """
    config = tomllib.loads((repo / ROOT_PYPROJECT).read_text(encoding="utf-8"))
    raw_rows = config.get("tool", {}).get("doeff", {}).get("contract-tests") or []
    rows = [row for row in raw_rows if isinstance(row, dict) and isinstance(row.get("prefix"), str)]
    return ContractTable(
        rows=tuple(ContractRow(prefix=r["prefix"], tests=tuple(r.get("tests", ()))) for r in rows if "tests" in r),
        exemptions=tuple(ContractExemption(prefix=r["prefix"], reason=str(r.get("reason", ""))) for r in rows if "tests" not in r),
    )


def registration_gaps(repo: Path, table: ContractTable | None = None) -> RegistrationGaps:
    """The one judgment: packages missing from the contract table and from the release tables. `table` defaults to the prefix-only read."""
    units: PackageUnits = workspace_packages(repo)
    contract = table_gaps(table if table is not None else contract_table_prefixes(repo), units).uncovered
    release = tuple(sorted(workspace_package_names(repo) - release_classified_packages(repo)))
    return RegistrationGaps(contract=contract, release=release)


def _git(repo: Path, *args: str) -> str:
    """Return the stdout of `git -C repo args`, raising CalledProcessError when git fails."""
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def _repo_root() -> Path:
    """Return the top-level directory of the git repository containing the current directory."""
    return Path(_git(Path.cwd(), "rev-parse", "--show-toplevel").strip())


def _relevant(path: str) -> bool:
    return path in (ROOT_PYPROJECT, RUNBOOK) or bool(PACKAGE_PYPROJECT.match(path))


def staged_gaps(repo: Path) -> RegistrationGaps:
    """Return the gaps of the staged inputs laid out in a temporary dir, empty when the commit stages none of them."""
    staged = _git(repo, "diff", "--cached", "--name-only", "-z").split("\0")
    if not any(_relevant(path) for path in staged if path):
        return RegistrationGaps(contract=(), release=())
    indexed = [p for p in _git(repo, "ls-files", "-z", "--", ROOT_PYPROJECT, RUNBOOK, "packages/*/pyproject.toml").split("\0") if _relevant(p)]
    with tempfile.TemporaryDirectory(prefix="doeff-package-registration-") as tmp:
        subprocess.run(
            ["git", "-C", str(repo), "checkout-index", f"--prefix={tmp}/", "--", *indexed],
            check=True, capture_output=True,
        )
        return registration_gaps(Path(tmp))


@dataclass(frozen=True)
class UnreadableIndex:
    """The staged tables could not be read, with the reason."""

    reason: str


Outcome = RegistrationGaps | UnreadableIndex


def read_outcome() -> Outcome:
    """Return the gaps of the staged snapshot of the current repo, empty when nothing relevant is staged, or UnreadableIndex."""
    try:
        return staged_gaps(_repo_root())
    except (StopError, AssertionError, subprocess.CalledProcessError, OSError, tomllib.TOMLDecodeError, KeyError) as exc:
        return UnreadableIndex(reason=str(exc))


def _gap_lines(gaps: RegistrationGaps) -> list[str]:
    """Return one message line per package missing from a table."""
    contract = [
        f"package registration: {prefix} has no row in [[tool.doeff.contract-tests]] of pyproject.toml"
        " -- add a contract set, or a prefix and reason row saying why none is needed"
        for prefix in gaps.contract
    ]
    release = [
        f"package registration: {name} is not classified in {RUNBOOK} -- add it to the root tag, independent or not published table"
        for name in gaps.release
    ]
    return contract + release


def report(outcome: Outcome) -> int:
    """Print the outcome on stderr when it is not clean, returning 0 for no gaps, 1 for gaps, 2 for an unreadable index."""
    match outcome:
        case UnreadableIndex(reason=reason):
            print(f"package registration: cannot read the staged tables: {reason}", file=sys.stderr)
            return 2
        case RegistrationGaps() as gaps:
            for line in _gap_lines(gaps):
                print(line, file=sys.stderr)
            return 0 if gaps.empty else 1


def main() -> int:
    """Return the exit status for the staged snapshot of the current repo."""
    return report(read_outcome())


if __name__ == "__main__":
    raise SystemExit(main())
