"""A macro whose closure reaches the in-function import of a module that is not installed keeps a comparable record.

In production the records of three modules of a consumer repo carried a ``UsedMacro(..., digest=None)`` row for one macro: its closure walk reached
``doeff_hy._json_value.OpaqueJson.__get_pydantic_core_schema__``, whose body imports ``pydantic_core`` only when pydantic calls it, and the root venv has no pydantic.
The failed import made the digest an in-the-middle one (None) in every process, so the record was never comparable: the baking tool could not carry the .pyc over
(bytecode_dependency_modules answered None), its full check judged the None row stale against the current walk, and it rebaked the three modules at every root.

The package below has the same shape — a macro helper reaches a class whose classmethod imports an absent module — and each step runs in a fresh child process,
as the next root does. A module whose own body fails is a different case: it stays a None row, and the guard names the reason (the default for rows it cannot compare).
"""

from __future__ import annotations

import json
import subprocess
import sys
import uuid
from pathlib import Path

import pytest

#: Compile pkg.<name> through the baking tool's entry (source_to_code_as_import) and write a PEP 552 .pyc body next to the probe output.
_BAKE = """\
import importlib.machinery
import importlib.util
import marshal
import sys

sys.path.insert(0, sys.argv[1])
import hy  # noqa: F401 — Hy's importer for .hy sources

from doeff_hy_bytecode_guard._loader_hooks import install

install()
owner = sys.modules[importlib.machinery.SourceFileLoader.get_code.__module__]
spec = importlib.util.find_spec(sys.argv[2])
with open(spec.origin, "rb") as source:
    data = source.read()
code = owner.source_to_code_as_import(spec.loader, data, spec.origin)
head = importlib.util.MAGIC_NUMBER + (3).to_bytes(4, "little") + importlib.util.source_hash(data)
with open(sys.argv[3], "wb") as out:
    out.write(head + marshal.dumps(code))
"""

#: In a new process (the next root): read the .pyc back and answer what the baking tool asks of the guard.
_CHECK = """\
import importlib.machinery
import importlib.util
import json
import marshal
import sys

sys.path.insert(0, sys.argv[1])
import hy  # noqa: F401

from doeff_hy_bytecode_guard._loader_hooks import install
from doeff_hy_bytecode_guard import _macro_use as macro_use
from doeff_hy_bytecode_guard import _records as records

install()
owner = sys.modules[importlib.machinery.SourceFileLoader.get_code.__module__]
origin = importlib.util.find_spec(sys.argv[2]).origin
with open(origin, "rb") as source:
    data = source.read()
with open(sys.argv[3], "rb") as stored:
    pyc = stored.read()
record = records.record_of(marshal.loads(pyc[records.PYC_HEADER_BYTES:]))
modules = owner.bytecode_dependency_modules(origin, pyc)
print(json.dumps({
    "comparable": macro_use.record_rows_have_comparable_digests(record),
    "none_rows": [used.name for used in record.macros if used.digest is None],
    "current": owner.bytecode_is_current(origin, pyc, data),
    "modules": None if modules is None else sorted(modules),
    # A guard older than the reason entry answers "absent" (the tool looks names up on the owner with a fallback — R7).
    "reason": getattr(owner, "bytecode_incomparable_reason", lambda *_: "absent")(origin, pyc),
}))
"""


@pytest.fixture(autouse=True)
def _isolated_children(monkeypatch: pytest.MonkeyPatch) -> None:
    """The child processes neither use the shared code store nor write .pyc files beside the sources (each step compiles anew)."""
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    monkeypatch.setenv("PYTHONDONTWRITEBYTECODE", "1")


def _write_package(root: Path, absent: str) -> None:
    files = {
        "pkg/__init__.py": "",
        # The shape of doeff_hy._json_value.OpaqueJson: a hook that imports an optional dependency only when that library calls it.
        "pkg/optional.py": (
            "class Opaque:\n"
            "    @classmethod\n"
            "    def __get_schema__(cls):\n"
            f"        import {absent}\n"
            f"        return {absent}\n"
            "\n"
            "    def encode(self):\n"
            "        return 1\n"
        ),
        # A module whose own body fails to import (not an absent target — the failure is inside an installed module).
        "pkg/broken.py": f"import {absent}_inner\n",
        "pkg/macros.hy": (
            "(import pkg.optional [Opaque])\n"
            "(defn helper [] (.encode (Opaque)))\n"
            "(defmacro answer [] (+ (helper) 1))\n"
            "(defn fragile [] (import pkg.broken) 0)\n"
            "(defmacro shaky [] (when False (fragile)) 2)\n"
        ),
        "pkg/user.hy": "(require pkg.macros [answer])\n(setv value (answer))\n",
        "pkg/shaky_user.hy": "(require pkg.macros [shaky])\n(setv value (shaky))\n",
    }
    for rel, text in files.items():
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        (root / rel).write_text(text)


def _run(script: str, root: Path, *args: str) -> str:
    completed = subprocess.run(
        [sys.executable, "-c", script, str(root), *args],
        capture_output=True, text=True, cwd=root, timeout=120, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    return completed.stdout


def _bake_and_check(root: Path, module: str) -> dict[str, object]:
    pyc = root / f"{module}.pyc.bin"
    _run(_BAKE, root, f"pkg.{module}", str(pyc))
    return json.loads(_run(_CHECK, root, f"pkg.{module}", str(pyc)).splitlines()[-1])


def test_a_closure_reaching_an_absent_optional_import_keeps_a_comparable_current_record(tmp_path: Path) -> None:
    """The baked .pyc of a module using such a macro is current in the next process, every row of its record has a comparable digest, and the baking tool can
    carry it over by modules (the absent module is among them — a root that installs it sends the .pyc to the full check)."""
    absent = f"absent_optional_{uuid.uuid4().hex[:8]}"
    _write_package(tmp_path, absent)
    answer = _bake_and_check(tmp_path, "user")
    assert answer["none_rows"] == [], answer
    assert answer["comparable"] is True, answer
    assert answer["current"] is True, answer
    assert answer["modules"] is not None and {"pkg.macros", "pkg.optional", absent} <= set(answer["modules"]), answer
    assert answer["reason"] is None, answer


def test_installing_the_absent_module_makes_the_record_stale(tmp_path: Path) -> None:
    """The fixed marker of an absent module is not a promise that the module never matters: once it is installed, the walk follows it and the record goes stale."""
    absent = f"absent_optional_{uuid.uuid4().hex[:8]}"
    _write_package(tmp_path, absent)
    pyc = tmp_path / "user.pyc.bin"
    _run(_BAKE, tmp_path, "pkg.user", str(pyc))
    (tmp_path / f"{absent}.py").write_text("VALUE = 1\n")
    answer = json.loads(_run(_CHECK, tmp_path, "pkg.user", str(pyc)).splitlines()[-1])
    assert answer["current"] is False, answer


def test_a_module_whose_own_import_fails_stays_incomparable_and_the_guard_names_why(tmp_path: Path) -> None:
    """The default for a row the guard cannot compare: the row stays None (the failure may depend on import order), bytecode_dependency_modules answers None so the
    tool checks fully, and bytecode_incomparable_reason gives the one line the tool writes into the preparation log."""
    absent = f"absent_optional_{uuid.uuid4().hex[:8]}"
    _write_package(tmp_path, absent)
    answer = _bake_and_check(tmp_path, "shaky_user")
    assert answer["none_rows"] == ["shaky"], answer
    assert answer["comparable"] is False and answer["modules"] is None, answer
    assert answer["reason"] == "macro pkg.macros:shaky digest=None", answer
