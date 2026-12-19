"""Regression tests for _CLASS_SKIP ignoring runtime wire/row codec cache attributes."""

from __future__ import annotations

import importlib
import importlib.machinery
import sys
import uuid
from collections.abc import Iterator
from pathlib import Path

import doeff_hy  # noqa: F401
import pytest
from doeff_hy import _wire_codec as wire_codec
from doeff_hy_bytecode_guard import _macro_use as macro_use
from doeff_hy_bytecode_guard import _records as records
from doeff_hy_bytecode_guard._loader_hooks import (
    file_sha256,
    record_is_current_here,
    source_to_code_as_import,
)

RECORDS_HY = """\
(import dataclasses [dataclass])
(require doeff-hy.record [defrecord defwire])

(defrecord RowModel
  (#^ str label)
  (setv #^ int count 0))

(defwire WireModel {:names :camel :unknown :reject}
  (#^ str item-id)
  (setv #^ int count 0))
"""

MACROS_HY = """\
(import {pkg}.records [RowModel WireModel])

(defn _row-name [] RowModel.__name__)
(defn _wire-name [] WireModel.__name__)

(defmacro touch-row [x]
  (setv _name (_row-name))
  x)

(defmacro touch-wire [x]
  (setv _name (_wire-name))
  x)
"""

USER_ROW_HY = """\
(require {pkg}.macros [touch-row])
(setv out (touch-row 1))
"""

USER_WIRE_HY = """\
(require {pkg}.macros [touch-wire])
(setv out (touch-wire 2))
"""

TRACKED_PY = """\
class Tracked:
    tag = {tag!r}

    def helper(self) -> int:
        return {result}
"""

TRACKED_MACROS_HY = """\
(import {pkg}.tracked [Tracked])

(defn _tracked-name [] Tracked.__name__)

(defmacro touch-tracked [x]
  (setv _name (_tracked-name))
  x)
"""


