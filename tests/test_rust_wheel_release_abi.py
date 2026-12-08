"""Test that the store of Rust wheels (release rust-wheels) is filled for both consuming ABIs.

Until 2026-11-29 the workflow built only `--python 3.14t`. Consumers on a non-free-threaded 3.14 ask for cp314 keys, so the backend's
remote lookup got 404 and they had to build doeff-vm themselves (or stopped where building is refused). This test reads two defenses:

1. .github/workflows/rust-wheels.yml builds both 3.14t and 3.14, one matrix job each, with fail-fast off.
2. tools/rust_wheel_release.py stops before uploading when a reported wheel carries a CPython ABI other than the requested `--python`
   (uv can resolve `3.14` to an installed 3.14t; the run must not go green reporting 3.14t wheels as the cp314 result).
"""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import pytest
import yaml

REPO = Path(__file__).resolve().parents[1]
WORKFLOW = REPO / ".github" / "workflows" / "rust-wheels.yml"


def _release_tool():
    spec = importlib.util.spec_from_file_location("rust_wheel_release", REPO / "tools" / "rust_wheel_release.py")
    module = importlib.util.module_from_spec(spec)
    sys.modules["rust_wheel_release"] = module
    spec.loader.exec_module(module)
    return module


def test_workflow_builds_both_consuming_abis() -> None:
    job = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]["publish"]
    strategy = job.get("strategy", {})
    assert sorted(strategy.get("matrix", {}).get("python", [])) == ["3.14", "3.14t"], strategy
    assert strategy.get("fail-fast") is False, strategy
    runs = [step["run"] for step in job["steps"] if "rust_wheel_release.py" in str(step.get("run", ""))]
    assert len(runs) == 1, runs
    assert runs[0].count("${{ matrix.python }}") == 2, runs[0]


@pytest.mark.parametrize(
    ("python", "wheel", "usable"),
    [
        ("3.14t", "doeff_vm-0.8.0-cp314-cp314t-linux_x86_64.whl", True),
        ("3.14", "doeff_vm-0.8.0-cp314-cp314-linux_x86_64.whl", True),
        ("3.14", "doeff_vm-0.8.0-cp314-cp314t-linux_x86_64.whl", False),
        ("3.14t", "doeff_vm-0.8.0-cp314-cp314-linux_x86_64.whl", False),
        ("3.14", "doeff_linter-0.2.0-py3-none-linux_x86_64.whl", True),
        ("3.14", "doeff_vm-0.8.0-cp312-abi3-linux_x86_64.whl", True),
    ],
)
def test_reported_wheel_abi_is_checked_against_the_requested_python(python: str, wheel: str, usable: bool) -> None:
    tool = _release_tool()
    row = tool.Reported(project="doeff-vm", wheel=Path("/store/doeff-vm-key") / wheel, source="built")
    assert (tool._abi_mismatch(row, python) is None) is usable


def test_mismatched_abi_stops_before_uploading(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    tool = _release_tool()
    wrong = tool.Reported(project="doeff-vm", wheel=tmp_path / "doeff-vm-key" / "doeff_vm-0.8.0-cp314-cp314t-linux_x86_64.whl", source="built")
    monkeypatch.setenv("GITHUB_REPOSITORY", "proboscis/doeff")
    monkeypatch.setattr(tool, "_ensure_release", lambda repo, tag: None)
    monkeypatch.setattr(tool, "_build", lambda package, python, store: (wrong,))
    monkeypatch.setattr(tool, "_upload", lambda repo, tag, reported: pytest.fail(f"uploaded {reported.asset} with a mismatched ABI"))
    monkeypatch.setattr(tool, "_prune", lambda repo, tag: None)
    with pytest.raises(SystemExit) as stopped:
        tool.main(["--tag", "rust-wheels", "--python", "3.14", "packages/doeff-vm"])
    assert "not cp314" in str(stopped.value.code), stopped.value.code


def _cargo_backend_packages() -> list[str]:
    """Package dirs whose pyproject builds through doeff_cargo_backend (the backend that looks the wheel up in the store)."""
    return sorted(
        f"packages/{pyproject.parent.name}"
        for pyproject in (REPO / "packages").glob("*/pyproject.toml")
        if 'build-backend = "doeff_cargo_backend"' in pyproject.read_text(encoding="utf-8")
    )


def test_workflow_uploads_every_cargo_backend_package() -> None:
    # Failure case (2026-12-08): doeff-watch built through the backend but was missing from this workflow, so its key was never in the
    # store and every daily run of a consumer (moneta) built it again on an empty machine.
    workflow = yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))
    triggers = workflow.get("on", workflow.get(True, {}))
    paths = triggers["push"]["paths"]
    run = next(step["run"] for step in workflow["jobs"]["publish"]["steps"] if "rust_wheel_release.py" in str(step.get("run", "")))
    built = run.split()
    packages = _cargo_backend_packages()
    assert "packages/doeff-watch" in packages, packages
    assert [p for p in packages if p not in built] == [], run
    assert [p for p in packages if f"{p}/**" not in paths] == [], paths
