"""Store for the trees that import-time compilation expanded, so doeff-effect-analyzer does not expand the same source again.

A changed Hy module is compiled at import time when each daily session gathers its checks (macro expansion is heavy: about 30 s for a 4,447-line module),
and the analyzer of the closing check expanded the same source a second time (the second run within the same second). The import compile hook (``loader_hooks``) receives, below the Hy hook,
the expanded tree and the record of the macros the expansion depended on, so those two are stored here. The analyzer looks here before its own expansion
(the direction stays analyzer -> doeff-hy; doeff-hy does not import the analyzer).

The store is a tree entry (``.tree``) inside the bytecode store (``code_store``, environment variable ``DOEFF_HY_CODE_STORE``). The compiling process
puts the tree in the same store where it puts the bytecode, so while that module's bytecode is in the store, the tree sits next to it no matter which process compiled
(previously only a compile in a process whose analyzer-store variable pointed at a directory stored a tree, and a job compile without that variable, which the worker does not pass to job children,
left no tree behind; the daily run hit the bytecode, did not compile, and the analyzer expanded again). Trees are stored and read only in a named store, where the environment variable points at a directory
(unset, empty, or ``off`` means no store, so an ordinary import compile gets no extra tree writes, and the default user cache directory is not used either).
The analyzer's own expansion-tree store (``DOEFF_EFFECT_ANALYZER_CACHE``) does not decide this location here; there are not two tree stores.

Place: the directory of the code key of the same source (``code_store.hy_code_key`` -- module name, Hy version, Python cache tag, optimization level and the source content), next
to that source's code; entries named ``<fingerprint of the macro record the expansion used><format mark>.tree``. The format mark is a digest of the tree tag (``TREE_TAG``) and the
record shape (``RECORD_TAG``), so an entry of another format is never listed (nor counted against the cap of this one). The reader checks the record against the macros of the
current environment (``record_is_current_here``) before reading the tree, so the tree of an entry whose macros changed is never read. The path is not part of the place (a source with
identical content hits from another worktree too, as in the analyzer's store). The Python is the code key's cache tag (implementation and ``major.minor``), not ``sys.version``: the
tree is the ``ast.Module`` Hy builds itself (Python's parser takes no part) and pickles by node class and field, which change only between minor versions -- the reasoning of the
analyzer's ``_hy_expansion._python_series``.

Why the code's directory (tree tag 3; tag 2 had a key directory of its own): what keeps or drops a source's code -- the copy of the store saved for borrowed machines, the
worker's sweep -- reads the directory, and a tree of its own was kept by another measure than its code. The code's access time advances at every import (the .pyc is a hardlink to
the entry); a tree is marked only when the analyzer reads it, and an added one is placed 1 to 2 days back. The copy kept code read within 3 days and dropped other files unwritten for
7, so the trees of unchanged sources fell out after about a week while their code stayed -- and a code hit compiles nothing, so no import wrote them again (2026-12: the patrol closure
test expanded 19 modules again on every cold run). A tree that is missing all the same (the trees of tag 2 are not read, a key over its cap, a machine that does not save its store) is
written again by the import side when the analyzer asks for it (:func:`import_tree_by_compiling` -- the expansion an import compile makes, stored as the compile hook stores
it); the analyzer never writes here.

Entry contents (tree tag 4): the pickle of the macro record, then the pickle of the table of where each part of the tree lies (``TreeTable``), then the parts, each a
pickle compressed with zlib on its own: the prelude (the statements of the body that are not a definition by themselves) and each def or class statement of the body (the cut
is ``_definition_split``'s, which the analyzer numbers its chunks by). A reader decodes the record and the table, and then only the parts asked for
(``StoredDefinitions``): the analyzer follows a few definitions of each module it reaches, and decoding every module's whole tree was the largest part of a cold analysis
(the patrol closure test, 2026-12: 591 modules, about 4 million nodes, 9.2 to 16.2 s), while about a quarter of the nodes lie in definitions it never follows.
The parts stay in one file per entry (one file per definition would multiply the files the store's copy saves and fetches one by one). An entry of the
previous format (tag 3 — the whole tree in one compressed pickle) is read whole when it is the only one, named in one line, and written again in this format
(:func:`read_import_tree`). A tree is several times the size of the code for the same source
(about 196 KB on average; the pickle is a highly repetitive syntax tree and compresses to about 1/6 to 1/7), so it is stored compressed to keep the store at the same order of size as the bytecode
(compression costs about 2 ms per module). The cap on the number of entries (``code_store.TREE_ENTRIES_PER_KEY``) and the worker's sweep that deletes entries unused for 7 days
follow the ``code_store`` conventions: every hit refreshes the entry's timestamp to now.

Do not mix this with the analyzer's own store (``expansions/``): its keys carry the digest of the analyzer's own source, and the analyzer is the sole owner of the trees it wrote. Here, this module is the sole owner
of what the Hy compile hook received. Expansion trees for type checking are not written
(the hook records nothing for ``TYPE_CHECK_EXPANSION``, so none arrive here either).

This is not a module imported by the wrapper that is loaded at startup (it is loaded only when a Hy source is hit).
"""

