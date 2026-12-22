"""Regression, parity, mutation, fallback, atom-read, and cache tests for the Rust Hy reader (doeff_hy_reader + doeff_hy_bytecode_guard._rust_read).

Tests that exercise ``doeff_hy_reader`` or ``doeff_hy_bytecode_guard._rust_read`` skip cleanly when the optional extension is not
installed, while fallback tests verify the extension-absent behavior and :func:`test_the_fixed_modules_bake_with_zero_hy_reader_parses`
guards against falling back to whole-file Python ``HyReader.parse`` during bytecode baking (failing on ``main`` before integration and
passing once integrated).
"""

from __future__ import annotations

import ast
import hashlib
import importlib
import importlib.machinery
import io
import marshal
import math
import os
import re
import sys
import types
import uuid
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
from typing import Protocol, TypeAlias

import hy
import hy.compiler
import hy.errors
import hy.importer
import pytest
from doeff_hy_bytecode_guard import _loader_hooks as loader_hooks
from doeff_hy_bytecode_guard import _records as records
from doeff_hy_bytecode_guard import _tree_rebuild as tree_rebuild
from hy import models
from hy.reader.exceptions import LexException
from hy.reader.hy_reader import HyReader

REPO = Path(__file__).resolve().parents[3]
AGENT_TOOLS = REPO.parent / "doeff-agent-tools"
SKIPPED_DIRS = {".venv", "node_modules", "target", ".git", "__pycache__", ".worktrees"}
HY_SUFFIXES = {".hy", ".hyk", ".hyp"}
POSITIONS = ("_start_line", "_start_column", "_end_line", "_end_column")


_ReadRow: TypeAlias = tuple[str, int, int, int, int, str, int]
_ReadFormsResult: TypeAlias = tuple[str, list[_ReadRow]]


class _RustReaderModule(Protocol):
    """Contract of the optional ``doeff_hy_reader`` extension module."""

    def read_forms(self, source: str) -> _ReadFormsResult: ...


class _CacheInfo(Protocol):
    """``functools.cache_info`` shape returned by ``identifier_cache_info()``."""

    @property
    def hits(self) -> int: ...

    @property
    def misses(self) -> int: ...

    @property
    def maxsize(self) -> int | None: ...

    @property
    def currsize(self) -> int: ...


class _RustReadGuardModule(Protocol):
    """Contract of ``doeff_hy_bytecode_guard._rust_read``."""

    def install(self) -> bool: ...

    def uninstall(self) -> None: ...

    def installed(self) -> bool: ...

    def fallback_counts(self) -> dict[str, int]: ...

    def identifier_cache_info(self) -> _CacheInfo: ...


def _require_rust_reader() -> _RustReaderModule:
    """Import ``doeff_hy_reader`` or skip cleanly when the optional extension is absent."""
    if hy.__version__ not in tree_rebuild.VERIFIED_HY_VERSIONS:
        pytest.skip("the optimized importer is disabled with an unverified Hy")
    return pytest.importorskip("doeff_hy_reader")


def _require_rust_read_guard() -> _RustReadGuardModule:
    """Import ``doeff_hy_bytecode_guard._rust_read`` or skip cleanly if not yet integrated."""
    return pytest.importorskip("doeff_hy_bytecode_guard._rust_read")


@contextmanager
def _rust_read_installed() -> Iterator[_RustReadGuardModule]:
    """Ensure both ``doeff_hy_reader`` and ``_rust_read`` are available and installed, restoring afterward."""
    _require_rust_reader()
    rust_read = _require_rust_read_guard()
    already_installed = rust_read.installed()
    assert rust_read.install() is True
    assert rust_read.installed() is True
    try:
        yield rust_read
    finally:
        if not already_installed:
            rust_read.uninstall()


@contextmanager
def _rust_read_uninstalled(rust_read: _RustReadGuardModule) -> Iterator[None]:
    """Temporarily run with ``_rust_read`` uninstalled (pure Hy reader)."""
    rust_read.uninstall()
    try:
        assert rust_read.installed() is False
        yield
    finally:
        assert rust_read.install() is True
        assert rust_read.installed() is True


def _float_key(value: float) -> tuple[object, ...]:
    if math.isnan(value):
        return ("nan",)
    return (value, math.copysign(1.0, value))


def _value_signature(node: object) -> object:
    result: object
    if isinstance(node, models.Float):
        result = _float_key(float(node))
    elif isinstance(node, models.Complex):
        z = complex(node)
        result = (_float_key(z.real), _float_key(z.imag))
    elif isinstance(node, models.Bytes):
        result = bytes(node)
    elif isinstance(node, models.Integer):
        result = int(node)
    elif isinstance(node, models.Keyword):
        result = (node.name, str(node))
    elif isinstance(node, models.String | models.Symbol):
        result = str(node)
    else:
        result = repr(node)
    return result


