"""Model repo pieces shared by the tests that fire a commit hook entry on both routes (the plain hook and the pre-commit entry)."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from enum import Enum
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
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


def git(repo: Path, *args: str) -> None:
    subprocess.run(
        ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.com", *args],
        check=True, capture_output=True, text=True,
    )


def copy_hooks(repo: Path) -> None:
    """Put the tracked scripts/ (the checks and the plain hook), the hook config and a sample uv.lock into the model repo."""
    tracked = subprocess.run(["git", "ls-files", "scripts"], cwd=ROOT, capture_output=True, text=True, check=True).stdout.split()
    for rel in (*tracked, ".pre-commit-config.yaml"):
        (repo / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / rel, repo / rel)
    (repo / "uv.lock").write_text("version = 1\n" + FAKE_LOCK, encoding="utf-8")


def hook_env(tmp_path: Path) -> dict[str, str]:
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir(exist_ok=True)
    (bin_dir / "uv").write_text(FAKE_UV, encoding="utf-8")
    (bin_dir / "uv").chmod(0o755)
    # A closed environment: the fake uv first, then the dirs of the tools the hooks call (git, sh, this python).
    tool_dirs = [str(bin_dir), *(str(Path(shutil.which(tool) or tool).parent) for tool in ("git", "sh")), str(Path(sys.executable).parent)]
    return {"PATH": os.pathsep.join(tool_dirs), "HOME": str(tmp_path), "PYTHONDONTWRITEBYTECODE": "1", "PRE_COMMIT_HOME": str(tmp_path / "pc")}


class HookRoute(Enum):
    """The two commit hook routes that run a check: the plain hook file, and the pre-commit entry of the config."""

    PLAIN = "plain"
    PRE_COMMIT = "pre-commit"


def _route_command(route: HookRoute, hook_id: str) -> list[str]:
    """Return the command that fires ``hook_id`` on one hook route (the plain hook fires every id) at the model repo's root."""
    match route:
        case HookRoute.PLAIN:
            return ["sh", "scripts/git-hooks/pre-commit"]
        case HookRoute.PRE_COMMIT:
            return [sys.executable, "-m", "pre_commit", "run", hook_id]


def run_route(route: HookRoute, hook_id: str, repo: Path, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    """Run one hook route in the model repo and return its result."""
    command = _route_command(route, hook_id)
    return subprocess.run(command, cwd=repo, env={**env, "DOEFF_PRE_COMMIT_FROM_TREE": "1"}, capture_output=True, text=True, check=False)