import ast
import atexit
import functools
import pickle
import sys
import time
import zlib
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass
from typing import NamedTuple, NoReturn

from doeff_hy_bytecode_guard import _code_store as code_store
from doeff_hy_bytecode_guard._definition_split import (
    Definitions,
    HeldDefinitions,
    definition_name,
    is_definition_statement,
    top_level_definitions,
)
from doeff_hy_bytecode_guard._loader_hooks import (
    hy_store_key,
    macro_recording,
    record_fingerprint,
    record_is_current_here,
)
from doeff_hy_bytecode_guard._records import RECORD_TAG, MacroRecord

#: Tag for the tree entry format (bump the trailing number when the format or location changes; old entries then stop being listed). 2 = the store lives inside the bytecode store and
#: trees are stored compressed (1 = the version stored uncompressed under the analyzer's store). 3 = the trees lie in the directory of the code key of the same source.
#: 4 = the tree is stored one top-level definition at a time behind a table of where each part lies (``TreeTable``), so a reader decodes only the definitions it follows.
TREE_TAG = "doeff-hy/import-trees/4"

#: The tag of the format before (the whole tree in one compressed pickle). An entry of it is read whole only when no entry of this format is there, and
#: is then written again in this format (``read_import_tree``) — so the change of format costs each machine one whole read per module, not a compile.
PREVIOUS_TREE_TAG = "doeff-hy/import-trees/3"

#: Compression level (zlib 1 = fastest: a syntax-tree pickle shrinks to about 1/6.5 even at level 1, and higher levels gain only about 10% — measured 2026-10-21).
COMPRESSION_LEVEL = 1


@dataclass(frozen=True)
class TreeTable:
    """Where the parts of a stored tree lie (the head of an entry, after the macro record). Each part is a separately compressed pickle in the data
    that follows the table, named by ``(start, length, nodes)`` — its first byte counted from the start of the data, its length in bytes, and the number of
    syntax nodes it holds (``ast.walk``, so a reader counts what it decoded without walking it).

    ``prelude`` is the part of the body's statements that are not a definition by themselves (with the module's ``type_ignores``); ``fragments`` are the
    definition statements of the body, one part each (``_definition_split``). ``names`` and ``roots`` list the module's roots in order (the cut of
    ``_definition_split``): a root's name, and where it is — the number of its fragment, or ``-1 - j`` for the ``j``-th root found inside the prelude.
    ``body`` puts the whole tree back: for each statement of the body, the number of its fragment, or ``-1 - i`` for the ``i``-th prelude statement."""

    names: tuple[str, ...]
    roots: tuple[int, ...]
    prelude: tuple[int, int, int]
    fragments: tuple[tuple[int, int, int], ...]
    body: tuple[int, ...]

    def nodes(self) -> int:
        """The number of syntax nodes of the whole tree (the module node itself not counted)."""
        return self.prelude[2] + sum(nodes for _, _, nodes in self.fragments)

    def size(self) -> int:
        """The number of data bytes the parts take (the data after the table is exactly this long)."""
        return max((start + length for start, length, _ in (self.prelude, *self.fragments)), default=0)


