"""Expansion cache for doeff-hy-check.

Even checking just three changed files expands every .hy under the roots they import (105 in the core of the agora screen), which
took 36 seconds. Dependency expansion yields the same result as long as what it depended on is unchanged, so we
save the expanded Python, the position mapping and the findings, and the next run expands only what changed.

What an expansion depended on (built the same way as the bytecode record on the test-run side):
- The content of the source being expanded, its module name, and its path relative to the root (these affect diagnostic paths and import resolution).
- The record of macros used (``doeff_hy_bytecode_guard._loader_hooks.macro_recording``): the Hy version, the macros the expansion actually used (provider
  module name, macro name, and a digest of the closure of the macro function's code, including helpers the macro calls, constants it reads and imports in its body), the names looked up
  in the table that were not found and the providers that put macros into the table, and the sha256 of files for modules covered per file (such as targets of imports inside a macro body).
  Post-processing of the type-check expansion that cannot be traced from macros is included via the closure digest of ``POST_PROCESSING`` (``project``) in doeff_hy._static_check
  (``also``). Changes to unused macros, annotations or line numbers alone do not trigger a rebuild.
Previously the key held only a fingerprint of the whole doeff_hy package plus the .hy files reached through requires collected by reading the source with the Hy reader.
A single doeff_hy commit unrelated to expansion rebuilt every expansion (a one-file measurement went from 8 to 72 seconds), while changing a helper
.py called by a macro still hit a stale expansion.

The macros used are only known after expansion, so storage has two levels (same shape as the doeff-effect-analyzer expansion store, agora-redesign
#3598): under a location determined by the source content, module name, relative path and this file's version (<cache dir>/<first 2 chars>/<location>/),
put one entry per record (<record fingerprint>.json), and read only an entry whose record matches the current environment (``record_is_current_here``: look up the used
macros by module name in the current environment and compare digests).
Work trees with different doeff versions keep their entries side by side without overwriting each other.

The storage format is one JSON file per entry. A corrupt file is skipped as unreadable and expanded again.

To reduce opens in a warm run, we also keep a copy of the whole closure bundled into one file per set of checked files (the bundle; see the section below). The bundle is a copy; the entries are the source of truth.
"""

import base64
import hashlib
import json
import os
import sqlite3
import sys
import time
import zlib
from array import array
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, overload

from doeff_hy_bytecode_guard._loader_hooks import (
    record_fingerprint,
    record_from_json,
    record_is_current_here,
    record_to_json,
)

if TYPE_CHECKING:
    from doeff_hy_bytecode_guard._macro_use import FileState
    from doeff_hy_bytecode_guard._records import MacroRecord

# Version of the storage format (raise it when the format changes; it is part of the location name, so entries of old versions are not read).
# 2 = verify against the record of files whose expansion succeeded.
# 3 = verify against a per-macro record of the macros the expansion used (record row = table name, provider module name, macro name, digest).
# 4 = hold position mappings as one string of a packed array compressed down, rather than a list of lists of ints (PackedSpans).
CACHE_VERSION = 4


@dataclass(frozen=True)
class Span:
    """A range of expanded Python (0-based line and column, end exclusive) with the corresponding Hy position (1-based); the same type as static_check.Span."""

    start: tuple[int, int]
    end: tuple[int, int]
    hy_line: int
    hy_column: int


#: Name of the storage form (same type as Span; the repr type name enters the carry digest, so the type name stays Span).
CachedSpan = Span


#: Number of ints held by one position mapping (start line, start column, end line, end column, Hy line, Hy column).
_SPAN_CELLS = 6


class PackedSpans(Sequence[Span]):
    """Holds the sequence of position mappings as one int array per file. The expansion parent holds the mappings of all checked files (5,500 per day, 8.74 million entries)
    through pyright. If each were a list or Span object it would cost 200 to 400 bytes apiece, and free-threaded CPython does not return the memory of
    discarded small objects to the OS, so the pile once built stayed as RSS during pyright (2026-11-01: the parent reached 10GB).
    With an array each costs 24 bytes, and a Span is made one at a time on read and discarded (not remembered). The storage form is one string: the array bytes compressed with zlib and
    base64-encoded (a JSON list of lists would create one list per element just by reading). It reads as the same contents, same repr and same equality as a tuple
    (the repr enters the carry digest, static_carry.own_digest)."""

    __slots__ = ("_cells", "_mut_text")

    def __init__(self, cells: array, text: str | None = None) -> None:
        self._cells = cells
        self._mut_text = text

    @classmethod
    def of(cls, spans: Iterable[Span]) -> "PackedSpans":
        """To pack a sequence of Spans (in the child process right after expansion, so the pickle sent to the parent is also one array)."""
        if isinstance(spans, PackedSpans):
            return spans
        cells = array("i")
        for span in spans:
            cells.extend((*span.start, *span.end, span.hy_line, span.hy_column))
        return cls(cells)

    @classmethod
    def from_text(cls, text: str) -> "PackedSpans":
        """To restore from the storage form (payload). An unreadable string raises ValueError (the caller skips it as an unreadable entry; deferring until use would have
        a corrupt entry bring down the whole check after pyright). The string read is reused for rewriting (the bundle is rewritten every time)."""
        try:
            raw = zlib.decompress(base64.b64decode(text, validate=True))
        except zlib.error as error:
            raise ValueError(f"cannot decode position mappings: {error}") from error
        cells = array("i")
        if len(raw) % (cells.itemsize * _SPAN_CELLS):
            raise ValueError(f"byte count {len(raw)} of position mappings is not a multiple of one mapping's size")
        cells.frombytes(raw)
        if sys.byteorder != "little":
            cells.byteswap()
        return cls(cells, text)

    def payload(self) -> str:
        """To produce the storage form (base64 of compressed bytes; little-endian 4-byte ints)."""
        if self._mut_text is None:
            cells = self._cells
            if sys.byteorder != "little":
                cells = array("i", cells)
                cells.byteswap()
            self._mut_text = base64.b64encode(zlib.compress(cells.tobytes(), 1)).decode("ascii")
        return self._mut_text

    def _span(self, number: int) -> Span:
        """To make the number-th mapping into a Span only at read time (not remembered; remembering would defeat the point of holding an array)."""
        c = self._cells
        at = number * _SPAN_CELLS
        return Span((c[at], c[at + 1]), (c[at + 2], c[at + 3]), c[at + 4], c[at + 5])

    def __len__(self) -> int:
        return len(self._cells) // _SPAN_CELLS

    @overload
    def __getitem__(self, index: int) -> Span: ...

    @overload
    def __getitem__(self, index: slice) -> tuple[Span, ...]: ...

    def __getitem__(self, index: int | slice) -> Span | tuple[Span, ...]:
        """To read the number-th mapping (a slice yields a tuple); read the same way as a tuple."""
        if isinstance(index, slice):
            return tuple(self._span(number) for number in range(*index.indices(len(self))))
        size = len(self)
        number = index + size if index < 0 else index
        if not 0 <= number < size:
            raise IndexError("position mapping index out of range")
        return self._span(number)

    def __iter__(self) -> Iterator[Span]:
        return (self._span(number) for number in range(len(self)))

    def __eq__(self, other: object) -> bool:
        if isinstance(other, PackedSpans):
            return self._cells == other._cells
        return isinstance(other, tuple) and tuple(self) == other

    def __hash__(self) -> int:
        return hash(tuple(self))

    def __repr__(self) -> str:
        return repr(tuple(self))

    def __reduce__(self) -> tuple[object, ...]:
        return (PackedSpans, (self._cells, None))