def _model_signature(node: object, expected_reader: HyReader, *, top_level: bool) -> object:
    """Comparable picture of a Hy model: type, value, 4 positions, vars (excluding inner-leaf reader), and top-level reader."""
    own_vars = vars(node) if hasattr(node, "__dict__") else {}
    if top_level:
        assert "reader" in own_vars, f"top-level form {type(node).__name__} missing .reader"
        assert own_vars["reader"] is expected_reader
    elif isinstance(node, models.Sequence):
        assert "reader" not in own_vars, (
            f"inner sequence {type(node).__name__} unexpectedly carries .reader"
        )
    elif "reader" in own_vars:
        assert own_vars["reader"] is expected_reader

    positions = ("reader" in own_vars, *(own_vars.get(name) for name in POSITIONS))
    extra_vars = tuple(
        sorted((k, v) for k, v in own_vars.items() if k != "reader" and k not in POSITIONS)
    )

    if isinstance(node, models.Sequence):
        return (
            type(node).__name__,
            positions,
            extra_vars,
            tuple(_model_signature(child, expected_reader, top_level=False) for child in node),
        )
    return (
        type(node).__name__,
        _value_signature(node),
        positions,
        extra_vars,
    )


def _lazy_signature(
    lazy: models.Lazy,
    expected_source: str,
    expected_filename: str,
    expected_reader: HyReader,
) -> tuple[object, ...]:
    """Compare ``Lazy`` fields (source, filename, reader) and every yielded form."""
    assert isinstance(lazy, models.Lazy)
    lazy_vars = vars(lazy)
    assert lazy_vars["source"] == expected_source
    assert lazy_vars["filename"] == expected_filename
    assert lazy_vars["reader"] is expected_reader
    return tuple(_model_signature(form, expected_reader, top_level=True) for form in lazy)


def _read_with_importer(
    source: str,
    *,
    filename: str = "<test>",
    reader: HyReader | None = None,
) -> tuple[object, ...]:
    used_reader = HyReader() if reader is None else reader
    lazy = hy.importer.read_many(source, filename=filename, reader=used_reader, skip_shebang=False)
    return _lazy_signature(lazy, source, filename, used_reader)


def _read_with_importer_shebang(
    source: str,
    *,
    filename: str = "<test>",
    reader: HyReader | None = None,
) -> tuple[object, ...]:
    used_reader = HyReader() if reader is None else reader
    lazy = hy.importer.read_many(source, filename=filename, reader=used_reader, skip_shebang=True)
    return _lazy_signature(lazy, source, filename, used_reader)


def _hy_files(root: Path) -> list[Path]:
    def iter_files() -> Iterator[Path]:
        for directory, subdirectories, files in os.walk(root):
            subdirectories[:] = sorted(d for d in subdirectories if d not in SKIPPED_DIRS)
            for name in sorted(files):
                if Path(name).suffix in HY_SUFFIXES:
                    yield Path(directory) / name

    return list(iter_files())


@dataclass(frozen=True)
class _CodeDigest:
    """Canonicalized compiled code digest and structural picture."""

    sha256: str
    picture: object


def _compile_code_digest(source: str, module_name: str) -> _CodeDigest:
    """Compile Hy source as an import and return its canonicalized code digest and structural picture."""
    module = types.ModuleType(module_name)
    forms = hy.importer.read_many(
        source, filename=f"<{module_name}>", skip_shebang=True, reader=HyReader()
    )
    tree = hy.compiler.hy_compile(forms, module)
    assert isinstance(tree, ast.Module)
    code = records.canonical_gensyms(compile(tree, f"<{module_name}>", "exec"))

    def code_tuple(obj: types.CodeType) -> object:
        return (
            obj.co_code,
            tuple(code_tuple(c) if isinstance(c, types.CodeType) else c for c in obj.co_consts),
            obj.co_linetable,
            tuple(obj.co_positions()),
            obj.co_names,
            obj.co_varnames,
        )

    # Format 2 serializes every value, independent of shared references to equal objects.
    return _CodeDigest(
        sha256=hashlib.sha256(marshal.dumps(code, 2)).hexdigest(), picture=code_tuple(code)
    )


@dataclass(frozen=True)
class _ReadOutcome:
    """Normalized outcome (either parsed signature or error type and message)."""

    ok: bool
    value: object
    error_type: str
    error_text: str


def _error_signature(fn: Callable[[], object]) -> _ReadOutcome:
    try:
        return _ReadOutcome(ok=True, value=fn(), error_type="", error_text="")
    except (hy.errors.HyLanguageError, SyntaxError, ValueError, TypeError) as exc:
        return _ReadOutcome(
            ok=False,
            value=None,
            error_type=type(exc).__name__,
            error_text=re.sub(r" at 0x[0-9a-f]+", " at <addr>", str(exc)),
        )


# ---------------------------------------------------------------------------
# 1. Direct contract of doeff_hy_reader.read_forms


