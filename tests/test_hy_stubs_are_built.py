"""The .pyi of Hy modules are made by each package's build, not committed (tools/doeff_hy_stub_hook.py).

A committed .pyi reached main stale more than 10 times: a commit changed a .hy without regenerating it (no commit hook ran, another .hy's macro
changed, the tool changed), and users' strict type checks read the new names as Unknown. With the .pyi made at every install, a stale one has
nowhere to live — as long as no tool .pyi is tracked again and every package with tool .pyi runs the hook on the files it depends on.

- No tracked .pyi carries the tool's mark (a tracked one would be the stale copy again; the build leaves files it did not make alone only if hand-written).
- Every package dir holding a tool .pyi is under the stub-dirs of a package's build hook, and the venv's stubs packages hold exactly the .pyi
  of the .hy (and the hand-written .pyi) under those dirs.
- Each such package links the hook, lists its .hy and the doeff-hy tool and macros in uv's cache-keys (uv runs the build again only when a key
  changes), requires the third-party modules the expansion imports, puts the git-ignored .pyi into the wheel (artifacts), and ignores them in git.
- An editable install never writes into the source tree (it may be read-only): the .pyi go to <package>-stubs packages of the venv (PEP 561),
  where a type checker reads them, and a .hy that cannot be expanded stops the install with the reason.
"""

import json
import os
import shutil
import stat
import subprocess
import sys
import sysconfig
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import pytest
import tomllib

ROOT = Path(__file__).resolve().parents[1]
#: Line 1 of a .pyi the tool makes (doeff_hy._static_stub.MARK_HEAD — kept as text so this check does not import Hy).
MARK_HEAD = "# doeff_hy._static_stub "
HOOK = ROOT / "tools" / "doeff_hy_stub_hook.py"
#: The environment variable that turns the hook off (read from the hook as text, so this check does not import it).
STUBS_ENV = (HOOK.read_text(encoding="utf-8").split('STUBS_ENV = "', 1)[1]).split('"', 1)[0]


@dataclass(frozen=True)
class StubPackage:
    """What one package's pyproject says about making its .pyi (the hook's settings, uv's cache-keys, the build requirements, the artifacts)."""

    directory: Path
    stub_root: str
    stub_dirs: tuple[str, ...]
    cache_keys: frozenset[str]
    requires: tuple[str, ...]
    artifacts: tuple[str, ...]


def _table(value: object, *path: str) -> dict[str, object]:
    """The TOML table at path ({} when absent — a package without the hook has no such table)."""
    for name in path:
        value = value.get(name, {}) if isinstance(value, dict) else {}
    return value if isinstance(value, dict) else {}


def _strings(value: object) -> tuple[str, ...]:
    return tuple(str(item) for item in value) if isinstance(value, list) else ()


def _stub_packages() -> dict[Path, StubPackage]:
    """The packages whose build runs the stub hook (the ones that name stub-dirs under [tool.hatch.build.hooks.custom])."""
    found: dict[Path, StubPackage] = {}
    for pyproject in sorted(ROOT.glob("packages/*/pyproject.toml")):
        loaded = tomllib.loads(pyproject.read_text(encoding="utf-8"))
        custom = _table(loaded, "tool", "hatch", "build", "hooks", "custom")
        if "stub-dirs" not in custom:
            continue
        keys = _table(loaded, "tool", "uv").get("cache-keys")
        found[pyproject.parent] = StubPackage(
            pyproject.parent,
            str(custom.get("stub-root", "")),
            _strings(custom["stub-dirs"]),
            frozenset(str(entry.get("file")) for entry in keys if isinstance(entry, dict)) if isinstance(keys, list) else frozenset(),
            _strings(_table(loaded, "build-system").get("requires")),
            _strings(_table(loaded, "tool", "hatch", "build").get("artifacts")),
        )
    return found


