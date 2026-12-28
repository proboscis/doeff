"""Hatch build hook that makes the type declarations (.pyi) of a package's Hy modules from the .hy at build time.

The .pyi of a .hy are not committed: a committed .pyi could reach main stale whenever a commit changed a .hy without
regenerating it (no commit hook ran, another .hy's macro changed, the tool changed), and users' strict type checks then read the new names as
Unknown. Every install of the package builds it — the editable build of `uv sync` / `make sync` in this repo and in users that take the package by
path, and the wheel build of users that take it by git — so the hook runs `python -m doeff_hy._static_stub --build` there and every .pyi is what the
tool makes from its .hy. The tool reads the expansion cache, so a build expands only the .hy whose expansion changed.

An editable install must not write into the source tree (it may be mounted read-only): the tool writes the .pyi into a temporary dir, and the hook
installs each top-level package of it into the venv as `<package>-stubs` (PEP 561 stub-only package; py.typed is partial, so the .py modules are
still read from the package itself). The wheel build writes the .pyi next to the .hy of the tree it builds from and packs them with the sources.

The hook runs in the isolated build environment, which holds only the third-party modules the expansion imports (build-system.requires: hy,
frozendict, doeff-vm). doeff, doeff-hy and doeff-core-effects are read from this checkout's sources instead of being build requirements: doeff-hy and
doeff depend on doeff-core-effects, whose own build runs this hook, so requiring them would make the build dependencies a cycle.

Each package that uses it links its hatch_build.py here (the same shape as tools/doeff_cargo_backend.py) and names, under
[tool.hatch.build.hooks.custom], the import root (stub-root) and the dirs whose .hy get a .pyi (stub-dirs). An sdist carries the .pyi it made
(tool.hatch.build artifacts), so a build from an extracted sdist — no sibling packages — finds the tool missing and keeps those.
A worker that prepares roots only to run programs turns the hook off (STUBS_ENV): those roots are never type-checked.
"""

import os
import subprocess
import sys
import tempfile
from pathlib import Path

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

#: The variable that turns the hook off (value "off"): a worker sets it for the uv sync of the roots it only runs — they are never
#: type-checked, and expanding every .hy there costs a cold build about 100 seconds and four expansion processes.
STUBS_ENV = "DOEFF_HY_STUBS"

#: The sources read in place of build requirements, relative to the checkout root (the doeff package, the tool and the modules it imports).
SOURCE_PATHS = (
    ".",
    "packages/doeff-hy/src",
    "packages/doeff-core-effects",
    "packages/doeff-hy-pytest/src",
)


def _stub_packages(made: Path) -> dict[str, str]:
    """Write a partial py.typed into each top-level package dir the tool made, returning the map of those dirs to their <package>-stubs places."""
    packages = sorted(path for path in made.iterdir() if path.is_dir())
    for package in packages:
        (package / "py.typed").write_text("partial\n", encoding="utf-8")
    return {str(package): f"{package.name}-stubs" for package in packages}


class HyStubHook(BuildHookInterface):
    PLUGIN_NAME = "custom"
    #: The dir the .pyi of an editable install are made in (kept until hatchling has put them into the wheel).
    _made: "tempfile.TemporaryDirectory[str] | None" = None

    def initialize(self, version: str, build_data: dict[str, object]) -> None:
        """Make the package's .pyi before hatchling collects the files, adding an editable install's stub packages to build_data (RuntimeError on a failed build).

        The editable install and the wheel then both carry what the .hy declare. Nothing happens when the hook is turned off or the checkout has no doeff-hy."""
        inherited = dict(os.environ)  # the one place that reads the environment
        if inherited.get(STUBS_ENV) == "off":
            return
        package = Path(self.root)
        checkout = package.parents[1]
        if not (
            checkout / "packages" / "doeff-hy" / "src" / "doeff_hy" / "_static_stub.py"
        ).is_file():
            return
        root = package / str(self.config["stub-root"])
        dirs = [str(package / str(d)) for d in self.config["stub-dirs"]]
        environment = {
            **inherited,
            "PYTHONPATH": os.pathsep.join(str(checkout / p) for p in SOURCE_PATHS),
            # The sources are the shared checkout's: compiling them must not leave __pycache__ there.
            "PYTHONDONTWRITEBYTECODE": "1",
        }
        if version == "editable":
            self._made = tempfile.TemporaryDirectory(prefix="doeff-hy-stubs-")
            build = ("--build-into", self._made.name)
        else:
            build = ("--build",)
        command = [
            sys.executable,
            "-m",
            "doeff_hy._static_stub",
            *build,
            "--root",
            str(root),
            *dirs,
        ]
        done = subprocess.run(command, cwd=package, env=environment, check=False)
        if done.returncode != 0:
            raise RuntimeError(
                f"doeff_hy._static_stub could not build for {package.name} (exit {done.returncode}), so no .pyi were made; the reason is above"
            )
        if self._made is not None:
            # force_include_editable replaces the configured force-include of an editable wheel, so the configured entries are repeated here.
            build_data["force_include_editable"] = {**self.build_config.get_force_include(), **_stub_packages(Path(self._made.name))}

    def finalize(self, version: str, build_data: dict[str, object], artifact_path: str) -> None:
        """Remove the temporary dir once hatchling has written the wheel."""
        if self._made is not None:
            self._made.cleanup()