class LazyPackedSpans(Sequence[Span]):
    """Holds a compressed PackedSpans payload string without base64/zlib decoding until position mappings are actually read."""

    __slots__ = ("_mut_decoded", "_text")

    def __init__(self, text: str) -> None:
        self._text = text
        self._mut_decoded: PackedSpans | None = None

    def _decoded(self) -> PackedSpans:
        if self._mut_decoded is None:
            self._mut_decoded = PackedSpans.from_text(self._text)
        return self._mut_decoded

    def payload(self) -> str:
        return self._text

    def __len__(self) -> int:
        return len(self._decoded())

    @overload
    def __getitem__(self, index: int) -> Span: ...

    @overload
    def __getitem__(self, index: slice) -> tuple[Span, ...]: ...

    def __getitem__(self, index: int | slice) -> Span | tuple[Span, ...]:
        return self._decoded()[index]

    def __iter__(self) -> Iterator[Span]:
        return iter(self._decoded())

    def __eq__(self, other: object) -> bool:
        if isinstance(other, LazyPackedSpans) and self._text == other._text:
            return True
        return self._decoded() == other

    def __hash__(self) -> int:
        return hash(self._decoded())

    def __repr__(self) -> str:
        return repr(self._decoded())


@dataclass(frozen=True)
class CachedFinding:
    """A saved finding (same fields as static_check.Diagnostic)."""

    path: str
    line: int
    column: int
    severity: str
    rule: str
    message: str


class BundleBodyReader:
    """Lazy reader for the bodies table (raw expanded Python text and spans payload) of one SQLite bundle.
    Opens a short-lived read-only connection on demand and closes it immediately so no lock is held between calls."""

    __slots__ = ("_mut_preloaded", "_mut_raw_spans", "_mut_spans", "_mut_texts", "_path")

    def __init__(self, path: Path) -> None:
        self._path = path
        self._mut_texts: dict[str, str] = {}
        self._mut_spans: dict[str, PackedSpans] = {}
        self._mut_raw_spans: dict[str, str] = {}
        self._mut_preloaded = False

    @property
    def path(self) -> Path:
        return self._path

    def preload_texts(self) -> None:
        """Load every row's raw expanded Python text in one SQLite query (used right before pyright staging)."""
        if self._mut_preloaded:
            return
        connection = _connect_bundle(self._path)
        try:
            for rel, text in connection.execute("SELECT relative, text FROM bodies"):
                if isinstance(rel, str) and isinstance(text, str):
                    self._mut_texts[rel] = text
            self._mut_preloaded = True
        finally:
            connection.close()

    def text_of(self, relative: str) -> str:
        cached = self._mut_texts.get(relative)
        if cached is not None:
            return cached
        connection = _connect_bundle(self._path)
        try:
            row = connection.execute("SELECT text FROM bodies WHERE relative = ?", (relative,)).fetchone()
        finally:
            connection.close()
        if row is None or not isinstance(row[0], str):
            raise OSError(f"missing body text for {relative} in bundle {self._path}")
        self._mut_texts[relative] = row[0]
        return row[0]

    def raw_spans_of(self, relative: str) -> str:
        cached = self._mut_raw_spans.get(relative)
        if cached is not None:
            return cached
        connection = _connect_bundle(self._path)
        try:
            row = connection.execute("SELECT spans FROM bodies WHERE relative = ?", (relative,)).fetchone()
        finally:
            connection.close()
        if row is None or not isinstance(row[0], str):
            raise OSError(f"missing body spans for {relative} in bundle {self._path}")
        self._mut_raw_spans[relative] = row[0]
        return row[0]

    def spans_of(self, relative: str) -> PackedSpans:
        cached = self._mut_spans.get(relative)
        if cached is not None:
            return cached
        decoded = PackedSpans.from_text(self.raw_spans_of(relative))
        self._mut_spans[relative] = decoded
        return decoded


class LazyBundleBody:
    """Reference to one row's lazily loaded text and spans inside a SQLite bundle."""

    __slots__ = ("_reader", "_relative")

    def __init__(self, reader: BundleBodyReader, relative: str) -> None:
        self._reader = reader
        self._relative = relative

    @property
    def reader(self) -> BundleBodyReader:
        return self._reader

    @property
    def relative(self) -> str:
        return self._relative

    def text(self) -> str:
        return self._reader.text_of(self._relative)

    def spans(self) -> PackedSpans:
        return self._reader.spans_of(self._relative)

    def raw_spans(self) -> str:
        return self._reader.raw_spans_of(self._relative)