def test_read_forms_preorder_kinds_positions_and_text() -> None:
    """``read_forms`` returns pre-order 7-tuples with 1-based inclusive code-point positions and spec text rules."""
    reader_ext = _require_rust_reader()

    source = '(a [1 :kw "hi" r"\\n" b"xy" f"v={z}" #[[br]] #[f[q{w}]f]] {:k #(2 #{3})} \'u `v ~w ~@xs #* a #** kw #_ skip #^ int target)'
    reason, rows = reader_ext.read_forms(source)
    assert reason == ""
    assert rows[0] == ("expr", 1, 1, 1, len(source), "", 10)

    kinds = {row[0] for row in rows}
    assert kinds == {
        "expr",
        "list",
        "dict",
        "tuple",
        "set",
        "identifier",
        "keyword",
        "string",
        "prefix",
        "annotate",
    }

    # Verify child counts match pre-order tree structure and discard is excluded.
    def consume(idx: int) -> int:
        _kind, _sl, _sc, _el, _ec, _text, child_count = rows[idx]
        cursor = idx + 1
        for _ in range(child_count):
            cursor = consume(cursor)
        return cursor

    assert consume(0) == len(rows)

    # Check text rules: identifier/keyword/string preserve source text; prefix preserves symbol; others empty.
    by_text = [(row[0], row[5]) for row in rows]
    assert ("identifier", "a") in by_text
    assert ("identifier", "1") in by_text
    assert ("keyword", ":kw") in by_text
    assert ("string", '"hi"') in by_text
    assert ("string", 'r"\\n"') in by_text
    assert ("string", 'b"xy"') in by_text
    assert ("string", 'f"v={z}"') in by_text
    assert ("string", "#[[br]]") in by_text
    assert ("string", "#[f[q{w}]f]") in by_text
    for expected_prefix in ("'", "`", "~", "~@", "#*", "#**"):
        assert ("prefix", expected_prefix) in by_text
    assert all(
        row[5] == ""
        for row in rows
        if row[0] in {"expr", "list", "dict", "tuple", "set", "annotate"}
    )
    assert all(row[5] != "skip" for row in rows)

    # Verify annotate children are in source order: annotation first, target second.
    ann_idx = next(i for i, row in enumerate(rows) if row[0] == "annotate")
    assert rows[ann_idx][6] == 2
    assert (rows[ann_idx + 1][0], rows[ann_idx + 1][5]) == ("identifier", "int")
    assert (rows[ann_idx + 2][0], rows[ann_idx + 2][5]) == ("identifier", "target")


def test_read_forms_unicode_code_point_positions_and_multiline() -> None:
    """Positions count Unicode code points and newlines (1-based inclusive), matching Hy's ``getc``."""
    reader_ext = _require_rust_reader()

    source = '"\u3042"\n(\u3044 \u3046)'
    reason, rows = reader_ext.read_forms(source)
    assert reason == ""
    assert rows == [
        ("string", 1, 1, 1, 3, '"\u3042"', 0),
        ("expr", 2, 1, 2, 5, "", 2),
        ("identifier", 2, 2, 2, 2, "\u3044", 0),
        ("identifier", 2, 4, 2, 4, "\u3046", 0),
    ]


@pytest.mark.parametrize(
    ("source", "expected_reason"),
    [
        ("(a b", "issues"),
        ("[1 2", "issues"),
        ("{:a 1", "issues"),
        ("#(1 2", "issues"),
        ("#{1 2", "issues"),
        ("(a]", "issues"),
        (")", "issues"),
        ('"unterminated', "issues"),
        ("#[d[unterminated]x]", "issues"),
        ("'", "issues"),
        ("#^ int", "issues"),
        ("#_", "issues"),
        ("#foo 1", "tagged"),
        ("(a #bar [1 2])", "tagged"),
    ],
)
def test_read_forms_failure_reasons_return_empty_rows(source: str, expected_reason: str) -> None:
    reader_ext = _require_rust_reader()
    reason, rows = reader_ext.read_forms(source)
    assert reason == expected_reason
    assert rows == []


# ---------------------------------------------------------------------------
# 2. Parity: AST/models/vars/Lazy and compiled code digest vs hy.read_many