def test_no_tool_made_stub_is_committed() -> None:
    listed = subprocess.run(["git", "ls-files", "-z", "*.pyi"], cwd=ROOT, capture_output=True, check=True).stdout.decode().split("\0")
    tracked = [name for name in listed if name and (ROOT / name).is_file()]
    assert [name for name in tracked if (ROOT / name).read_text(encoding="utf-8").startswith(MARK_HEAD)] == []


def _stubs_the_build_owes() -> set[Path]:
    """Where the venv must hold a .pyi (relative to site-packages): one for each .hy and each hand-written .pyi under a hook's stub-dirs."""
    relative = [
        source.relative_to(package / made.stub_root).with_suffix(".pyi")
        for package, made in _stub_packages().items()
        for d in made.stub_dirs
        for source in (package / d).rglob("*")
        if source.suffix == ".hy" or (source.suffix == ".pyi" and not source.read_text(encoding="utf-8").startswith(MARK_HEAD))
    ]
    return {Path(f"{path.parts[0]}-stubs", *path.parts[1:]) for path in relative}


def test_every_tool_stub_is_made_by_a_package_build() -> None:
    # A .pyi the tool left in the source tree (a wheel build, or --write) must be under the stub-dirs of a hook. An editable install puts them in
    # the venv instead, so there the test looks at the stubs packages: a venv without them, or a .hy the build left out, turns it red.
    covered = [package / d for package, made in _stub_packages().items() for d in made.stub_dirs]
    beside = [p for p in ROOT.glob("packages/*/**/*.pyi") if ".venv" not in p.parts and p.read_text(encoding="utf-8").startswith(MARK_HEAD)]
    assert [str(p.relative_to(ROOT)) for p in beside if not any(p.is_relative_to(d) for d in covered)] == []
    site = Path(sysconfig.get_path("purelib"))
    owed = _stubs_the_build_owes()
    installed = {p.relative_to(site) for top in {path.parts[0] for path in owed} for p in (site / top).rglob("*.pyi")}
    assert owed
    assert sorted(owed - installed) == []
    assert sorted(installed - owed) == []


@pytest.mark.parametrize("package", sorted(_stub_packages()), ids=lambda p: p.name)
def test_the_package_build_runs_the_hook_on_what_the_stubs_depend_on(package: Path) -> None:
    made = _stub_packages()[package]
    assert (package / "hatch_build.py").resolve() == HOOK.resolve()
    wanted = {"pyproject.toml", "hatch_build.py"}
    wanted |= {"src/**/*.hy", "src/**/*.py"} if package.name == "doeff-hy" else {"../doeff-hy/src/**/*.hy", "../doeff-hy/src/**/*.py"}
    # The hand-written .pyi are copied into the stubs package, so an edit of one must rebuild it (or the venv keeps the old copy).
    wanted |= {f"{d}/**/*.pyi" for d in ([made.stub_root] if made.stub_root != "." else made.stub_dirs)}
    assert wanted <= made.cache_keys
    hy_keys = [Path(k.removesuffix("**/*.hy")) for k in made.cache_keys if k.endswith("**/*.hy") and not k.startswith("..")]
    assert all(any(Path(d).is_relative_to(k) for k in hy_keys) for d in made.stub_dirs), made.cache_keys
    assert all((package / d).is_relative_to(package / made.stub_root) for d in made.stub_dirs)
    requires = " ".join(made.requires)
    assert "hy>=" in requires
    assert "frozendict" in requires
    assert "doeff-vm" in requires
    assert "*.pyi" in made.artifacts
    probe = [str((package / d / "probe.pyi").relative_to(ROOT)) for d in made.stub_dirs]
    ignored = subprocess.run(["git", "check-ignore", "--no-index", *probe], cwd=ROOT, capture_output=True, text=True, check=False)
    assert ignored.stdout.split() == probe


class _StartedError(Exception):
    """Raised by the recorded subprocess.run in place of starting the expansion process (carries the command)."""

    def __init__(self, command: list[str]) -> None:
        super().__init__(command)
        self.command = tuple(command)


def _started(command: list[str], **_: object) -> subprocess.CompletedProcess[bytes]:
    raise _StartedError(command)