class CachedProjection:
    """The part of one .hy expansion result that is saved and read back, plus the record of macros the expansion used.
    Rows loaded from a v4 SQLite bundle hold a LazyBundleBody so expanded Python text and spans are read only on demand."""

    __slots__ = ("_lazy_body", "_spans", "_text", "findings", "imports", "used")

    def __init__(
        self,
        text: str | None,
        spans: Sequence[Span] | None,
        findings: tuple[CachedFinding, ...],
        used: "MacroRecord",
        imports: tuple[str, ...] | None = None,
        *,
        lazy_body: LazyBundleBody | None = None,
    ) -> None:
        self._text = text
        self._spans = spans
        self.findings = findings
        self.used = used
        self.imports = imports
        self._lazy_body = lazy_body

    @classmethod
    def lazy(
        cls,
        findings: tuple[CachedFinding, ...],
        used: "MacroRecord",
        imports: tuple[str, ...] | None,
        body: LazyBundleBody,
    ) -> "CachedProjection":
        return cls(None, None, findings, used, imports, lazy_body=body)

    @property
    def lazy_body(self) -> LazyBundleBody | None:
        return self._lazy_body

    @property
    def text(self) -> str:
        if self._text is not None:
            return self._text
        assert self._lazy_body is not None
        return self._lazy_body.text()

    @property
    def spans(self) -> Sequence[Span]:
        if self._spans is not None:
            return self._spans
        assert self._lazy_body is not None
        return self._lazy_body.spans()

    def spans_payload(self) -> str:
        if self._spans is not None:
            if isinstance(self._spans, LazyPackedSpans):
                return self._spans.payload()
            return PackedSpans.of(self._spans).payload()
        assert self._lazy_body is not None
        return self._lazy_body.raw_spans()

    def __eq__(self, other: object) -> bool:
        if not isinstance(other, CachedProjection):
            return NotImplemented
        return (
            self.text == other.text
            and self.spans == other.spans
            and self.findings == other.findings
            and self.used == other.used
            and self.imports == other.imports
        )

    def __repr__(self) -> str:
        return (
            f"CachedProjection(text={self.text!r}, spans={self.spans!r}, "
            f"findings={self.findings!r}, used={self.used!r}, imports={self.imports!r})"
        )


@dataclass(frozen=True)
class CacheMiss:
    """Reason a saved expansion cannot be used (missing, or no entry with a record matching the current environment). The caller expands again and saves."""

    reason: str


def place(text: str, module: str, relative: str) -> str:
    """Location name of a source's expansion (determined by source content, module name, relative path and storage format version; see the docstring above)."""
    digest = hashlib.sha256()
    for part in (str(CACHE_VERSION), module, relative, text):
        digest.update(part.encode())
        digest.update(b"\0")
    return digest.hexdigest()


def _place_dir(cache_dir: Path, name: str) -> Path:
    return cache_dir / name[:2] / name


def load(cache_dir: Path, name: str, *, lazy_spans: bool = False) -> CachedProjection | CacheMiss:
    """Within a location, read an entry whose record of macros used matches the current environment. If none, a CacheMiss with a reason (the caller expands again)."""
    directory = _place_dir(cache_dir, name)
    if not directory.is_dir():
        return CacheMiss("missing")
    for entry in _newest_first(directory):
        match _read_entry(entry, lazy_spans=lazy_spans):
            case CachedProjection() as cached if record_is_current_here(cached.used):
                return cached
            case _:
                continue
    return CacheMiss("no entry with a record matching the current environment")


def read_place_candidates(cache_dir: Path, name: str, *, lazy_spans: bool = False) -> tuple[CachedProjection, ...]:
    """Read all syntactically valid entries under a location newest first without running record_is_current_here (safe to call from worker threads)."""
    directory = _place_dir(cache_dir, name)
    if not directory.is_dir():
        return ()
    found: list[CachedProjection] = []
    for entry in _newest_first(directory):
        parsed = _read_entry(entry, lazy_spans=lazy_spans)
        if isinstance(parsed, CachedProjection):
            found.append(parsed)
    return tuple(found)


def _newest_first(directory: Path) -> list[Path]:
    """List the entries in a location newest first. The entry matching the current environment is usually the most recently written, so old-version entries need not be read
    (a location with only one is not stat-ed)."""
    try:
        with os.scandir(directory) as scanned:
            found = [entry for entry in scanned if entry.name.endswith(".json")]
    except OSError:
        return []
    if len(found) > 1:
        found.sort(key=lambda entry: (-_mtime_ns(entry), entry.name))
    return [Path(entry.path) for entry in found]


def _mtime_ns(entry: os.DirEntry[str]) -> int:
    try:
        return entry.stat().st_mtime_ns
    except OSError:
        return 0


def _read_entry(path: Path, *, lazy_spans: bool = False) -> CachedProjection | CacheMiss:
    """Read one entry (CacheMiss if unreadable or malformed). The storage format version is checked against CACHE_VERSION (checking against a literal version would
    leave a version that raised CACHE_VERSION unable to read the entries it wrote itself)."""
    try:
        loaded: object = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        return CacheMiss(f"unreadable: {error}")
    return _entry_from_json(loaded, lazy_spans=lazy_spans)


def _entry_from_json(loaded: object, *, lazy_spans: bool = False) -> CachedProjection | CacheMiss:
    """Build one entry from JSON (CacheMiss if malformed; the same shape for an entry file and a bundle row)."""
    match loaded:
        case {
            "version": int(version),
            "used": used,
            "text": str(text),
            "spans": str(spans),
            "findings": list(findings),
        } if version == CACHE_VERSION:
            record = record_from_json(used)
            if record is None:
                return CacheMiss("record shape is wrong")
            try:
                packed: Sequence[Span] = LazyPackedSpans(spans) if lazy_spans else PackedSpans.from_text(spans)
                return CachedProjection(
                    text,
                    packed,
                    tuple(CachedFinding(**f) for f in findings),
                    record,
                    _imports_of(loaded),
                )
            except (TypeError, IndexError, ValueError) as error:
                return CacheMiss(f"field shape is wrong: {error}")
        case _:
            return CacheMiss("version or shape is wrong")


def _meta_from_json(loaded: object, body: LazyBundleBody) -> CachedProjection | CacheMiss:
    """Build one lazy CachedProjection from a v4 bundle rows.entry JSON object (metadata only; text and spans live in the bodies table)."""
    match loaded:
        case {
            "version": int(version),
            "used": used,
            "findings": list(findings),
        } if version == CACHE_VERSION:
            record = record_from_json(used)
            if record is None:
                return CacheMiss("record shape is wrong")
            try:
                return CachedProjection.lazy(
                    tuple(CachedFinding(**f) for f in findings),
                    record,
                    _imports_of(loaded),
                    body,
                )
            except (TypeError, IndexError, ValueError) as error:
                return CacheMiss(f"field shape is wrong: {error}")
        case _:
            return CacheMiss("version or shape is wrong")