_SYNTAX_CASES: dict[str, tuple[str, bool]] = {
    "empty": ("", False),
    "whitespace-comments-discards": ("; c1\n  #_ (ignored 1 2)\n; c2\n", False),
    "collections": ("(do [1 2] {:a 3 :b 4} #(5 6) #{7 8})", False),
    "prefixes": ("'(a `b ~c ~@ds) (f #* args #** kwargs)", False),
    "annotate": ("#^ int x #^[str] y #^ (list int) z", False),
    "dotted-and-relative": (". .. ... a.b .a ..a.b (import . [x]) (import ..pkg.mod :as m)", False),
    "numbers-and-j": ("0 -42 0xff 0b1010 1_000 1.5 -0.0 1e-3 1+2j 3j j J nan inf", False),
    "strings-all-kinds": (
        (
            '"plain" "esc\\n\\t\\"\\\\\\x41" r"raw\\n" b"bytes\\x01" br"rawb\\n" '
            'f"a{b !r :>{w}}c" f"{(+ 1 2)=}" f"{(.join "; " xs)}" '
            '#[[bracket]] #[d[\nleading-nl\n]d] #[f[x={y !s}]f] t"v={(f x)!s}"'
        ),
        False,
    ),
    "unicode-and-crlf": ('"\u65e5\u672c\u8a9e"\r\n(\u3042 \u3044\r\n  \u3046)', False),
    "shebang-skipped": ("#!/usr/bin/env hy\n(+ 1 2)\n", True),
    "shebang-not-skipped": ("#!/usr/bin/env hy\n(+ 1 2)\n", False),
}


@pytest.mark.parametrize("name", sorted(_SYNTAX_CASES))
def test_rust_read_matches_hy_read_many_on_syntax_cases(name: str) -> None:
    """Every syntax construct produces identical types, values, 4 positions, vars, Lazy fields, or matching errors."""
    source, skip_shebang = _SYNTAX_CASES[name]
    read_fn = _read_with_importer_shebang if skip_shebang else _read_with_importer
    with _rust_read_installed() as rust_read:
        rust_ans = _error_signature(lambda: read_fn(source, filename=f"<{name}>"))
        with _rust_read_uninstalled(rust_read):
            hy_ans = _error_signature(lambda: read_fn(source, filename=f"<{name}>"))
    assert rust_ans == hy_ans, name


def _repo_mismatches(files: list[Path], root: Path, rust_read: _RustReadGuardModule) -> list[str]:
    def check_file(path: Path) -> str | None:
        source = path.read_text(encoding="utf-8")
        rust_ans = _error_signature(lambda: _read_with_importer_shebang(source, filename=str(path)))
        with _rust_read_uninstalled(rust_read):
            hy_ans = _error_signature(
                lambda: _read_with_importer_shebang(source, filename=str(path))
            )
        return f"{path.relative_to(root)}: rust != hy" if rust_ans != hy_ans else None

    return [mismatch for path in files if (mismatch := check_file(path)) is not None]


@pytest.mark.timeout(300)
def test_rust_read_matches_hy_read_many_across_all_doeff_hy_files() -> None:
    """Every .hy/.hyk/.hyp file in doeff produces identical models, positions, vars, and Lazy fields."""
    files = _hy_files(REPO)
    assert len(files) > 100, f"too few .hy files in {REPO}: {len(files)}"
    with _rust_read_installed() as rust_read:
        assert _repo_mismatches(files, REPO, rust_read) == []


@pytest.mark.timeout(600)
def test_rust_read_matches_hy_read_many_across_doeff_agent_tools_hy_files() -> None:
    """When doeff-agent-tools sits next to doeff, every .hy file in it matches ``hy.read_many`` identically."""
    if not AGENT_TOOLS.is_dir():
        pytest.skip(f"doeff-agent-tools is not next to doeff ({AGENT_TOOLS})")
    files = _hy_files(AGENT_TOOLS)
    if not files:
        pytest.skip(f"no .hy files found under {AGENT_TOOLS}")
    with _rust_read_installed() as rust_read:
        assert _repo_mismatches(files, AGENT_TOOLS, rust_read) == []


_COMPILE_EQUIV_SOURCES: dict[str, str] = {
    "doeff-macros": (
        "(require doeff-hy.macros [defk deff <- do!])\n"
        "(import doeff [do :as _doeff-do])\n"
        "(defk add-one [x]\n"
        "  {:pre [(: x int)] :post [(: % int)]}\n"
        "  (<- y (pure-value x))\n"
        "  (+ y (if (> y 0) 1 0)))\n"
        "(deff fmt [a b]\n"
        "  {:pre [(: a int) (: b str)] :post [(: % str)]}\n"
        '  f"{a}:{b !r}")\n'
    ),
    "collections-and-annotations": (
        "(defn f [#^ int x #* args #** kwargs]\n"
        "  (setv d {:a [1 2] :b #(3 4) :c #{5 6}})\n"
        "  #_ (discarded form)\n"
        "  (setv q '(1 ~x))\n"
        "  #(x d q args kwargs))\n"
    ),
}


@pytest.mark.parametrize("name", sorted(_COMPILE_EQUIV_SOURCES))
def test_compiled_code_digest_is_identical_with_rust_read(name: str) -> None:
    """Compiled bytecode objects (instructions, constants, line table, positions) have identical digests."""
    source = _COMPILE_EQUIV_SOURCES[name]
    # The first compile of a source in a process differs from every later one whichever reader reads it (two hy.reader compiles differ too), so
    # compile once before the two compared ones: both then start from the same process state and only the reader differs.
    _compile_code_digest(source, f"rust_equiv_{name}")
    with _rust_read_installed() as rust_read:
        rust_digest = _compile_code_digest(source, f"rust_equiv_{name}")
        with _rust_read_uninstalled(rust_read):
            hy_digest = _compile_code_digest(source, f"rust_equiv_{name}")
    assert rust_digest == hy_digest