class TreeReads:
    """What this process read of the stored trees (``read_statistics``): per module whose entry was read, its table (or, for an entry of the previous
    format, the whole tree); each part decoded, counted per entry and part, so a part decoded twice shows; the syntax nodes those parts hold and the nodes
    of every tree whose entry was read; and the seconds spent reading entries and decoding parts."""

    def __init__(self) -> None:
        self._mut_modules: int = 0
        self._mut_read_whole: int = 0
        self._mut_decoded: Counter[tuple[str, int | str]] = Counter()
        self._mut_nodes_read: int = 0
        self._mut_nodes_total: int = 0
        self._mut_seconds: float = 0.0

    @property
    def modules(self) -> int:
        return self._mut_modules

    @property
    def read_whole(self) -> int:
        return self._mut_read_whole

    @property
    def decoded(self) -> Counter[tuple[str, int | str]]:
        return self._mut_decoded

    @property
    def nodes_read(self) -> int:
        return self._mut_nodes_read

    @property
    def nodes_total(self) -> int:
        return self._mut_nodes_total

    @property
    def seconds(self) -> float:
        return self._mut_seconds

    def record_entry(self, nodes: int) -> None:
        """Record reading one current-format entry's table."""
        self._mut_modules += 1
        self._mut_nodes_total += nodes

    def record_whole_entry(self, entry: str, nodes: int) -> None:
        """Record reading one previous-format entry whole."""
        self._mut_modules += 1
        self._mut_read_whole += 1
        self._mut_nodes_read += nodes
        self._mut_nodes_total += nodes
        self._mut_decoded[(entry, "whole")] += 1

    def record_decode(self, entry: str, part: int | str, nodes: int) -> None:
        """Record decoding one part of a current-format entry."""
        self._mut_decoded[(entry, part)] += 1
        self._mut_nodes_read += nodes

    def add_seconds(self, elapsed: float) -> None:
        """Accumulate time spent reading entries and decoding parts."""
        self._mut_seconds += elapsed

    def decodes(self) -> int:
        """How many parts were decoded (a part decoded twice counts twice)."""
        return sum(self._mut_decoded.values())

    def line(self) -> str:
        """The one line that names what was read."""
        return (
            f"doeff-hy: import trees read: {self._mut_modules} modules ({self._mut_read_whole} read whole: previous format), "
            f"{self._mut_nodes_read} of {self._mut_nodes_total} syntax nodes in {self.decodes()} parts "
            f"({len(self._mut_decoded)} distinct), {self._mut_seconds:.2f} s"
        )


_READS = TreeReads()


def read_statistics() -> TreeReads:
    """What this process read of the stored trees so far (the live record — the counts go on as more is read)."""
    return _READS


def _report_reads() -> None:
    """Name what this process read of the stored trees on stderr when it read any (the exit of the process)."""
    if _READS.modules:
        print(_READS.line(), file=sys.stderr, flush=True)


atexit.register(_report_reads)


@dataclass(frozen=True)
class ImportTree:
    """The tree expanded by import-time compilation and the record of the macros that expansion depended on (the same two as the analyzer's ``_Expanded``).
    The tree is held as its top-level definitions (``definitions``): an entry read from the store decodes a definition only when it is asked for."""

    definitions: Definitions
    macros: MacroRecord

    @property
    def tree(self) -> ast.Module:
        """The whole tree (every part of a stored entry decoded — each at most once)."""
        return self.definitions.whole()


