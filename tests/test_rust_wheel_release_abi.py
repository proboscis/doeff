"""Test that the store of Rust wheels (release rust-wheels) is filled for both consuming ABIs.

Until 2026-11-29 the workflow built only `--python 3.14t`. Consumers on a non-free-threaded 3.14 ask for cp314 keys, so the backend's
remote lookup got 404 and they had to build doeff-vm themselves (or stopped where building is refused). This test reads two defenses:

1. .github/workflows/rust-wheels.yml builds both 3.14t and 3.14, one matrix job each, with fail-fast off.
2. tools/rust_wheel_release.py stops before uploading when a reported wheel carries a CPython ABI other than the requested `--python`
   (uv can resolve `3.14` to an installed 3.14t; the run must not go green reporting 3.14t wheels as the cp314 result).
"""

from __future__ import annotations

import importlib.util
import re
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

import pytest
import yaml

REPO = Path(__file__).resolve().parents[1]
WORKFLOW = REPO / ".github" / "workflows" / "rust-wheels.yml"
BUILD_ADR = REPO / "docs" / "adr" / "defadr_doeff_build_001_one_rust_wheel_entry.hy"
CARGO_BACKEND_PACKAGE = "packages/doeff-cargo-backend"
_MATURIN_EXACT_RE = re.compile(r"^maturin==[0-9]+(?:\.[0-9]+)*(?:(?:a|b|rc)[0-9]+)?$")
_REQ_NAME_RE = re.compile(r"^([A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?)")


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


def _compiler_backends() -> set[str]:
    """Build-backend module names listed in COMPILERS of ADR-DOE-BUILD-001 (backends that delegate to doeff_cargo_backend)."""
    match = re.search(r"\(val\s+COMPILERS\s+#\{([^}]*)\}\)", BUILD_ADR.read_text(encoding="utf-8"))
    assert match is not None, f"COMPILERS set not found in {BUILD_ADR}"
    paths = re.findall(r'"([^"]+)"', match.group(1))
    assert paths, f"COMPILERS set is empty in {BUILD_ADR}"
    return {Path(p).stem for p in paths}


def _cargo_backend_packages() -> list[str]:
    """Package dirs whose pyproject builds through doeff_cargo_backend directly or via a COMPILERS backend."""
    backends = {"doeff_cargo_backend", *_compiler_backends()}
    return sorted(
        f"packages/{pyproject.parent.name}"
        for pyproject in (REPO / "packages").glob("*/pyproject.toml")
        if tomllib.loads(pyproject.read_text(encoding="utf-8")).get("build-system", {}).get("build-backend") in backends
    )


@dataclass(frozen=True)
class _MaturinPinCheck:
    pin: str | None
    error: str | None


def _source_maturin_check(source: str, specs: list[str]) -> _MaturinPinCheck:
    """Check one source's requirement list; return the exact pin or the error message."""
    matches = [
        re.sub(r"\s+", "", cleaned)
        for spec in specs
        if (cleaned := spec.strip())
        and (name_match := _REQ_NAME_RE.match(cleaned)) is not None
        and name_match.group(1).lower() == "maturin"
    ]
    if len(matches) == 0:
        return _MaturinPinCheck(pin=None, error=f"{source}: missing maturin specifier")
    if len(matches) > 1:
        return _MaturinPinCheck(pin=None, error=f"{source}: multiple maturin specifiers: {matches}")
    if not _MATURIN_EXACT_RE.fullmatch(matches[0]):
        return _MaturinPinCheck(pin=None, error=f"{source}: maturin must be pinned with == (got {matches[0]!r})")
    return _MaturinPinCheck(pin=matches[0], error=None)


def _maturin_pin_errors(specs_by_source: dict[str, list[str]]) -> list[str]:
    """Return errors when any source lacks maturin, repeats it, uses a non-exact specifier, or disagrees on the version."""
    checked = {source: _source_maturin_check(source, specs) for source, specs in sorted(specs_by_source.items())}
    errors = [result.error for result in checked.values() if result.error is not None]
    pinned = {source: result.pin for source, result in checked.items() if result.pin is not None}
    if len(set(pinned.values())) > 1:
        return [*errors, f"maturin pin mismatch across packages: {pinned}"]
    return errors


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
    assert "packages/doeff-indexer" in packages, packages
    assert [p for p in packages if p not in built] == [], run
    assert [p for p in packages if f"{p}/**" not in paths] == [], paths


def test_all_cargo_backend_packages_pin_one_maturin_version() -> None:
    # Failure case (2026-12-22): a new maturin release changed every wheel key while packages used ranges (>=1.9.3,<2 etc.),
    # causing small workers to run out of memory compiling wheels missing from rust-wheels.
    packages = _cargo_backend_packages()
    assert "packages/doeff-indexer" in packages, packages
    assert len(packages) == 7, packages
    package_specs = {
        f"{pkg}:build-system.requires": list(
            tomllib.loads((REPO / pkg / "pyproject.toml").read_text(encoding="utf-8")).get("build-system", {}).get("requires", [])
        )
        for pkg in packages
    }
    backend_data = tomllib.loads((REPO / CARGO_BACKEND_PACKAGE / "pyproject.toml").read_text(encoding="utf-8"))
    specs_by_source = {
        **package_specs,
        f"{CARGO_BACKEND_PACKAGE}:project.dependencies": list(backend_data.get("project", {}).get("dependencies", [])),
    }
    assert len(specs_by_source) == 8, specs_by_source
    assert _maturin_pin_errors(specs_by_source) == []


@pytest.mark.parametrize(
    ("specs_by_source", "expected"),
    [
        ({"packages/a:build-system.requires": ["maturin>=1.9.3,<2"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "pinned with =="),
        ({"packages/a:build-system.requires": ["maturin~=1.16.0"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "pinned with =="),
        ({"packages/a:build-system.requires": ["maturin==1.16.*"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "pinned with =="),
        ({"packages/a:build-system.requires": ["maturin==1.15.0"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "mismatch"),
        ({"packages/a:build-system.requires": ["hatchling"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "missing maturin"),
        ({"packages/a:build-system.requires": ["maturin==1.16.0", "maturin>=1.0"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, "multiple maturin"),
        ({"packages/a:build-system.requires": ["maturin==1.16.0"], "packages/b:project.dependencies": ["maturin==1.16.0"]}, None),
    ],
)
def test_maturin_pin_check_rejects_range_mismatch_and_missing(specs_by_source: dict[str, list[str]], expected: str | None) -> None:
    errors = _maturin_pin_errors(specs_by_source)
    if expected is None:
        assert errors == []
    else:
        assert any(expected in err for err in errors), errors