# ---------------------------------------------------------------------------
# 3. Mutated / malformed sources: only identical AST or identical error (via fallback)


_MALFORMED_SOURCES = [
    "(+ 1 2",
    "(+ 1 2))",
    "[1 2)",
    "{:a 1]",
    "#(1 2",
    "#{1 2",
    '"unterminated',
    'f"unterminated {x',
    'f"{x !z}"',
    'f"}"',
    '"bad\\q"',
    "#[a[hello]b]",
    "#[a[hello",
    'b"\u65e5\u672c\u8a9e"',
    "a..b",
    "a.",
    ":a.b",
    "'",
    "`",
    "~",
    "#_",
    "#* ",
    "#** ",
    "#^ int",
    "#unknown-tag 1",
    "#!shebang-not-skipped\n1",
]


@pytest.mark.parametrize("source", _MALFORMED_SOURCES)
def test_malformed_sources_match_hy_read_many_or_fallback_identically(source: str) -> None:
    """Broken sources never diverge from ``hy.read_many``: either identical model or identical error type."""
    with _rust_read_installed() as rust_read:
        rust_ans = _error_signature(lambda: _read_with_importer(source, filename="<malformed>"))
        with _rust_read_uninstalled(rust_read):
            hy_ans = _error_signature(lambda: _read_with_importer(source, filename="<malformed>"))
    assert rust_ans.ok == hy_ans.ok
    if not rust_ans.ok:
        assert rust_ans.error_type == hy_ans.error_type
    else:
        assert rust_ans == hy_ans


def test_deterministic_single_char_mutations_never_diverge_from_hy_read_many() -> None:
    """Every single-character deletion/insertion mutation of a representative form agrees with Hy or fails identically."""
    base = '(defn g [x] {:k [1 :v "s\\n" f"{x}"] :s #{2} :t #(3)} #_ off #^ int y)'
    mutated_sources = [
        *[base[:i] + base[i + 1 :] for i in range(len(base))],
        *[
            base[:i] + ch + base[i:]
            for i in range(0, len(base), 5)
            for ch in ('"', "(", ")", "#", "\\")
        ],
    ]

    with _rust_read_installed() as rust_read:
        for mutated in mutated_sources:
            rust_ans = _error_signature(
                lambda m=mutated: _read_with_importer(m, filename="<mutated>")
            )
            with _rust_read_uninstalled(rust_read):
                hy_ans = _error_signature(
                    lambda m=mutated: _read_with_importer(m, filename="<mutated>")
                )
            assert rust_ans.ok == hy_ans.ok, mutated
            if not rust_ans.ok:
                assert rust_ans.error_type == hy_ans.error_type, mutated
            else:
                assert rust_ans == hy_ans, mutated


# ---------------------------------------------------------------------------
# 4. Install / uninstall / fallback paths and fallback_counts()


def test_hy_importer_works_without_rust_extension(monkeypatch: pytest.MonkeyPatch) -> None:
    """Normal Hy reading and baking work when ``doeff_hy_reader`` is absent."""
    module_guard = sys.modules.get("doeff_hy_bytecode_guard._rust_read")
    if module_guard is not None:
        module_guard.uninstall()
    monkeypatch.setitem(sys.modules, "doeff_hy_reader", None)
    if module_guard is not None:
        module_guard.install()
    source = '(defn ok [x] f"{x}")\n(setv v (ok 7))\n'
    try:
        forms = list(hy.importer.read_many(source, filename="<no-ext>"))
    finally:
        monkeypatch.undo()
        if module_guard is not None:
            module_guard.uninstall()
            module_guard.install()
    assert len(forms) == 2
    module = types.ModuleType("no_ext_probe")
    tree = hy.compiler.hy_compile(forms, module)
    assert isinstance(tree, ast.Module)
    code = compile(tree, "<no-ext>", "exec")
    exec(code, module.__dict__)
    assert module.v == "7"


def test_install_uninstall_idempotency() -> None:
    """``install`` and ``uninstall`` toggle ``installed()`` without double-wrapping ``hy.importer.read_many``."""
    rust_read = _require_rust_read_guard()
    assert rust_read.install() is True
    assert rust_read.installed() is True
    wrapped = hy.importer.read_many
    assert rust_read.install() is True
    assert hy.importer.read_many is wrapped

    rust_read.uninstall()
    try:
        assert rust_read.installed() is False
        assert hy.importer.read_many is not wrapped
    finally:
        assert rust_read.install() is True
        assert rust_read.installed() is True


