"""Failure cases for how the carry of doeff-hy-check (`--carry` -- doeff_hy/_static_carry.py) treats the installed distributions.

The daily type measurement of agora-controllers (hy-type-trend) checked every .hy again (9,700 files, the whole budget of the stage) whenever the environment
fingerprint changed, and the fingerprint held the names of every item in site-packages -- so adding one dependency to the lock made every file be checked again,
even the files that never import it. The versions of the installed distributions are an input of the files that import them (and of the files whose used
declarations reach them), not of the whole run:

- Adding a distribution that no file imports checks no file again.
- Raising the version of a distribution checks again only the files that reach it -- directly or through a used declaration of another module -- and the
  files that reach a distribution that requires it (its types may come from the required one).
- An import that did not resolve and now resolves to a new distribution is checked again.
- The pyright version and the pyright settings stay in the fingerprint: changing them still checks everything.
- An editable distribution may install a <package>-stubs package into site-packages (the types of its Hy modules): a file that reaches a changed
  declaration of it is checked again, although the distribution's identity (its name alone) does not change.
"""

import venv
from collections.abc import Mapping
from pathlib import Path

import doeff_hy  # noqa: F401  # enable the Hy import hook
import pytest
from doeff_hy._static_carry import (
    Environment,
    FileInputs,
    InputGraph,
    next_record,
    places_of,
    plan_carry,
    probe_environment,
)

#: The environment probe starts the venv's python and the fake pyright (child processes).
pytestmark = pytest.mark.tier_medium


def _fake_pyright(tmp_path: Path, version: str = "1.1.414") -> Path:
    """A pyright that only answers its version (the environment probe reads only that)."""
    pyright = tmp_path / f"fake-pyright-{version}"
    pyright.write_text(f"#!/bin/sh\necho 'pyright {version}'\n", encoding="utf-8")
    pyright.chmod(0o755)
    return pyright


class _Site:
    """A virtual environment whose site-packages holds hand-made distributions (dist-info with METADATA and RECORD, like an installer leaves them)."""

    def __init__(self, place: Path) -> None:
        venv.EnvBuilder(with_pip=False, symlinks=True).create(place)
        self.python = place / "bin" / "python"
        self.packages = next((place / "lib").glob("python3*/site-packages"))

    def install(self, name: str, version: str, requires: tuple[str, ...] = ()) -> None:
        """Install distribution `name` with one top-level package of the same name (a typed function f)."""
        self.uninstall(name)
        package = self.packages / name
        package.mkdir()
        (package / "__init__.py").write_text(f"def f() -> int:\n    return {len(version)}\n", encoding="utf-8")
        (package / "py.typed").write_text("", encoding="utf-8")
        info = self.packages / f"{name}-{version}.dist-info"
        info.mkdir()
        metadata = ["Metadata-Version: 2.1", f"Name: {name}", f"Version: {version}"]
        metadata.extend(f"Requires-Dist: {required}" for required in requires)
        (info / "METADATA").write_text("\n".join(metadata) + "\n", encoding="utf-8")
        record = [f"{name}/__init__.py,,", f"{name}/py.typed,,", f"{info.name}/METADATA,,", f"{info.name}/RECORD,,"]
        (info / "RECORD").write_text("\n".join(record) + "\n", encoding="utf-8")

    def uninstall(self, name: str) -> None:
        for item in (self.packages / name, *self.packages.glob(f"{name}-*.dist-info")):
            if item.is_dir():
                for inner in sorted(item.rglob("*"), reverse=True):
                    if inner.is_dir():
                        inner.rmdir()
                    else:
                        inner.unlink()
                item.rmdir()


@pytest.fixture
def site(tmp_path: Path) -> _Site:
    made = _Site(tmp_path / "venv")
    made.install("alpha", "1.0", requires=("beta>=1",))
    made.install("beta", "1.0")
    made.install("delta", "1.0")
    return made


#: The expanded Python of each .hy under the root (what pyright reads): uses_alpha imports alpha directly, through_local reaches alpha only through the
#: surface of a local module, uses_delta imports delta, plain imports no distribution, missing imports a module no distribution provides yet.
_STAGED = {
    "uses_alpha.hy": "from alpha import f\n\nx = f()\n",
    "through_local.hy": "from local import g\n\ny = g()\n",
    "uses_delta.hy": "import delta\n\nz = delta.f()\n",
    "plain.hy": "w: int = 1\n",
    "missing.hy": "from gamma import f\n\nv = f()\n",
}


def _environment(site: _Site, root: Path, tmp_path: Path) -> Environment:
    return probe_environment(
        {"typeCheckingMode": "strict"}, str(site.python), str(_fake_pyright(tmp_path)), "semantics", places_of(root)
    )


def _inputs(root: Path, environment: Environment) -> tuple[FileInputs, ...]:
    staged: Mapping[Path, str] = {root / name: text for name, text in _STAGED.items()}
    graph = InputGraph(root, [root], root / "typings", environment, staged, ())
    return tuple(FileInputs(name, graph.inputs_of(root / name, f"own:{name}")) for name in sorted(_STAGED))


def _checked_after(site: _Site, tmp_path: Path, change: str) -> frozenset[str]:
    """Plan a run, apply `change` to the installed distributions, and return the files the next run gives to pyright (no refresh, to see the inputs alone)."""
    root = tmp_path / "repo"
    root.mkdir(exist_ok=True)
    # g declares no result type: pyright infers it from the body, so the body (and alpha's f) is part of g's surface.
    (root / "local.py").write_text("from alpha import f\n\ndef g():\n    return f()\n", encoding="utf-8")
    before_env = _environment(site, root, tmp_path)
    before = _inputs(root, before_env)
    first = plan_carry(None, before_env.fingerprint, before, 0)
    record, _ = next_record(first, before_env.fingerprint, before, ())
    match change:
        case "add an unused distribution":
            site.install("epsilon", "1.0")
        case "raise alpha":
            site.install("alpha", "1.1", requires=("beta>=1",))
        case "raise beta":
            site.install("beta", "1.1")
        case "add gamma":
            site.install("gamma", "1.0")
        case _:
            raise AssertionError(change)
    after_env = _environment(site, root, tmp_path)
    after = _inputs(root, after_env)
    return plan_carry(record, after_env.fingerprint, after, 0).checked_paths