class BrokenTreeError(Exception):
    """A part of a stored tree cannot be decoded (the entry is named and removed when this is raised — ``StoredDefinitions``)."""


@dataclass(frozen=True)
class _PreludeParts:
    """The decoded prelude statements, type ignores, and top-level definition roots found inside them."""

    statements: list[ast.stmt]
    type_ignores: list[ast.TypeIgnore]
    roots: tuple[ast.AST, ...]


class StoredDefinitions(Definitions):
    """The top-level definitions of a tree read from an entry of the store: the table and the compressed parts are read with the entry, and each part is
    decoded the first time it is asked for, once (the prelude with the first root found in it or with the whole tree). A part that cannot be decoded names
    the entry, removes it (``code_store.discard_entry`` — the import side writes it again when the analyzer asks) and raises :class:`BrokenTreeError`."""

    def __init__(self, entry: str, table: TreeTable, data: bytes) -> None:
        self._entry = entry
        self._table = table
        self._data = memoryview(data)
        self._fragments: dict[int, ast.stmt] = {}
        self._mut_prelude: _PreludeParts | None = None
        self._mut_whole: ast.Module | None = None

    @property
    def names(self) -> tuple[str, ...]:
        return self._table.names

    def root(self, number: int) -> ast.AST:
        where = self._table.roots[number]
        if where >= 0:
            return self._fragment(where)
        return self._prelude_parts().roots[-1 - where]

    def whole(self) -> ast.Module:
        if self._mut_whole is None:
            prelude = self._prelude_parts()
            body = [self._fragment(at) if at >= 0 else prelude.statements[-1 - at] for at in self._table.body]
            self._mut_whole = ast.Module(body=body, type_ignores=prelude.type_ignores)
        return self._mut_whole

    def _fragment(self, number: int) -> ast.stmt:
        found = self._fragments.get(number)
        if found is None:
            statement = self._decoded(number, self._table.fragments[number])
            if not isinstance(statement, ast.stmt) or not is_definition_statement(statement):
                self._broken(f"fragment {number} is {type(statement).__name__}, not a definition")
            found = statement
            self._fragments[number] = found
        return found

    def _prelude_parts(self) -> _PreludeParts:
        if self._mut_prelude is None:
            decoded = self._decoded("prelude", self._table.prelude)
            if not (isinstance(decoded, tuple) and len(decoded) == 2 and isinstance(decoded[0], list)):
                self._broken(f"the prelude is {type(decoded).__name__}, not the prelude's statements")
            statements, type_ignores = decoded
            self._mut_prelude = _PreludeParts(
                statements=statements,
                type_ignores=type_ignores,
                roots=tuple(top_level_definitions(statements)),
            )
        return self._mut_prelude

    def _decoded(self, part: int | str, place: tuple[int, int, int]) -> object:
        start, length, nodes = place
        began = time.perf_counter()
        try:
            value = pickle.loads(zlib.decompress(self._data[start : start + length]))
        except (pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError, ValueError, zlib.error) as error:
            self._broken(f"part {part}: {type(error).__name__}: {error}")
        finally:
            _READS.add_seconds(time.perf_counter() - began)
        _READS.record_decode(self._entry, part, nodes)
        return value

    def _broken(self, problem: str) -> NoReturn:
        code_store.discard_entry(self._entry, f"unreadable import tree: {problem}")
        raise BrokenTreeError(f"{self._entry}: {problem}")


def tree_store() -> str | None:
    """Directory of the bytecode store that holds trees (only when the environment variable points at a directory; unset, empty, or ``off`` gives None = do not store, do not read)."""
    return code_store.store_dir() if code_store.store_is_named() else None


def _key(module_name: str, source: str | bytes) -> str:
    """Directory of the trees of this source expanded as a module of this name -- the code key of the same source, as the import keys its code (a change in any of its parts misses)."""
    data = source if isinstance(source, bytes) else source.encode("utf-8")
    return hy_store_key(module_name, data)