def test_fallback_missing_extension(monkeypatch: pytest.MonkeyPatch) -> None:
    """Missing ``doeff_hy_reader`` falls back to ``hy.reader``, produces identical output, and counts ``missing``."""
    rust_read = _require_rust_read_guard()
    rust_read.uninstall()
    try:
        monkeypatch.setitem(sys.modules, "doeff_hy_reader", None)
        assert rust_read.install() is True
        before = dict(rust_read.fallback_counts())
        got = _read_with_importer("(defn f [x] (+ x 1))", filename="<missing>")
        after = dict(rust_read.fallback_counts())
        assert after.get("missing", 0) == before.get("missing", 0) + 1
    finally:
        rust_read.uninstall()
        monkeypatch.undo()
        rust_read.install()

    with _rust_read_uninstalled(rust_read):
        expected = _read_with_importer("(defn f [x] (+ x 1))", filename="<missing>")
    assert got == expected


def test_the_running_hy_reads_without_a_fallback() -> None:
    """The Hy the suite runs with (the locked one, or the declared floor in ``make test-hy-floor``) is verified: a plain read counts no fallback."""
    assert hy.__version__ in tree_rebuild.VERIFIED_HY_VERSIONS
    with _rust_read_installed() as rust_read:
        before = dict(rust_read.fallback_counts())
        _read_with_importer("(defn f [x] (+ x 1))", filename="<verified>")
        assert dict(rust_read.fallback_counts()) == before


def test_fallback_version_mismatch(monkeypatch: pytest.MonkeyPatch) -> None:
    """Hy version mismatch vs ``_tree_rebuild.VERIFIED_HY_VERSIONS`` falls back dynamically and counts ``version``."""
    with _rust_read_installed() as rust_read:
        monkeypatch.setattr(tree_rebuild, "VERIFIED_HY_VERSIONS", ("0.0.0-not-this-hy",))
        before = dict(rust_read.fallback_counts())
        got = _read_with_importer("(+ 1 2)", filename="<version>")
        after = dict(rust_read.fallback_counts())
        assert after.get("version", 0) == before.get("version", 0) + 1

        monkeypatch.undo()
        with _rust_read_uninstalled(rust_read):
            expected = _read_with_importer("(+ 1 2)", filename="<version>")
        assert got == expected


def test_fallback_non_str_stream() -> None:
    """Non-``str`` streams (``StringIO``) fall back to ``hy.reader`` identically and count ``stream``."""
    with _rust_read_installed() as rust_read:
        before = dict(rust_read.fallback_counts())
        reader = HyReader()
        lazy = hy.importer.read_many(io.StringIO("(+ 1 2)"), filename="<stream>", reader=reader)
        got = _lazy_signature(lazy, "(+ 1 2)", "<stream>", reader)
        after = dict(rust_read.fallback_counts())
        assert after.get("stream", 0) == before.get("stream", 0) + 1

        with _rust_read_uninstalled(rust_read):
            reader2 = HyReader()
            lazy2 = hy.importer.read_many(
                io.StringIO("(+ 1 2)"), filename="<stream>", reader=reader2
            )
            expected = _lazy_signature(lazy2, "(+ 1 2)", "<stream>", reader2)
        assert got == expected


def test_fallback_custom_reader_and_reader_macros_vs_plain_hy_reader() -> None:
    """Plain ``HyReader()`` (even with ``use_current_readers=True`` when no reader macros exist) uses Rust; custom readers/macros fall back."""

    class _CustomReader(HyReader):
        pass

    with _rust_read_installed() as rust_read:
        # Allowed: plain HyReader with matching built-in reader_macros.
        before_ok = dict(rust_read.fallback_counts())
        _read_with_importer("(+ 1 2)", reader=HyReader())
        _read_with_importer("(+ 1 2)", reader=HyReader(use_current_readers=True))
        after_ok = dict(rust_read.fallback_counts())
        assert after_ok.get("reader", 0) == before_ok.get("reader", 0)

        # Fallback: subclass
        before_sub = dict(rust_read.fallback_counts())
        got_sub = _read_with_importer("(+ 1 2)", reader=_CustomReader())
        assert dict(rust_read.fallback_counts()).get("reader", 0) == before_sub.get("reader", 0) + 1
        with _rust_read_uninstalled(rust_read):
            expected_sub = _read_with_importer("(+ 1 2)", reader=_CustomReader())
        assert got_sub == expected_sub

        # Fallback: bracketed_templates=True
        before_tpl = dict(rust_read.fallback_counts())
        _read_with_importer("#[t[v={x}]t]", reader=HyReader(bracketed_templates=True))
        assert dict(rust_read.fallback_counts()).get("reader", 0) == before_tpl.get("reader", 0) + 1

        # Fallback: custom reader macro on HyReader
        custom = HyReader()
        custom.reader_macros["inc"] = lambda r, _k: models.Expression(
            [models.Symbol("+"), r.parse_one_form(), models.Integer(1)]
        )
        before_mac = dict(rust_read.fallback_counts())
        got_mac = _read_with_importer("#inc 41", reader=custom)
        assert dict(rust_read.fallback_counts()).get("reader", 0) == before_mac.get("reader", 0) + 1
        assert (
            hy.eval(
                hy.models.Expression([models.Symbol("do"), *hy.read_many("#inc 41", reader=custom)])
            )
            == 42
        )
        with _rust_read_uninstalled(rust_read):
            expected_mac = _read_with_importer("#inc 41", reader=custom)
        assert got_mac == expected_mac