def _imports_of(loaded: object) -> tuple[str, ...] | None:
    """The entry's import names (None for an old entry without them or a malformed one)."""
    match loaded:
        case {"imports": list(names)}:
            return tuple(str(name) for name in names)
        case _:
            return None


def _meta_payload(projection: CachedProjection) -> dict[str, object]:
    """Metadata-only JSON payload stored in v4 bundle rows.entry (excludes large text and spans)."""
    payload: dict[str, object] = {
        "version": CACHE_VERSION,
        "used": record_to_json(projection.used),
        "findings": [vars(f) for f in projection.findings],
    }
    if projection.imports is not None:
        payload["imports"] = list(projection.imports)
    return payload


def _entry_payload(projection: CachedProjection) -> dict[str, object]:
    payload: dict[str, object] = {
        "version": CACHE_VERSION,
        "used": record_to_json(projection.used),
        "text": projection.text,
        "spans": projection.spans_payload(),
        "findings": [vars(f) for f in projection.findings],
    }
    if projection.imports is not None:
        payload["imports"] = list(projection.imports)
    return payload


def store(cache_dir: Path, name: str, projection: CachedProjection) -> None:
    """Save an expansion to a record entry within a location. Checking continues even if writing fails (the cache is only for speed)."""
    path = _place_dir(cache_dir, name) / f"{record_fingerprint(projection.used)}.json"
    payload = _entry_payload(projection)
    # The temporary file has a per-writer name (pid and time): even when two workers sharing the store write the same entry at once, neither writes into the other's temporary file,
    # and one of the contents is renamed into place as is. If writing fails, no temporary file is left behind.
    _write_atomically(path, payload)


def _write_atomically(path: Path, payload: object) -> None:
    temporary = path.with_name(f"{path.name}.{os.getpid()}.{time.monotonic_ns()}.tmp")
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary.write_text(json.dumps(payload, ensure_ascii=False), encoding="utf-8")
        temporary.replace(path)
    except OSError:
        temporary.unlink(missing_ok=True)


# --- Per-closure bundle -------------------------------------------------------------------------
#
# A per-.hy entry opens twice on every lookup (reading the source and reading the entry; over 700 times for a 367-file closure). The bundle puts the rows of the whole closure
# (location name, expansion, record of macros used) into one SQLite file per set of checked files, so a warm run opens
# the bundle once and updates only changed, added, or removed rows instead of rewriting the whole closure. The bundle is a copy only for speed and the entries remain the source of truth:
# a file missing from or not matching the bundle falls back to the usual lookup (decide the location from the source content and look up the entry), and only changed rows are written at the end of that run.
#
# Property of not using stale expansions (the same two checks as the entry lookup):
# - source: a row holds the source size and mtime from when the bundle was written. If the current stat is the same, the content is trusted as the same; if different, rebuild
#   the location name from the source content and compare with the row's name (a file whose only mtime got newer reuses the bundle's expansion if the name is the same).
#   To avoid trusting and missing a rewrite that changes content while keeping size and mtime, a file whose mtime is newer than RACY_NS before the bundle write time
#   becomes a row without a stat and is checked by content every time (same as git's index racy check).
# - macro: each row is checked against the current environment with ``record_is_current_here(used)`` (same as an entry).
# Version 2 = JSON Lines (first line = version, each following line = one file; rewrote the entire file on any change).
# Version 3 = SQLite database (default DELETE rollback journal: one file at rest, one open on warm read, row-level incremental updates on change).
# Version 4 = SQLite database with separate metadata (`rows.entry` without text/spans) and raw payload (`bodies` table) so warm loads read ~4 MB instead of ~162 MB and decode spans/text only on demand.
BUNDLE_VERSION = 4
#: A file updated within this span of the bundle write time is not trusted by mtime and size (a rewrite within the same tick of a coarse clock).
RACY_NS = 2_000_000_000
#: Upper bound in seconds for waiting on a SQLite lock on a bundle before reporting the failure and continuing without the bundle.
BUNDLE_LOCK_TIMEOUT_SECONDS = 2.0


@dataclass(frozen=True)
class FileStat:
    """The source stat compared against a bundle row (size, mtime in ns)."""

    size: int
    mtime_ns: int


@dataclass(frozen=True)
class BundleRow:
    """One bundle row: module name of the file at a relative path, location name, stat when written (None if not trusted), and expansion."""

    module: str
    place: str
    stat: FileStat | None
    cached: CachedProjection


@dataclass(frozen=True)
class PlacedBundleRow:
    """One read bundle row and the relative path of the file it is for."""

    relative: str
    row: BundleRow


@dataclass(frozen=True)
class BundleLoad:
    """Result of reading a bundle: usable rows, whether a lock timed out, whether an error was reported, and relative paths of corrupt rows to repair."""

    rows: dict[str, BundleRow]
    locked: bool = False
    failed: bool = False
    corrupt_relatives: frozenset[str] = frozenset()


def bundle_key(root: Path, targets: Sequence[str]) -> str:
    """Name of the bundle (determined by the root, the set of relative paths of checked files, and the storage format version)."""
    digest = hashlib.sha256()
    for part in (str(BUNDLE_VERSION), str(CACHE_VERSION), str(root), *sorted(set(targets))):
        digest.update(part.encode())
        digest.update(b"\0")
    return digest.hexdigest()


def _bundle_path(cache_dir: Path, key: str) -> Path:
    return cache_dir / "bundles" / f"{key}.sqlite3"


def _report_bundle_error(path: Path, action: str, detail: object) -> None:
    """Write one diagnostic line to stderr naming the bundle and failure so falling back from the bundle is never silent."""
    print(f"doeff-hy-check: bundle {path} {action} failed ({detail}); continuing without bundle", file=sys.stderr)


def _is_lock_error(error: BaseException) -> bool:
    if not isinstance(error, sqlite3.OperationalError):
        return False
    message = str(error).lower()
    return "locked" in message or "busy" in message


def _is_corrupt_db_error(error: BaseException) -> bool:
    if isinstance(error, sqlite3.OperationalError):
        return False
    return isinstance(error, sqlite3.DatabaseError)


def _connect_bundle(path: Path) -> sqlite3.Connection:
    return sqlite3.connect(path, timeout=BUNDLE_LOCK_TIMEOUT_SECONDS, isolation_level=None)