@functools.cache
def _format_mark() -> str:
    """The format part of an entry's name: a digest of the tree tag and the record shape (``.<12 hex>``), so a change of either is another name that is not listed."""
    return _mark_of(TREE_TAG)


@functools.cache
def _previous_format_mark() -> str:
    """The format part of the name of an entry of the previous format (:data:`PREVIOUS_TREE_TAG`)."""
    return _mark_of(PREVIOUS_TREE_TAG)


def _mark_of(tag: str) -> str:
    return "." + code_store.content_key((tag, RECORD_TAG), b"")[:12]


def read_import_tree(module_name: str, source: str) -> ImportTree | None:
    """The tree and macro record that import-time compilation stored for this source (None if the store is not named or no entry can be used after checking against the current environment's macros).
    A hit entry has its timestamp set to now to mark it used (only when older than an hour — code_store.mark_used). Only the record and the table of where each definition lies
    are decoded here; a definition is decoded when it is asked for (``StoredDefinitions``).

    When no entry of this format can be used but one of the previous format (the whole tree in one pickle) can, that one is read whole, one line names it, and the tree is
    written again in this format (the import side's writer, :func:`add_import_tree`) — the next reader decodes only what it follows."""
    store = tree_store()
    if store is None:
        return None
    began = time.perf_counter()
    try:
        key = _key(module_name, source)
        for entry in code_store.tree_entries(store, key, _format_mark()):
            found = _read_entry(entry)
            if found is not None:
                code_store.mark_used(entry)
                return found
        for entry in code_store.tree_entries(store, key, _previous_format_mark()):
            previous = _read_previous_entry(entry)
            if previous is not None:
                code_store.mark_used(entry)
                print(
                    f"doeff-hy: the import tree of {module_name} is only in the previous format (no table of its definitions) — "
                    f"reading it whole from {entry} and writing it in the current format",
                    file=sys.stderr,
                    flush=True,
                )
                add_import_tree(module_name, source, previous.macros, previous.tree)
                return previous
        return None
    finally:
        _READS.add_seconds(time.perf_counter() - began)


class _BrokenEntryError(Exception):
    """An entry whose content is not of the shape this module writes."""


_UNREADABLE = (_BrokenEntryError, pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError, ValueError, zlib.error)


def _read_entry(entry: str) -> ImportTree | None:
    """The record, the table and the compressed parts of an entry (None for an entry whose record is not from the current environment's macros, or one that cannot be read).
    The macro record is at the start of the entry, so the rest of an entry whose record does not match is never read. An entry whose table is not of the shape written,
    or whose data is not as long as the table says (cut short), is broken: it is named in one line and removed (code_store.discard_entry — the import side writes it again
    when the analyzer asks); an entry that cannot be read for another reason is named and left."""
    try:
        with open(entry, "rb") as handle:
            macros = pickle.load(handle)
            if not isinstance(macros, MacroRecord):
                raise _BrokenEntryError(f"the head is {type(macros).__name__}, not a macro record")
            if not record_is_current_here(macros):
                return None
            table = pickle.load(handle)
            if not isinstance(table, TreeTable):
                raise _BrokenEntryError(f"the table is {type(table).__name__}, not a tree table")
            data = handle.read()
        if len(data) != table.size() or len(table.names) != len(table.roots):
            raise _BrokenEntryError(f"the data is {len(data)} bytes where the table names {table.size()}")
    except FileNotFoundError:
        return None  # removed by the sweep or a concurrent writer after the listing
    except OSError as error:
        print(f"doeff-hy: cannot read an import tree in the bytecode store ({error}) — not using {entry}", file=sys.stderr, flush=True)
        return None
    except _UNREADABLE as error:
        code_store.discard_entry(entry, f"unreadable import tree: {type(error).__name__}: {error}")
        return None
    _READS.record_entry(table.nodes())
    return ImportTree(definitions=StoredDefinitions(entry, table, data), macros=macros)