def test_fallback_issues_and_tagged_and_in_file_defreader() -> None:
    """Syntax ``issues``, ``tagged`` reader macros, and in-file ``defreader`` fall back identically and count accurately."""
    with _rust_read_installed() as rust_read:
        before_issues = dict(rust_read.fallback_counts())
        with pytest.raises(LexException):
            list(hy.importer.read_many("(+ 1", filename="<issues>"))
        assert (
            dict(rust_read.fallback_counts()).get("issues", 0) == before_issues.get("issues", 0) + 1
        )

        before_tagged = dict(rust_read.fallback_counts())
        with pytest.raises(LexException):
            list(hy.importer.read_many("#nonexistent 1", filename="<tagged>"))
        assert (
            dict(rust_read.fallback_counts()).get("tagged", 0) == before_tagged.get("tagged", 0) + 1
        )

        # In-file defreader defines a reader macro used later in the same module.
        source = (
            "(defreader dbl (setv x (.parse-one-form &reader)) `(+ ~x ~x))\n(setv value #dbl 21)\n"
        )
        before_defreader = dict(rust_read.fallback_counts())
        module = types.ModuleType("defreader_probe")
        forms = hy.importer.read_many(source, filename="<defreader>", reader=HyReader())
        tree = hy.compiler.hy_compile(forms, module)
        assert isinstance(tree, ast.Module)
        code = compile(tree, "<defreader>", "exec")
        exec(code, module.__dict__)
        assert module.value == 42
        assert (
            dict(rust_read.fallback_counts()).get("tagged", 0)
            == before_defreader.get("tagged", 0) + 1
        )


def test_fallback_model_build_exception() -> None:
    """When Rust succeeds but Python model construction raises (e.g. ``a..b``), ``_rust_read`` counts ``model_<Exc>`` and falls back."""
    reader_ext = _require_rust_reader()
    reason, rows = reader_ext.read_forms("a..b")
    assert reason == ""
    assert len(rows) == 1

    with _rust_read_installed() as rust_read:
        before = dict(rust_read.fallback_counts())
        with pytest.raises(LexException):
            list(hy.importer.read_many("a..b", filename="<bad-ident>"))
        after = dict(rust_read.fallback_counts())

        model_deltas = {
            k: after[k] - before.get(k, 0)
            for k in after
            if k.startswith("model_") and after[k] > before.get(k, 0)
        }
        assert sum(model_deltas.values()) == 1, (before, after)


# ---------------------------------------------------------------------------
# 5. Atom-only reading for f-strings and escaped strings


