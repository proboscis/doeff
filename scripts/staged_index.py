"""Git access shared by the registration hooks."""

import subprocess
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class UnreadableIndex:
    """The staged files could not be read, with the reason."""

    reason: str


def git(repo: Path, *args: str) -> str:
    """Return the stdout of `git -C repo args`, raising CalledProcessError when git fails."""
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def repo_root() -> Path:
    """Return the top-level directory of the git repository containing the current directory."""
    return Path(git(Path.cwd(), "rev-parse", "--show-toplevel").strip())