def _read_previous_entry(entry: str) -> ImportTree | None:
    """The tree and record of an entry of the previous format — the whole tree in one compressed pickle after the record (None when the record is not the
    current environment's, or the entry cannot be read; a broken one is named and removed, as :func:`_read_entry` does)."""
    try:
        with open(entry, "rb") as handle:
            macros = pickle.load(handle)
            if not isinstance(macros, MacroRecord):
                raise _BrokenEntryError(f"the head is {type(macros).__name__}, not a macro record")
            if not record_is_current_here(macros):
                return None
            tree = pickle.loads(zlib.decompress(handle.read()))
        if not isinstance(tree, ast.Module):
            raise _BrokenEntryError(f"the tree is {type(tree).__name__}, not a module")
    except FileNotFoundError:
        return None
    except OSError as error:
        print(f"doeff-hy: cannot read an import tree in the bytecode store ({error}) — not using {entry}", file=sys.stderr, flush=True)
        return None
    except _UNREADABLE as error:
        code_store.discard_entry(entry, f"unreadable import tree: {type(error).__name__}: {error}")
        return None
    nodes = _nodes(tree) - 1
    _READS.record_whole_entry(entry, nodes)
    return ImportTree(definitions=HeldDefinitions(tree), macros=macros)


def _nodes(node: ast.AST) -> int:
    """The number of syntax nodes under ``node`` and itself — what ``sum(1 for _ in ast.walk(node))`` counts, in one loop over the node's own fields (``ast.walk`` yields
    each node through two nested generators, ``iter_child_nodes`` and ``iter_fields``; this was most of what the import compile hook spent storing a tree)."""
    count = 0
    stack: list[ast.AST] = [node]
    while stack:
        current = stack.pop()
        count += 1
        for name in current._fields:
            child = getattr(current, name, None)
            if isinstance(child, ast.AST):
                stack.append(child)
            elif isinstance(child, list):
                stack.extend(item for item in child if isinstance(item, ast.AST))
    return count


@dataclass(frozen=True)
class StoredForm:
    """A tree's serialized ``TreeTable`` and compressed part bytes ready to write after the macro record."""

    table: TreeTable
    data: bytes


class PlacedRoot(NamedTuple):
    """A root of a module body and where it lies: the number of its fragment, or ``-1 - j`` for the ``j``-th root found inside the prelude."""

    root: ast.AST
    place: int


def _placed_roots(body: list[ast.stmt]) -> Iterator[PlacedRoot]:
    """Each root of a module body (``top_level_definitions`` over it) with where it lies. The roots are cut from each statement once, in body order (``top_level_definitions`` takes the
    statements one at a time, so this is the cut of the whole body, and the prelude's roots are the same ones in the same order — not walked a second time)."""
    fragments = 0
    in_prelude = 0
    for statement in body:
        if is_definition_statement(statement):
            yield PlacedRoot(statement, fragments)
            fragments += 1
            continue
        for root in top_level_definitions([statement]):
            yield PlacedRoot(root, -1 - in_prelude)
            in_prelude += 1


def stored_form(tree: ast.Module) -> StoredForm:
    """The table and the data of a tree in this format: the prelude and each definition statement of the body pickled and compressed on their own
    (``TreeTable``; the cut is ``_definition_split``'s)."""
    prelude: list[ast.stmt] = []
    fragments: list[ast.stmt] = []
    body: list[int] = []
    for statement in tree.body:
        if is_definition_statement(statement):
            body.append(len(fragments))
            fragments.append(statement)
        else:
            body.append(-1 - len(prelude))
            prelude.append(statement)
    placed = tuple(_placed_roots(tree.body))
    roots = tuple(found.root for found in placed)
    places = tuple(found.place for found in placed)
    parts: list[bytes] = []
    spans: list[tuple[int, int, int]] = []
    at = 0
    for value, nodes in [
        ((prelude, list(tree.type_ignores)), sum(_nodes(statement) for statement in prelude) + len(tree.type_ignores)),
        *((statement, _nodes(statement)) for statement in fragments),
    ]:
        part = zlib.compress(pickle.dumps(value, protocol=pickle.HIGHEST_PROTOCOL), COMPRESSION_LEVEL)
        parts.append(part)
        spans.append((at, len(part), nodes))
        at += len(part)
    table = TreeTable(
        names=tuple(definition_name(root) for root in roots),
        roots=places,
        prelude=spans[0],
        fragments=tuple(spans[1:]),
        body=tuple(body),
    )
    return StoredForm(table=table, data=b"".join(parts))