def test_atom_only_reading_for_fstrings_and_escaped_strings(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A file containing f-strings and escaped strings does not re-parse the whole file with ``HyReader.parse`` and reads only those atoms."""
    with _rust_read_installed() as rust_read:
        body_forms = "\n".join(f"(defn helper-{i} [x] (+ x {i}))" for i in range(40))
        source = (
            f"{body_forms}\n"
            '(setv escaped "line1\\nline2\\t\\"q\\"\\x41")\n'
            '(setv formatted f"sum={(+ 1 2) !r}")\n'
            "(setv bracket-fmt #[f[val={(* 3 4)}]f])\n"
            '(setv raw-bytes b"ab\\x00")\n'
        )

        parse_calls = 0
        orig_parse = HyReader.parse

        def counted_parse(
            self: HyReader, stream: object, filename: str | None = None, skip_shebang: bool = False
        ) -> object:
            nonlocal parse_calls
            parse_calls += 1
            return orig_parse(self, stream, filename, skip_shebang)

        getc_calls = 0
        orig_getc = HyReader.getc

        def counted_getc(self: HyReader) -> str:
            nonlocal getc_calls
            getc_calls += 1
            return orig_getc(self)

        with monkeypatch.context() as patch:
            patch.setattr(HyReader, "parse", counted_parse)
            patch.setattr(HyReader, "getc", counted_getc)
            got = _read_with_importer(source, filename="<atom-only>")

        assert parse_calls == 0
        assert getc_calls < len(source) // 3, (
            f"expected atom-only HyReader reads, got {getc_calls} chars for {len(source)}-char source"
        )

        with _rust_read_uninstalled(rust_read):
            expected = _read_with_importer(source, filename="<atom-only>")
        assert got == expected


# ---------------------------------------------------------------------------
# 6. Identifier cache (identifier_cache_info)


def test_identifier_cache_hits_and_isolates_positions() -> None:
    """``identifier_cache_info()`` follows ``functools.cache_info()``, caches repeated identifiers, and isolates positions."""
    with _rust_read_installed() as rust_read:
        unique = f"cache_ident_{uuid.uuid4().hex}"
        source = f"({unique}\n  {unique} {unique} {unique} {unique})"

        before = rust_read.identifier_cache_info()
        assert isinstance(before.hits, int)
        assert isinstance(before.misses, int)
        assert isinstance(before.currsize, int)
        assert before.maxsize is None or isinstance(before.maxsize, int)

        lazy = hy.importer.read_many(source, filename="<cache>", reader=HyReader())
        forms = list(lazy)
        after = rust_read.identifier_cache_info()

        assert after.misses - before.misses == 1
        assert after.hits - before.hits == 4
        assert after.currsize >= before.currsize

        expr = forms[0]
        assert isinstance(expr, models.Expression)
        symbols = [sym for sym in expr if isinstance(sym, models.Symbol)]
        assert len(symbols) == 5
        positions = [
            (sym.start_line, sym.start_column, sym.end_line, sym.end_column) for sym in symbols
        ]
        assert len(set(positions)) == 5
        assert positions[0] == (1, 2, 1, 1 + len(unique))
        assert positions[1][0] == 2


# ---------------------------------------------------------------------------
# 7. Regression test: fixed modules bake with 0 HyReader.parse calls


_FIXED_BAKE_MODULES: tuple[tuple[str, str], ...] = (
    (
        "bake_doeff.hy",
        (
            "(require doeff-hy.macros [defk deff <-])\n"
            "(import doeff [do :as _doeff-do])\n"
            "(defk compute [x]\n"
            "  {:pre [(: x int)] :post [(: % int)]}\n"
            "  (<- y (pure-value x))\n"
            "  (setv z (+ y 1))\n"
            "  z)\n"
            "(deff label [#^ int n]\n"
            "  {:pre [(: n int)] :post [(: % str)]}\n"
            "  #_ (unused form)\n"
            "  (str n))\n"
        ),
    ),
    (
        "bake_strings.hy",
        (
            '(setv plain "hello")\n'
            '(setv escaped "a\\nb\\t\\"c\\"")\n'
            '(setv raw r"\\d+")\n'
            '(setv raw-bytes b"xy\\x01")\n'
            "(setv bracket #[[multi\nline]])\n"
            '(defn greet [name] f"hi {name !r}")\n'
            "(defn bracket-greet [name] #[f[hi {name}]f])\n"
        ),
    ),
    (
        "bake_macros.hy",
        (
            "(defmacro twice [x] `(+ ~x ~x))\n"
            "(defn combine [a #* rest #** kw]\n"
            "  (let [b (twice a)]\n"
            "    #(b rest kw {:k #{1 2}} [3 4])))\n"
        ),
    ),
)


def test_the_fixed_modules_bake_with_zero_hy_reader_parses(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Count every parse, including atoms, for the fixed string and macro modules."""
    calls = _bake_calls(tmp_path, monkeypatch, _FIXED_BAKE_MODULES[1:])
    assert calls == {}, calls


def test_defk_bakes_without_parsing_the_source_file(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """defk also calls the public hy.read on the name of its helper, outside the importer."""
    calls = _bake_calls(tmp_path, monkeypatch, _FIXED_BAKE_MODULES[:1])
    assert not (calls.keys() - {(None, "doeff.do")}), calls
    assert calls.get((None, "doeff.do"), 0) <= 1


def _bake_calls(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, modules: tuple[tuple[str, str], ...]
) -> dict[tuple[str | None, str], int]:
    if hy.__version__ not in tree_rebuild.VERIFIED_HY_VERSIONS:
        pytest.skip("an unverified Hy always uses the Python reader")
    importlib.import_module("doeff_hy")
    calls: dict[tuple[str | None, str], int] = {}
    orig_parse = HyReader.parse

    def counted_parse(
        self: HyReader, stream: io.StringIO, filename: str | None = None, skip_shebang: bool = False
    ) -> object:
        key = filename, stream.getvalue()
        calls[key] = calls.get(key, 0) + 1
        return orig_parse(self, stream, filename, skip_shebang)

    monkeypatch.setattr(HyReader, "parse", counted_parse)
    for filename, source in modules:
        path = tmp_path / filename
        path.write_text(source, encoding="utf-8")
        mod_name = f"rust_read_bake_{path.stem}"
        loader = importlib.machinery.SourceFileLoader(mod_name, str(path))
        code = loader_hooks.source_to_code_as_import(loader, path.read_bytes(), str(path))
        assert isinstance(code, types.CodeType)
    print("HyReader.parse calls", {str(name or text): n for (name, text), n in calls.items()})
    return calls