def _hook_command(monkeypatch: pytest.MonkeyPatch, package: Path) -> tuple[str, ...] | None:
    """The command the hook's initialize starts for package (None when it starts none). subprocess.run is replaced and never runs; hatchling,
    which the hook subclasses, is only in the build environment, so a stand-in module takes its place."""
    import importlib.util
    import sys
    import types

    interface = types.ModuleType("hatchling.builders.hooks.plugin.interface")
    interface.BuildHookInterface = object  # type: ignore[attr-defined]
    monkeypatch.setitem(sys.modules, interface.__name__, interface)
    spec = importlib.util.spec_from_file_location("doeff_hy_stub_hook_probe", HOOK)
    assert spec is not None
    assert spec.loader is not None
    hook = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(hook)
    monkeypatch.setattr(hook, "subprocess", types.SimpleNamespace(run=_started))
    made = _stub_packages()[package]
    probe = types.SimpleNamespace(root=str(package), config={"stub-root": made.stub_root, "stub-dirs": list(made.stub_dirs)})
    try:
        hook.HyStubHook.initialize(probe, "editable", {})
    except _StartedError as started:
        return started.command
    return None


def test_the_hook_starts_no_expansion_when_turned_off(monkeypatch: pytest.MonkeyPatch) -> None:
    # With STUBS_ENV=off the hook returns before it starts doeff_hy._static_stub --build, so no expansion process is started; without it the
    # same call does start one (the probe sees the command — only the hook module's subprocess is replaced).
    package = sorted(_stub_packages())[0]
    monkeypatch.delenv(STUBS_ENV, raising=False)
    command = _hook_command(monkeypatch, package)
    assert command is not None
    assert command[2:4] == ("doeff_hy._static_stub", "--build-into")
    monkeypatch.setenv(STUBS_ENV, "off")
    assert _hook_command(monkeypatch, package) is None


#: The names a user imports, one list per package: the hand-written .pyi first (pyright answers Unknown for every later import of the package
#: when the stubs package lacks a .pyi that the source tree has), then a name whose .pyi the build makes from the .hy.
PROBE = """\
from doeff_core_effects._http_handlers import HttpAsyncClient
from doeff_core_effects._process_effects import RunProcess
from doeff_hy._frozen import FrozenMap
from doeff_hy._json_lines import whole_lines_end

reveal_type(HttpAsyncClient)
reveal_type(RunProcess(argv=("true",)).argv)
reveal_type(FrozenMap)
reveal_type(whole_lines_end)
"""


def _files(tree: Path) -> dict[str, tuple[int, int]]:
    """Every file of the tree with its size and modification time (a write, a new file or a removal changes this)."""
    return {
        str(path.relative_to(tree)): (path.lstat().st_size, path.lstat().st_mtime_ns)
        for path in sorted(tree.rglob("*"))
        if not path.is_dir()
    }


def _set_writable(tree: Path, writable: bool) -> None:
    for directory, subdirs, files in os.walk(tree):
        for name in [".", *subdirs, *files]:
            path = Path(directory) / name
            if path.is_symlink():
                continue
            mode = path.stat().st_mode
            path.chmod(mode | stat.S_IWUSR if writable else mode & ~(stat.S_IWUSR | stat.S_IWGRP | stat.S_IWOTH))


@pytest.fixture
def source_copy(tmp_path: Path) -> Iterator[Path]:
    """A copy of this checkout's files (tracked and untracked non-ignored ones: no .pyi made by an earlier build)."""
    tree = tmp_path / "source"
    listed = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT, capture_output=True, check=True
    ).stdout.decode()
    for name in filter(None, listed.split("\0")):
        source = ROOT / name
        if not source.is_symlink() and not source.is_file():
            continue
        target = tree / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target, follow_symlinks=False)
    try:
        yield tree
    finally:
        _set_writable(tree, True)