def _bundle_row_from_db(
    relative: object,
    module: object,
    place_name: object,
    stat_size: object,
    stat_mtime_ns: object,
    entry_text: object,
    reader: BundleBodyReader,
) -> PlacedBundleRow | CacheMiss:
    """Build one PlacedBundleRow from a v4 SQLite rows entry (returns CacheMiss if malformed)."""
    if not (isinstance(relative, str) and isinstance(module, str) and isinstance(place_name, str) and isinstance(entry_text, str)):
        return CacheMiss("column type mismatch")
    try:
        loaded: object = json.loads(entry_text)
    except json.JSONDecodeError as error:
        return CacheMiss(f"invalid entry JSON: {error}")
    cached = _meta_from_json(loaded, LazyBundleBody(reader, relative))
    if isinstance(cached, CacheMiss):
        return cached
    if stat_size is None and stat_mtime_ns is None:
        stat: FileStat | None = None
    elif (
        isinstance(stat_size, int)
        and not isinstance(stat_size, bool)
        and isinstance(stat_mtime_ns, int)
        and not isinstance(stat_mtime_ns, bool)
    ):
        stat = FileStat(stat_size, stat_mtime_ns)
    else:
        return CacheMiss("invalid stat columns")
    return PlacedBundleRow(relative, BundleRow(module, place_name, stat, cached))


def load_bundle_state(cache_dir: Path, key: str) -> BundleLoad:
    """Read the SQLite bundle metadata rows (text and spans stay lazy in the bodies table). Missing bundle is a normal cold miss; corrupt, locked, or unreadable bundles report one line to stderr and fall back."""
    path = _bundle_path(cache_dir, key)
    try:
        if not path.exists():
            return BundleLoad({})
    except OSError as error:
        _report_bundle_error(path, "read", error)
        return BundleLoad({}, failed=True)

    connection: sqlite3.Connection | None = None
    try:
        connection = _connect_bundle(path)
        meta = dict(connection.execute("SELECT key, value FROM meta"))
        if meta.get("bundle_version") != str(BUNDLE_VERSION) or meta.get("cache_version") != str(CACHE_VERSION):
            _report_bundle_error(path, "read", f"unexpected metadata {meta!r}")
            return BundleLoad({}, failed=True)
        reader = BundleBodyReader(path)
        found: dict[str, BundleRow] = {}
        corrupt_rows = 0
        corrupt_relatives: set[str] = set()
        first_reason = ""
        for relative, module, place_name, stat_size, stat_mtime_ns, entry_text in connection.execute(
            "SELECT relative, module, place, stat_size, stat_mtime_ns, entry FROM rows"
        ):
            parsed = _bundle_row_from_db(relative, module, place_name, stat_size, stat_mtime_ns, entry_text, reader)
            if isinstance(parsed, CacheMiss):
                corrupt_rows += 1
                if isinstance(relative, str):
                    corrupt_relatives.add(relative)
                if not first_reason:
                    first_reason = parsed.reason
                continue
            found[parsed.relative] = parsed.row
        if corrupt_rows:
            _report_bundle_error(path, "read", f"skipped {corrupt_rows} corrupt row(s): {first_reason}")
        return BundleLoad(found, failed=corrupt_rows > 0, corrupt_relatives=frozenset(corrupt_relatives))
    except (sqlite3.Error, OSError) as error:
        _report_bundle_error(path, "read", error)
        return BundleLoad({}, locked=_is_lock_error(error), failed=True)
    finally:
        if connection is not None:
            connection.close()


def load_bundle(cache_dir: Path, key: str) -> dict[str, BundleRow]:
    """Read the bundle (empty if missing, unreadable, locked, or malformed; reports bundle failures to stderr)."""
    return load_bundle_state(cache_dir, key).rows


def bundle_signature(rows: dict[str, BundleRow]) -> dict[str, tuple[str, str, str, FileStat | None]]:
    """The value compared to decide whether to rewrite a bundle row (module name, location name, fingerprint of the record of macros the expansion used, trusted stat; the stat of a row
    with a newer mtime is not written, so None). Without the record fingerprint, a row re-expanded after a macro change would not be reflected in the bundle and would fall back to the entry every time."""
    horizon = time.time_ns() - RACY_NS
    return {
        relative: (
            row.module,
            row.place,
            record_fingerprint(row.cached.used),
            row.stat if row.stat is not None and row.stat.mtime_ns < horizon else None,
        )
        for relative, row in rows.items()
    }