def add_import_tree(module_name: str, source: str | bytes, macros: MacroRecord, tree: object) -> None:
    """Store the tree expanded by import-time compilation together with the record of the macros used (do nothing if the store is not named, the tree is not a module, or writing fails —
    a failed write only costs the next analyzer one extra expansion. The reason for a failed write is not reported: the import hook runs at every Python startup in the venv).
    """
    store = tree_store()
    if store is None or not isinstance(tree, ast.Module):
        return
    try:
        stored = stored_form(tree)
        data = pickle.dumps(macros, protocol=pickle.HIGHEST_PROTOCOL) + pickle.dumps(stored.table, protocol=pickle.HIGHEST_PROTOCOL) + stored.data
    except (pickle.PicklingError, RecursionError):
        return
    code_store.add_tree(store, _key(module_name, source), record_fingerprint(macros), _format_mark(), data)


def import_tree_by_compiling(module_name: str, path: str, source: str) -> ImportTree | str:
    """Have the import side write the tree of this source (missing from the store) and read it back -- for doeff-effect-analyzer, which does not write trees here
    itself: the tree of a source whose code hit at import (nothing compiled, so nothing written) is otherwise never written again.

    The expansion is the one an import compile makes (Hy's ``_hy_source_to_code``: the same reader, ``hy_compile`` of the read forms in the module) inside the
    collecting context of the compile hook (``macro_recording``), and the tree and the record of the macros it used are stored as the hook stores them
    (:func:`add_import_tree`). The module is a fresh one that is not placed in ``sys.modules``: the process asking goes on reading the loaded module (its macro
    table, its functions), and a module imported for the first time while this compiles (a required macro module) must bind the loaded module, not a scratch.
    Placing a fresh module under the name for the compile (as ``source_to_code_as_import`` does) let such an import bind the scratch.

    Returns the tree, or the reason there is none -- no store is named, it is a type-checking expansion, the compile failed (the error), the macros it used are not
    this environment's, or the tree cannot be read back (not writable, or broken). The caller names the reason before expanding by itself."""
    store = tree_store()
    if store is None:
        return "no bytecode store is named (DOEFF_HY_CODE_STORE unset, empty or off)"
    from doeff_hy_bytecode_guard._expansion import TYPE_CHECK_EXPANSION

    if TYPE_CHECK_EXPANSION.get():
        return "a type-checking expansion leaves no import tree"
    import types

    import hy
    import hy.compiler
    from hy.errors import HyError  # not loaded at startup

    scratch = types.ModuleType(module_name)
    scratch.__file__ = path
    scratch.__package__ = module_name.rpartition(".")[0]
    try:
        with macro_recording(scratch) as recording:
            tree = hy.compiler.hy_compile(
                hy.read_many(source, filename=path, skip_shebang=True, reader=hy.HyReader()), scratch
            )
    except (HyError, SyntaxError, ImportError, OSError) as error:
        return f"the import compile failed: {type(error).__name__}: {error}"
    record = recording.record(source)
    if not record_is_current_here(record):
        return "the macros the import compile used are not this environment's"
    add_import_tree(module_name, source, record, tree)
    found = read_import_tree(module_name, source)
    if found is None:
        return f"the import compile left no readable tree in {store} (not writable, or the entry is broken)"
    return found