@pytest.fixture
def isolated_pkg(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[tuple[str, Path]]:
    """Create an isolated temporary Hy package and clear sys.modules and _REMEMBERED on teardown."""
    monkeypatch.setattr(sys, "dont_write_bytecode", True)
    monkeypatch.setenv("DOEFF_HY_CODE_STORE", "off")
    package = f"class_skip_codec_{uuid.uuid4().hex[:8]}"
    directory = tmp_path / package
    directory.mkdir()
    (directory / "__init__.py").write_text("", encoding="utf-8")
    (directory / "records.hy").write_text(RECORDS_HY, encoding="utf-8")
    (directory / "macros.hy").write_text(MACROS_HY.format(pkg=package), encoding="utf-8")
    (directory / "user_row.hy").write_text(USER_ROW_HY.format(pkg=package), encoding="utf-8")
    (directory / "user_wire.hy").write_text(USER_WIRE_HY.format(pkg=package), encoding="utf-8")
    (directory / "tracked.py").write_text(TRACKED_PY.format(tag="v1", result=1), encoding="utf-8")
    (directory / "tracked_macros.hy").write_text(
        TRACKED_MACROS_HY.format(pkg=package), encoding="utf-8"
    )
    monkeypatch.syspath_prepend(str(tmp_path))
    macro_use._REMEMBERED.clear()
    try:
        yield package, directory
    finally:
        macro_use._REMEMBERED.clear()
        for name in [n for n in sys.modules if n == package or n.startswith(f"{package}.")]:
            del sys.modules[name]


def _compile_record(package: str, directory: Path, user: str) -> records.MacroRecord:
    path = directory / f"{user}.hy"
    loader = importlib.machinery.SourceFileLoader(f"{package}.{user}", str(path))
    code = source_to_code_as_import(loader, path.read_bytes(), str(path))
    record = records.record_of(code)
    assert record is not None
    return record


def test_macro_digest_ignores_runtime_row_codec_attribute(
    isolated_pkg: tuple[str, Path],
) -> None:
    """Attaching __doeff_row_codec__ via row_codec_of keeps the macro closure digest unchanged."""
    package, directory = isolated_pkg
    record = _compile_record(package, directory, "user_row")
    macros_mod = importlib.import_module(f"{package}.macros")
    records_mod = importlib.import_module(f"{package}.records")
    row_cls = records_mod.RowModel
    macro_fn = vars(macros_mod)[records.MACRO_TABLE]["touch_row"]
    key = macro_use.UsedMacroKey(records.MACRO_TABLE, f"{package}.macros", "touch_row")

    assert wire_codec._ROW_CODEC_ATTRIBUTE not in vars(row_cls)
    macro_use._REMEMBERED.clear()
    before = macro_use.macro_digest(key, macro_fn, file_sha256).digest
    assert before is not None

    wire_codec.row_codec_of(row_cls)
    assert wire_codec._ROW_CODEC_ATTRIBUTE in vars(row_cls)

    macro_use._REMEMBERED.clear()
    after = macro_use.macro_digest(key, macro_fn, file_sha256).digest
    assert after == before
    assert record_is_current_here(record)


def test_macro_digest_ignores_runtime_codec_attribute(
    isolated_pkg: tuple[str, Path],
) -> None:
    """Attaching __doeff_codec__ via codec_of keeps the macro closure digest unchanged."""
    package, directory = isolated_pkg
    record = _compile_record(package, directory, "user_wire")
    macros_mod = importlib.import_module(f"{package}.macros")
    records_mod = importlib.import_module(f"{package}.records")
    wire_cls = records_mod.WireModel
    macro_fn = vars(macros_mod)[records.MACRO_TABLE]["touch_wire"]
    key = macro_use.UsedMacroKey(records.MACRO_TABLE, f"{package}.macros", "touch_wire")

    assert wire_codec._CODEC_ATTRIBUTE not in vars(wire_cls)
    macro_use._REMEMBERED.clear()
    before = macro_use.macro_digest(key, macro_fn, file_sha256).digest
    assert before is not None

    wire_codec.codec_of(wire_cls)
    assert wire_codec._CODEC_ATTRIBUTE in vars(wire_cls)

    macro_use._REMEMBERED.clear()
    after = macro_use.macro_digest(key, macro_fn, file_sha256).digest
    assert after == before
    assert record_is_current_here(record)


def test_wire_codec_attributes_match_class_skip() -> None:
    """_wire_codec runtime cache attributes are both listed in _macro_use._CLASS_SKIP."""
    assert {wire_codec._CODEC_ATTRIBUTE, wire_codec._ROW_CODEC_ATTRIBUTE} <= macro_use._CLASS_SKIP


def test_macro_digest_changes_for_non_skip_class_attribute_and_method(
    isolated_pkg: tuple[str, Path],
) -> None:
    """Changing a non-skipped class attribute or method changes the macro closure digest."""
    package, directory = isolated_pkg
    tracked_path = directory / "tracked.py"
    key = macro_use.UsedMacroKey(records.MACRO_TABLE, f"{package}.tracked_macros", "touch_tracked")

    def measure() -> str:
        for name in [n for n in sys.modules if n == package or n.startswith(f"{package}.")]:
            del sys.modules[name]
        macro_use._REMEMBERED.clear()
        macros_mod = importlib.import_module(f"{package}.tracked_macros")
        macro_fn = vars(macros_mod)[records.MACRO_TABLE]["touch_tracked"]
        digest = macro_use.macro_digest(key, macro_fn, file_sha256).digest
        assert digest is not None
        return digest

    digest_v1 = measure()
    tracked_path.write_text(TRACKED_PY.format(tag="v2_updated", result=1), encoding="utf-8")
    digest_v2 = measure()
    assert digest_v2 != digest_v1

    tracked_path.write_text(TRACKED_PY.format(tag="v2_updated", result=20), encoding="utf-8")
    digest_v3 = measure()
    assert digest_v3 != digest_v2