def _install_editable(tree: Path, venv: Path) -> subprocess.CompletedProcess[str]:
    """Editable install of doeff-core-effects[hy] (and so doeff-hy) from the read-only tree, into a venv outside it.

    Installs the package with `uv pip install`, not the workspace with `uv sync`: a sync refuses the Pythons below the highest requires-python
    of all members (3.12, from doeff-docker), while these packages support 3.11. The third-party versions are the ones in uv.lock.
    """
    _set_writable(tree, False)
    if os.access(tree / "packages" / "doeff-hy" / "src" / "doeff_hy", os.W_OK):
        pytest.fail("the source tree is still writable without write permission (running as root?): a write into it would not be seen")
    dropped = {"PYTHONPATH", "VIRTUAL_ENV", "UV_PROJECT_ENVIRONMENT", STUBS_ENV}
    environment = {k: v for k, v in os.environ.items() if k not in dropped} | {"PYTHONDONTWRITEBYTECODE": "1"}  # noqa: DOEFF004 -- the one place where the test strips parent venv variables for the child uv process
    pins = venv.with_name("pins.txt")
    export = ["uv", "export", "--frozen", "--no-hashes", "--no-emit-workspace", "--no-default-groups", "--package", "doeff-core-effects", "--extra", "hy"]
    for prepare in ([*export, "--quiet", "--output-file", str(pins)], ["uv", "venv", "--quiet", "--python", sys.executable, str(venv)]):
        subprocess.run(prepare, cwd=tree, env=environment, check=True, timeout=120)
    command = ["uv", "pip", "install", "--python", str(venv / "bin" / "python"), "-c", str(pins), "-e", "./packages/doeff-core-effects[hy]"]
    return subprocess.run(command, cwd=tree, env=environment, capture_output=True, text=True, timeout=800, check=False)


@pytest.mark.timeout(900)
def test_an_editable_install_leaves_a_read_only_source_alone_and_its_types_readable(source_copy: Path, tmp_path: Path) -> None:
    before = _files(source_copy)
    venv = tmp_path / "venv"
    done = _install_editable(source_copy, venv)
    assert done.returncode == 0, done.stderr
    assert _files(source_copy) == before
    (site,) = venv.glob("lib/python*/site-packages")
    # The configured force-include of doeff-hy (the bytecode guard's .pth) stays in the editable wheel next to the stubs packages.
    assert (site / "doeff_hy_bytecode_guard.pth").is_file()
    assert (site / "doeff_hy-stubs" / "py.typed").read_text(encoding="utf-8") == "partial\n"

    use = tmp_path / "use"
    use.mkdir()
    (use / "probe.py").write_text(PROBE, encoding="utf-8")
    (use / "pyrightconfig.json").write_text('{"typeCheckingMode": "strict"}', encoding="utf-8")
    checked = subprocess.run(
        [sys.executable, "-m", "pyright", "--outputjson", "--pythonpath", str(venv / "bin" / "python"), "probe.py"],
        cwd=use, capture_output=True, text=True, timeout=240, check=False,
    )
    diagnostics = json.loads(checked.stdout)["generalDiagnostics"]
    assert [d["message"] for d in diagnostics if d["severity"] == "error"] == []
    assert [d["message"] for d in diagnostics if d.get("rule") == "reportMissingTypeStubs"] == []
    revealed = [d["message"] for d in diagnostics if d["severity"] == "information"]
    assert len(revealed) == 4
    assert [message for message in revealed if "Unknown" in message] == []
    assert any('is "tuple[str, ...]"' in message for message in revealed), revealed


@pytest.mark.timeout(900)
def test_an_editable_install_fails_with_the_reason_when_a_stub_cannot_be_made(source_copy: Path, tmp_path: Path) -> None:
    (source_copy / "packages" / "doeff-core-effects" / "doeff_core_effects" / "_unreadable.hy").write_text("(defn unclosed [\n", encoding="utf-8")
    done = _install_editable(source_copy, tmp_path / "venv")
    assert done.returncode != 0
    assert "doeff-hy-stub: could not generate" in done.stderr
    assert "_unreadable.hy" in done.stderr