def test_adding_a_distribution_no_file_imports_checks_no_file_again(site: _Site, tmp_path: Path) -> None:
    """Adding one dependency to the lock (a new distribution in site-packages) is not a reason to check every file again (before: the environment fingerprint
    held every item of site-packages, so all 5 files were checked with reason environment)."""
    assert _checked_after(site, tmp_path, "add an unused distribution") == frozenset()


def test_raising_a_distribution_checks_only_the_files_that_reach_it(site: _Site, tmp_path: Path) -> None:
    """Raising alpha checks the file importing alpha and the file whose used local declaration reaches alpha -- not the files using delta or nothing."""
    assert _checked_after(site, tmp_path, "raise alpha") == {"uses_alpha.hy", "through_local.hy"}


def test_raising_a_required_distribution_checks_the_files_of_its_dependents(site: _Site, tmp_path: Path) -> None:
    """beta is required by alpha (Requires-Dist): alpha's types may come from beta, so raising beta checks the files that reach alpha."""
    assert _checked_after(site, tmp_path, "raise beta") == {"uses_alpha.hy", "through_local.hy"}


def test_an_import_that_starts_to_resolve_to_a_new_distribution_is_checked(site: _Site, tmp_path: Path) -> None:
    """A file importing a module no distribution provided is checked again when a distribution starting to provide it is installed."""
    assert _checked_after(site, tmp_path, "add gamma") == {"missing.hy"}


def test_the_pyright_version_and_settings_stay_in_the_fingerprint(site: _Site, tmp_path: Path) -> None:
    """The distributions left the fingerprint, but the pyright version (bundled typeshed) and the pyright settings still check everything when they change."""
    root = tmp_path / "repo"
    root.mkdir()
    base = _environment(site, root, tmp_path)
    other_settings = probe_environment(
        {"typeCheckingMode": "basic"}, str(site.python), str(_fake_pyright(tmp_path)), "semantics", places_of(root)
    )
    assert other_settings.fingerprint != base.fingerprint
    other_pyright = probe_environment(
        {"typeCheckingMode": "strict"}, str(site.python), str(_fake_pyright(tmp_path, "1.1.415")), "semantics", places_of(root)
    )
    assert other_pyright.fingerprint != base.fingerprint


def _install_editable_with_stubs(site: _Site, source: Path) -> Path:
    """An editable distribution `kappa`: a .pth to source (whose kappa/mod.hy pyright cannot read) and kappa-stubs/mod.pyi in site-packages.
    Returns that .pyi."""
    (source / "kappa").mkdir(parents=True)
    (source / "kappa" / "__init__.py").write_text("", encoding="utf-8")
    (source / "kappa" / "mod.hy").write_text("(defn f [] 1)\n", encoding="utf-8")
    stubs = site.packages / "kappa-stubs"
    stubs.mkdir()
    (stubs / "py.typed").write_text("partial\n", encoding="utf-8")
    (stubs / "mod.pyi").write_text("def f() -> int: ...\n", encoding="utf-8")
    (site.packages / "_kappa.pth").write_text(f"{source}\n", encoding="utf-8")
    info = site.packages / "kappa-1.0.dist-info"
    info.mkdir()
    (info / "METADATA").write_text("Metadata-Version: 2.1\nName: kappa\nVersion: 1.0\n", encoding="utf-8")
    (info / "direct_url.json").write_text(f'{{"url": "file://{source}", "dir_info": {{"editable": true}}}}', encoding="utf-8")
    record = ["_kappa.pth,,", "kappa-stubs/py.typed,,", "kappa-stubs/mod.pyi,,", f"{info.name}/METADATA,,", f"{info.name}/RECORD,,"]
    (info / "RECORD").write_text("\n".join(record) + "\n", encoding="utf-8")
    return stubs / "mod.pyi"


def test_a_changed_declaration_in_an_editable_stubs_package_checks_its_users_again(site: _Site, tmp_path: Path) -> None:
    """The .pyi of an editable install live in site-packages, not on the source path: a change of one must still reach the files using it."""
    root = tmp_path / "repo"
    root.mkdir()
    stub = _install_editable_with_stubs(site, tmp_path / "source")
    staged: Mapping[Path, str] = {root / "uses_kappa.hy": "from kappa.mod import f\n\nx = f()\n", root / "plain.hy": "w: int = 1\n"}

    def planned(environment: Environment) -> tuple[FileInputs, ...]:
        graph = InputGraph(root, [root], root / "typings", environment, staged, ())
        return tuple(FileInputs(path.name, graph.inputs_of(path, f"own:{path.name}")) for path in sorted(staged))

    before_env = _environment(site, root, tmp_path)
    before = planned(before_env)
    record, _ = next_record(plan_carry(None, before_env.fingerprint, before, 0), before_env.fingerprint, before, ())
    stub.write_text("def f() -> str: ...\n", encoding="utf-8")
    after_env = _environment(site, root, tmp_path)
    assert after_env.fingerprint == before_env.fingerprint
    assert plan_carry(record, after_env.fingerprint, planned(after_env), 0).checked_paths == {"uses_kappa.hy"}