def _recreate_bundle_schema(connection: sqlite3.Connection) -> None:
    connection.execute("DROP TABLE IF EXISTS bodies")
    connection.execute("DROP TABLE IF EXISTS rows")
    connection.execute("DROP TABLE IF EXISTS meta")
    connection.execute("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
    connection.execute(
        "CREATE TABLE rows ("
        "relative TEXT PRIMARY KEY, "
        "module TEXT NOT NULL, "
        "place TEXT NOT NULL, "
        "record_fp TEXT NOT NULL, "
        "stat_size INTEGER, "
        "stat_mtime_ns INTEGER, "
        "entry TEXT NOT NULL"
        ")"
    )
    connection.execute(
        "CREATE TABLE bodies ("
        "relative TEXT PRIMARY KEY, "
        "text TEXT NOT NULL, "
        "spans TEXT NOT NULL"
        ")"
    )
    connection.executemany(
        "INSERT INTO meta (key, value) VALUES (?, ?)",
        [("bundle_version", str(BUNDLE_VERSION)), ("cache_version", str(CACHE_VERSION))],
    )


def _write_bundle_db(
    path: Path,
    rows: dict[str, BundleRow],
    signature: dict[str, tuple[str, str, str, FileStat | None]],
    force_upsert: frozenset[str] = frozenset(),
) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    connection = _connect_bundle(path)
    try:
        connection.execute("PRAGMA synchronous = OFF")
        connection.execute("BEGIN IMMEDIATE")
        try:
            tables = {
                name
                for (name,) in connection.execute(
                    "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('meta', 'rows', 'bodies')"
                )
            }
            schema_current = False
            existing: dict[str, tuple[str, str, str, FileStat | None]] = {}
            if tables == {"meta", "rows", "bodies"}:
                meta = dict(connection.execute("SELECT key, value FROM meta"))
                if meta.get("bundle_version") == str(BUNDLE_VERSION) and meta.get("cache_version") == str(CACHE_VERSION):
                    schema_current = True
                    for rel, mod, pl, fp, sz, mt in connection.execute(
                        "SELECT relative, module, place, record_fp, stat_size, stat_mtime_ns FROM rows"
                    ):
                        stat = FileStat(sz, mt) if sz is not None and mt is not None else None
                        existing[rel] = (mod, pl, fp, stat)
            if not schema_current:
                _recreate_bundle_schema(connection)
            to_delete = [rel for rel in existing if rel not in signature]
            to_upsert = [rel for rel, sig in signature.items() if existing.get(rel) != sig or rel in force_upsert]
            if schema_current and not to_delete and not to_upsert:
                connection.execute("ROLLBACK")
                return
            if to_delete:
                delete_params = [(rel,) for rel in to_delete]
                connection.executemany("DELETE FROM rows WHERE relative = ?", delete_params)
                connection.executemany("DELETE FROM bodies WHERE relative = ?", delete_params)
            for rel in to_upsert:
                mod, pl, fp, stat = signature[rel]
                cached = rows[rel].cached
                entry_json = json.dumps(_meta_payload(cached), ensure_ascii=False)
                connection.execute(
                    "INSERT INTO rows (relative, module, place, record_fp, stat_size, stat_mtime_ns, entry) "
                    "VALUES (?, ?, ?, ?, ?, ?, ?) "
                    "ON CONFLICT(relative) DO UPDATE SET "
                    "module = excluded.module, "
                    "place = excluded.place, "
                    "record_fp = excluded.record_fp, "
                    "stat_size = excluded.stat_size, "
                    "stat_mtime_ns = excluded.stat_mtime_ns, "
                    "entry = excluded.entry",
                    (
                        rel,
                        mod,
                        pl,
                        fp,
                        stat.size if stat is not None else None,
                        stat.mtime_ns if stat is not None else None,
                        entry_json,
                    ),
                )
                prev = existing.get(rel)
                same_body = (
                    schema_current
                    and prev is not None
                    and prev[1] == pl
                    and prev[2] == fp
                    and rel not in force_upsert
                )
                if not same_body:
                    lazy = cached.lazy_body
                    if lazy is not None and lazy.reader.path == path:
                        # Row body is already in this DB under the open transaction; avoid opening a nested connection.
                        body_row = connection.execute(
                            "SELECT text, spans FROM bodies WHERE relative = ?", (lazy.relative,)
                        ).fetchone()
                        if body_row is not None:
                            body_text, body_spans = str(body_row[0]), str(body_row[1])
                        else:
                            body_text, body_spans = cached.text, cached.spans_payload()
                    else:
                        body_text, body_spans = cached.text, cached.spans_payload()
                    connection.execute(
                        "INSERT INTO bodies (relative, text, spans) VALUES (?, ?, ?) "
                        "ON CONFLICT(relative) DO UPDATE SET text = excluded.text, spans = excluded.spans",
                        (rel, body_text, body_spans),
                    )
            connection.execute("COMMIT")
        except BaseException:
            if connection.in_transaction:
                connection.execute("ROLLBACK")
            raise
    finally:
        connection.close()


def store_bundle(
    cache_dir: Path,
    key: str,
    rows: dict[str, BundleRow],
    *,
    report_failure: bool = True,
    force_upsert: frozenset[str] = frozenset(),
) -> None:
    """Incrementally update the SQLite bundle (writes only changed, added, or removed rows; checking continues even if writing fails)."""
    path = _bundle_path(cache_dir, key)
    signature = bundle_signature(rows)
    try:
        _write_bundle_db(path, rows, signature, force_upsert)
    except sqlite3.DatabaseError as error:
        if _is_corrupt_db_error(error):
            try:
                path.unlink(missing_ok=True)
                _write_bundle_db(path, rows, signature, force_upsert)
                return
            except (sqlite3.Error, OSError) as retry_error:
                if report_failure:
                    _report_bundle_error(path, "write", retry_error)
                return
        if report_failure:
            _report_bundle_error(path, "write", error)
    except (sqlite3.Error, OSError) as error:
        if report_failure:
            _report_bundle_error(path, "write", error)


def stat_of(path: Path | str) -> FileStat | None:
    """The stat of a file compared against a bundle row (size, mtime in ns; None if unreadable)."""
    try:
        status = os.stat(path)
    except OSError:
        return None
    return FileStat(status.st_size, status.st_mtime_ns)


def row_is_current(row: BundleRow, module: str, stat: FileStat | None) -> bool:
    """Whether a row may be trusted without reading the source (module name and stat are the same as when written, and the macros the expansion used match the current environment)."""
    return (
        row.stat is not None
        and row.stat == stat
        and row.module == module
        and record_is_current_here(row.cached.used)
    )


_MACRO_DIGEST_CACHE_VERSION = 1
_MACRO_DIGEST_CACHE_FILE = "macro-digests-v1.cache"
_MACRO_DIGEST_CACHE_MAX_ENTRIES = 2048


def _macro_env_prefix(hy_version: str) -> str:
    material = json.dumps(
        [_MACRO_DIGEST_CACHE_VERSION, sys.executable, sys.prefix, hy_version, list(sys.path)],
        ensure_ascii=False,
    )
    return hashlib.sha256(material.encode("utf-8")).hexdigest()[:24]


@dataclass(frozen=True)
class _CachedMacroDigest:
    digest: str
    files: tuple[tuple[str, int, int], ...]


class MacroDigestCache:
    """Cross-process disk cache of verified macro and value closure digests used by doeff-hy-check.
    Entries are keyed by interpreter, Hy version, sys.path, relevant env vars, and macro/value identity,
    and are trusted only when every walked file still matches its recorded (mtime_ns, size)."""

    __slots__ = (
        "_env_prefix",
        "_mut_dirty",
        "_mut_entries",
        "_mut_loaded",
        "_mut_verified_macros",
        "_mut_verified_values",
        "_path",
    )

    def __init__(self, cache_dir: Path, hy_version: str) -> None:
        self._path = cache_dir / _MACRO_DIGEST_CACHE_FILE
        self._env_prefix = _macro_env_prefix(hy_version)
        self._mut_entries: dict[str, _CachedMacroDigest] = {}
        self._mut_verified_macros: dict[tuple[str, str, str, str], str] = {}
        self._mut_verified_values: dict[tuple[str, str], str] = {}
        self._mut_loaded = False
        self._mut_dirty = False

    def _ensure_loaded(self) -> None:
        if self._mut_loaded:
            return
        self._mut_loaded = True
        try:
            raw = json.loads(self._path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return
        if not isinstance(raw, dict) or raw.get("version") != _MACRO_DIGEST_CACHE_VERSION:
            return
        entries = raw.get("entries")
        if not isinstance(entries, dict):
            return
        for key, row in entries.items():
            if not (isinstance(key, str) and isinstance(row, dict)):
                continue
            digest = row.get("digest")
            files = row.get("files")
            if not (isinstance(digest, str) and isinstance(files, list)):
                continue
            parsed_files: list[tuple[str, int, int]] = []
            valid = True
            for item in files:
                if (
                    isinstance(item, list)
                    and len(item) == 3
                    and isinstance(item[0], str)
                    and isinstance(item[1], int)
                    and isinstance(item[2], int)
                ):
                    parsed_files.append((item[0], item[1], item[2]))
                else:
                    valid = False
                    break
            if valid and parsed_files:
                self._mut_entries[key] = _CachedMacroDigest(digest, tuple(parsed_files))

    def _macro_key(self, table: str, module: str, name: str, covered: str) -> str:
        return f"m:{self._env_prefix}:{table}:{module}:{name}:{covered}"

    def _value_key(self, module: str, name: str) -> str:
        return f"v:{self._env_prefix}:{module}:{name}"

    def _files_match(
        self, entry: _CachedMacroDigest, unchanged: Callable[["FileState"], bool]
    ) -> bool:
        from doeff_hy_bytecode_guard._macro_use import FileState

        return all(unchanged(FileState(path, mtime_ns, size)) for path, mtime_ns, size in entry.files)

    def lookup_macro(
        self, table: str, module: str, name: str, covered: str, unchanged: Callable[["FileState"], bool]
    ) -> str | None:
        mem_key = (table, module, name, covered)
        known = self._mut_verified_macros.get(mem_key)
        if known is not None:
            return known
        self._ensure_loaded()
        entry = self._mut_entries.get(self._macro_key(table, module, name, covered))
        if entry is None or not self._files_match(entry, unchanged):
            return None
        self._mut_verified_macros[mem_key] = entry.digest
        return entry.digest

    def save_macro(
        self, table: str, module: str, name: str, covered: str, digest: str, files: tuple["FileState", ...]
    ) -> None:
        horizon = time.time_ns() - RACY_NS
        if any(state.mtime_ns >= horizon for state in files):
            return
        self._ensure_loaded()
        key = self._macro_key(table, module, name, covered)
        new_entry = _CachedMacroDigest(digest, tuple((s.path, s.mtime_ns, s.size) for s in files))
        self._mut_verified_macros[(table, module, name, covered)] = digest
        if self._mut_entries.get(key) != new_entry:
            self._mut_entries[key] = new_entry
            self._mut_dirty = True

    def lookup_value(
        self, module: str, name: str, unchanged: Callable[["FileState"], bool]
    ) -> str | None:
        mem_key = (module, name)
        known = self._mut_verified_values.get(mem_key)
        if known is not None:
            return known
        self._ensure_loaded()
        entry = self._mut_entries.get(self._value_key(module, name))
        if entry is None or not self._files_match(entry, unchanged):
            return None
        self._mut_verified_values[mem_key] = entry.digest
        return entry.digest

    def save_value(
        self, module: str, name: str, digest: str, files: tuple["FileState", ...]
    ) -> None:
        horizon = time.time_ns() - RACY_NS
        if any(state.mtime_ns >= horizon for state in files):
            return
        self._ensure_loaded()
        key = self._value_key(module, name)
        new_entry = _CachedMacroDigest(digest, tuple((s.path, s.mtime_ns, s.size) for s in files))
        self._mut_verified_values[(module, name)] = digest
        if self._mut_entries.get(key) != new_entry:
            self._mut_entries[key] = new_entry
            self._mut_dirty = True

    def flush(self) -> None:
        if not self._mut_dirty:
            return
        self._mut_dirty = False
        entries = self._mut_entries
        if len(entries) > _MACRO_DIGEST_CACHE_MAX_ENTRIES:
            keep = list(entries.keys())[-_MACRO_DIGEST_CACHE_MAX_ENTRIES:]
            entries = {k: entries[k] for k in keep}
        payload = {
            "version": _MACRO_DIGEST_CACHE_VERSION,
            "entries": {
                key: {"digest": entry.digest, "files": [list(item) for item in entry.files]}
                for key, entry in entries.items()
            },
        }
        _write_atomically(self._path, payload)


@dataclass(frozen=True)
class DirListing:
    """Names of files and dirs directly under one directory (both empty if missing or unreadable)."""

    files: frozenset[str]
    dirs: frozenset[str]


def sorted_root_prefixes(roots: Sequence[Path]) -> tuple[str, ...]:
    """Precompute root prefixes sorted deepest-first with trailing separator for fast string-based module_name lookups."""
    sep = os.sep
    ordered = sorted(roots, key=lambda r: len(r.parts), reverse=True)
    return tuple(s if s.endswith(sep) else s + sep for r in ordered for s in (str(r),))


def module_name_from_prefixes(prefixes: tuple[str, ...], source_str: str) -> str:
    sep = os.sep
    for prefix in prefixes:
        if source_str.startswith(prefix):
            rel = source_str[len(prefix) :]
            dot = rel.rfind(".")
            if dot > rel.rfind(sep):
                rel = rel[:dot]
            if rel.endswith(f"{sep}__init__"):
                rel = rel[: -(len(sep) + 8)]
            elif rel == "__init__":
                return ""
            return rel.replace(sep, ".")
    raise ValueError(f"{source_str!r} is not under any import root")


def listing_str(directory: str) -> DirListing:
    try:
        with os.scandir(directory) as entries:
            scanned = list(entries)
        return DirListing(
            frozenset(entry.name for entry in scanned if entry.is_file()),
            frozenset(entry.name for entry in scanned if entry.is_dir()),
        )
    except OSError:
        return DirListing(frozenset(), frozenset())


def present_in_dir_str(
    directory: str, name: str, listing: Callable[[str], DirListing]
) -> tuple[Path, ...]:
    """String-path candidate lookup for one search dir (keyed per (dir, name) so repo-root imports resolve once across all subdirectories)."""
    *packages, leaf = name.split(".")
    sep = os.sep
    current = directory
    for part in packages:
        if part not in listing(current).dirs:
            return ()
        current = f"{current}{sep}{part}"
    here = listing(current)
    present: list[Path] = []
    leaf_hy = f"{leaf}.hy"
    if leaf_hy in here.files:
        present.append(Path(f"{current}{sep}{leaf_hy}"))
    if leaf in here.dirs:
        sub = f"{current}{sep}{leaf}"
        if "__init__.hy" in listing(sub).files:
            present.append(Path(f"{sub}{sep}__init__.hy"))
    return tuple(present)


def search_dirs_str(root_str: str, root_strs: tuple[str, ...], parent_dir: str) -> tuple[str, ...]:
    """String-path equivalent of search_dirs(root, roots, source) keyed by parent directory."""
    sep = os.sep
    root_prefix = root_str if root_str.endswith(sep) else root_str + sep
    local: list[str] = []
    cur = parent_dir
    while cur == root_str or cur.startswith(root_prefix):
        local.append(cur)
        if cur == root_str:
            break
        nxt = os.path.dirname(cur)
        if nxt == cur:
            break
        cur = nxt
    return tuple(dict.fromkeys((*root_strs, *local)))


@dataclass(frozen=True)
class ColdProbe:
    source: Path
    relative: str
    module: str
    stat: FileStat | None
    key: str
    candidates: tuple[CachedProjection, ...]


def probe_cold_source(
    source: Path,
    relative: str,
    module: str,
    stat: FileStat | None,
    cache_dir: Path,
    lazy_spans: bool,
) -> ColdProbe:
    key = place(source.read_text(encoding="utf-8"), module, relative)
    candidates = read_place_candidates(cache_dir, key, lazy_spans=lazy_spans)
    return ColdProbe(source, relative, module, stat, key, candidates)


def link_children_recorded(src_str: str, dst_str: str) -> frozenset[str]:
    """Create dst_str with symlinks to src_str's entries (excluding .git/__pycache__/.hy) and return entry names for O(1) same-name .py checks."""
    os.mkdir(dst_str)
    is_nt = os.name == "nt"
    sep = os.sep
    names: list[str] = []
    with os.scandir(src_str) as entries:
        for entry in entries:
            name = entry.name
            names.append(name)
            if name not in {".git", "__pycache__"} and not name.endswith(".hy"):
                if is_nt:
                    os.symlink(entry.path, f"{dst_str}{sep}{name}", target_is_directory=entry.is_dir())
                else:
                    os.symlink(entry.path, f"{dst_str}{sep}{name}")
    return frozenset(names)


@dataclass(frozen=True)
class StagedTree:
    """Result of staging expanded .py files into a temporary pyright mirror."""

    written: dict[Path, object]
    notes: list[str]


def stage_projections(root: Path, stage: Path, projections: dict[Path, object]) -> StagedTree:
    """Mirror root into stage using symlinks (materializing each directory at most once) and write each projection's expanded Python."""
    root_str = str(root)
    sep = os.sep
    root_prefix = root_str if root_str.endswith(sep) else root_str + sep
    stage_str = str(stage)
    dir_entries: dict[str, frozenset[str]] = {"": link_children_recorded(root_str, stage_str)}
    written: dict[Path, object] = {}
    notes: list[str] = []
    for source, projection in projections.items():
        src_str = str(source)
        rel_hy = src_str[len(root_prefix) :] if src_str.startswith(root_prefix) else str(source.relative_to(root))
        slash = rel_hy.rfind(sep)
        parent_rel = rel_hy[:slash] if slash >= 0 else ""
        leaf_hy = rel_hy[slash + 1 :] if slash >= 0 else rel_hy
        leaf_py = f"{leaf_hy[:-3]}.py" if leaf_hy.endswith(".hy") else f"{leaf_hy}.py"
        if parent_rel not in dir_entries:
            cur_rel = ""
            cur_stage = stage_str
            cur_orig = root_str
            for part in parent_rel.split(sep):
                cur_rel = f"{cur_rel}{sep}{part}" if cur_rel else part
                cur_stage = f"{cur_stage}{sep}{part}"
                cur_orig = f"{cur_orig}{sep}{part}"
                if cur_rel not in dir_entries:
                    if os.path.islink(cur_stage):
                        os.unlink(cur_stage)
                        dir_entries[cur_rel] = link_children_recorded(cur_orig, cur_stage)
                    else:
                        dir_entries[cur_rel] = frozenset(os.listdir(cur_orig)) if os.path.isdir(cur_orig) else frozenset()
        if leaf_py in dir_entries[parent_rel]:
            rel_py = f"{parent_rel}{sep}{leaf_py}" if parent_rel else leaf_py
            notes.append(f"{rel_py}: a .py with the same name exists, so {leaf_hy} cannot be checked")
            continue
        dst_str = f"{stage_str}{sep}{parent_rel}{sep}{leaf_py}" if parent_rel else f"{stage_str}{sep}{leaf_py}"
        text: str = getattr(projection, "text")
        with open(dst_str, "w", encoding="utf-8") as out:
            out.write(text)
        written[Path(dst_str)] = projection
    return StagedTree(written, notes)


class LazyStagedTexts(Mapping[Path, str]):
    """Read-only mapping from .hy Path to expanded Python text that triggers lazy bundle reads only for queried paths."""

    __slots__ = ("_projections",)

    def __init__(self, projections: Mapping[Path, object]) -> None:
        self._projections = projections

    def __getitem__(self, key: Path) -> str:
        text: str = getattr(self._projections[key], "text")
        return text

    def __iter__(self) -> Iterator[Path]:
        return iter(self._projections)

    def __len__(self) -> int:
        return len(self._projections)


def default_cache_dir() -> Path:
    """Default location: the dir named by $DOEFF_HY_CHECK_CACHE (for callers pointing it at a dir that persists across runs; agora-redesign
    #3863); otherwise under the XDG cache (does not dirty the consumer repo's tree)."""
    from doeff_hy import _env_places as env_places

    configured = env_places.check_cache_setting()
    return Path(configured) if configured else env_places.cache_home() / "doeff-hy-check"
