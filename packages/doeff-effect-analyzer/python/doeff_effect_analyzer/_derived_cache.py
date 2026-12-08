"""What the reader derives from an expanded Hy tree, kept on disk one top-level definition at a time.

The reader (``program_effects``) follows a few definitions of each module it reaches. What it derives from
a definition — the defs nested in it, their body nodes, body facts and dispatch reading — is most of what an
analysis pays once the tree is read (#1590), so it is kept on disk, one chunk per top-level definition
(``program_effects._Chunk``). This module keeps them: where they lie, how they are written, read and checked,
and when one is built. What a chunk holds is the reader's (``_ChunkReader``): this module imports no rule of
reading.

A chunk is built when the reader asks for a def under its top-level name (``_ChunkedTree.chunks_named``), not
when the module is reached: building every definition of every module reached was most of a cold
analysis (``_derived`` 46.0 s and 83.6 s of the two closure tests' cold runs,
while the analysis followed 50 % and 63 % of the chunks).

An entry is a directory per set of macros used (``_entry_name``) in the place of the source and the reader
(``_TreeKey``): ``index.pickle`` holds the record of the macros and the top-level index (``_TopLevelIndex``),
and ``<number>.pickle`` holds one chunk. Each file is written to a temporary file and renamed, so a reader
sees a file whole or not at all; two processes that build the same chunk write the same value from the same
inputs, so no lock is needed. An unreadable chunk file is built again on its own; an unreadable index is
the miss of the whole entry, which writes a new index and builds no chunk until one is asked for.
"""

import ast
import contextlib
import functools
import hashlib
import os
import pickle
import tempfile
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Protocol

from doeff_effect_analyzer import _env_places as env_places
from doeff_effect_analyzer._hy_expansion import (
    _entry_name,
    _Expanded,
    _expansion_key,
    _ExpansionKey,
    _type_check_expansion,
)

if TYPE_CHECKING:
    from doeff_hy_bytecode_guard._records import MacroRecord

# The shape of the key; a new shape names other entries, and the old ones are never read.
# v2: the tree is stored with what is derived from it alone. v3: cut into top-level
# definitions that are built only when followed (_ChunkedTree).
# v4: the body facts keep the names a destructuring binds (_Unpacked — #2674).
# v5: the key names the reader's source (_reader_digest), so a change of what is
# derived no longer waits for this tag to be bumped by hand (#2973 changed the shape
# of _BodyFacts.rewraps and kept v4 — the newer reader read v4 entries and raised).
# v6: the key names the source by its content and not by its path (_TreeKey — #3598).
# v7: the macro files are every one the expansion went through, not only the modules the
# source requires itself (_Expanded.macros — #3598).
# v8: the record names the macros the expansion used, each with the digest of its code's
# closure, not the files they lie in — a change of an unused macro of a file keeps the entry
# (_entry_name is the record's fingerprint).
# v9: the tree is also kept on its own under a key without the reader (hy_expansion),
# and this key names the expansion's code as well (_ExpansionKey.expander).
# v10: the reader's source is every Python file of this package, not this file alone (design
# blind A).
# v11: an entry is a directory — the top-level index, and each chunk in a file of its own, built
# when the reader first asks for it.
_TREE_KEY_FORMAT = "v11"

_INDEX = "index.pickle"

# What reading a file of an entry may raise when it is cut short, of another shape or of another version
# of a class (the file is then read as absent).
_UNREADABLE = (OSError, pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError, TypeError, ValueError)


@dataclass(frozen=True)
class _TreeKey:
    """What the place of what this reader derives from an expanded tree is a function of: what the
    tree is a function of (``_ExpansionKey`` — the source's content, never its path), and the
    reader's source, which builds the derived values (``_reader_digest`` — #2973). The macros used
    name the entry within the place (``_entry_name``), as in the expansion's place."""

    expansion: _ExpansionKey
    reader: str

    def place(self, directory: Path) -> Path:
        """The directory of this source's entries: the digest of every field, so any change misses."""
        text = "\n".join([_TREE_KEY_FORMAT, self.expansion.text(), self.reader])
        return directory / hashlib.sha256(text.encode("utf-8")).hexdigest()


def _hy_cache_dir() -> Path | None:
    """Where expanded trees and what is derived from them are kept (None = caching turned off, or
    the expansions now are for type checking — ``hy_expansion._type_check_expansion``)."""
    configured = env_places.tree_cache_setting()
    if configured == "off" or _type_check_expansion():
        return None
    if configured:
        return Path(configured)
    return env_places.cache_home() / "doeff-effect-analyzer" / "hy-trees"


def _tree_key(source: str, module_name: str) -> _TreeKey:
    """The key of the place of what this reader derives from the trees ``source`` expands to as
    ``module_name`` (see ``_TreeKey``)."""
    return _TreeKey(expansion=_expansion_key(source, module_name), reader=_reader_digest())


def _hy_cache_place(source: str, module_name: str) -> Path | None:
    """The directory of what this reader derived from these exact inputs (None = caching turned
    off); an entry in it is read only while the macros it was expanded with are unchanged."""
    directory = _hy_cache_dir()
    if directory is None:
        return None
    return _tree_key(source, module_name).place(directory)


@functools.cache
def _reader_digest() -> str:
    """The digest of the reader's source: every Python file of this package, each by its name and
    content. What is stored with a tree (the chunks — ``program_effects._derive_chunk``) is built by the
    reader's code, so an entry written by another version of it — another shape of a fact — is never read
    by this one; the tree itself is read again from the expansion's store (``hy_expansion``), which does
    not name it. The whole package and not one file alone, so that code the chunks are built with may
    move to another of its modules (a helper split into a module of its own and changed there read the
    older facts); that it stays in this package is kept by a test."""
    files = sorted(Path(__file__).parent.glob("*.py"))
    text = "\n".join(f"{file.name}={hashlib.sha256(file.read_bytes()).hexdigest()}" for file in files)
    return f"reader={hashlib.sha256(text.encode('utf-8')).hexdigest()}"


class _ChunkReader(Protocol):
    """What this cache asks of the reader: the top-level definitions of a tree and their names, the
    chunk of one of them, and how a chunk read back is put where the reader looks for what it derived."""

    chunk_type: type

    def roots(self, tree: ast.Module) -> Sequence[ast.AST]:
        """The top-level definitions of ``tree``, in the order the chunks are numbered."""
        ...

    def name_of(self, root: ast.AST) -> str:
        """The name a top-level definition is indexed under (the first part of a qualname path)."""
        ...

    def derive(self, root: ast.AST) -> Any:
        """The chunk of a top-level definition (raises ``RecursionError`` when it cannot be built)."""
        ...

    def adopt(self, chunk: Any) -> None:
        """Put what a chunk holds where the reader looks for what it derived."""
        ...

    def find(self, tree: "_ChunkedTree", function: Any) -> Any:
        """The def of ``function`` in ``tree``, chosen among ``tree.chunks_named``."""
        ...

    def observed(self) -> contextlib.AbstractContextManager[None]:
        """The context a miss is paid in (building a chunk is paid once per changed source or reader)."""
        ...


@dataclass(frozen=True)
class _TopLevelIndex:
    """The index of an entry: the chunks of each top-level name (a name defined twice has two, in the
    order of the tree), and how many chunks the tree has."""

    names: dict[str, tuple[int, ...]]
    count: int


def _top_level_index(reader: _ChunkReader, roots: Sequence[ast.AST]) -> _TopLevelIndex:
    names: dict[str, list[int]] = {}
    for number, root in enumerate(roots):
        names.setdefault(reader.name_of(root), []).append(number)
    return _TopLevelIndex(names={name: tuple(numbers) for name, numbers in names.items()}, count=len(roots))


class _ChunkedTree:
    """A module tree as the reader reads it through this cache: ``chunks_named`` hands it the chunks of a
    top-level name, each read from its file or — when the file is absent or unreadable — built from the
    whole tree and written; the whole tree is read only when a chunk is built or it is asked for
    (``module_ast``). ``find`` is the reader's (``program_effects`` chooses the def among the chunks)."""

    def __init__(
        self,
        reader: _ChunkReader,
        index: _TopLevelIndex,
        entry: Path,
        whole: Callable[[], ast.Module],
        *,
        tree: ast.Module | None = None,
        roots: Sequence[ast.AST] | None = None,
    ) -> None:
        self._reader = reader
        self._index = index
        self._entry = entry
        self._whole = whole
        self._loaded: dict[int, Any] = {}
        self._tree: ast.Module | None = tree
        self._mut_roots: Sequence[ast.AST] | None = roots

    def find(self, function: Any) -> Any:
        """The def of ``function`` (the reader chooses it among ``chunks_named``)."""
        return self._reader.find(self, function)

    @property
    def tree(self) -> ast.Module:
        """The whole tree, taken from the expansion's store the first time it is asked for (``module_ast``)."""
        if self._tree is None:
            self._tree = self._whole()  # noqa: DOEFF002 — field for the lazily read tree
        return self._tree

    def loaded(self) -> dict[int, Any]:
        """The chunks read or built so far, by their number in the tree (a copy)."""
        return dict(self._loaded)

    def chunks_named(self, name: str) -> list[Any] | None:
        """The chunks of the top-level definitions named ``name``, in the order of the tree (none when no
        top-level definition is); None when one of them cannot be built (the reader reads the whole tree)."""
        chunks = [self._chunk(number) for number in self._index.names.get(name, ())]
        return None if any(chunk is None for chunk in chunks) else chunks

    def _chunk(self, number: int) -> Any:
        loaded = self._loaded.get(number)
        if loaded is not None:
            return loaded
        chunk = _read_chunk(self._entry / f"{number}.pickle", self._reader.chunk_type)
        if chunk is None:
            # Building a chunk is paid once per changed source or reader, as an expansion is (the observed miss).
            with self._reader.observed():
                chunk = self._built(number)
            if chunk is None:
                return None
        self._reader.adopt(chunk)
        self._loaded[number] = chunk
        return chunk

    def _built(self, number: int) -> Any:
        """The chunk ``number`` built from the whole tree and written (None when the tree has not the
        top-level definitions the index names, or the chunk cannot be built)."""
        if self._mut_roots is None:
            self._mut_roots = tuple(self._reader.roots(self.tree))
        if len(self._mut_roots) != self._index.count:
            return None
        try:
            chunk = self._reader.derive(self._mut_roots[number])
        except RecursionError:
            return None
        _write_file(self._entry, f"{number}.pickle", lambda out: pickle.dump(chunk, out, protocol=pickle.HIGHEST_PROTOCOL))
        return chunk


def _find_cached_tree(
    place: Path,
    reader: _ChunkReader,
    whole: Callable[[], ast.Module],
) -> "_ChunkedTree | None":
    """The tree of the entry in ``place`` whose macros are this environment's (None when no
    entry is — the caller reads the tree and starts one). The entry written last is tried first: the
    others are of macros that changed since, and reading one only to find that costs a file read."""
    for entry in _entries_newest_first(place):
        index = _read_index(entry)
        if index is not None:
            return _ChunkedTree(reader, index, entry, whole)
    return None


def _entries_newest_first(place: Path) -> list[Path]:
    """The entries of ``place`` (directories holding an index), the one written last first (none when
    ``place`` is absent)."""
    try:
        with os.scandir(place) as listing:
            directories = [entry.name for entry in listing if entry.is_dir()]
    except OSError:  # absent
        return []
    found = []
    for name in directories:
        try:
            found.append(((place / name / _INDEX).stat().st_mtime_ns, name))
        except OSError:  # no index yet, or removed while it was listed
            continue
    return [place / name for _, name in sorted(found, reverse=True)]


def _read_index(entry: Path) -> _TopLevelIndex | None:
    """The entry's index when the macros it was expanded with are this environment's; None when
    they are not, or the index is absent or unreadable. The file starts with the record of those
    macros, so an index of other macros is not read past it."""
    from doeff_hy_bytecode_guard._loader_hooks import record_is_current_here
    from doeff_hy_bytecode_guard._records import MacroRecord

    try:
        with (entry / _INDEX).open("rb") as handle:
            macros = pickle.load(handle)
            if not isinstance(macros, MacroRecord) or not record_is_current_here(macros):
                return None
            index = pickle.load(handle)
    except _UNREADABLE:
        return None
    if not isinstance(index, _TopLevelIndex):
        return None
    return index


def _read_chunk(path: Path, chunk_type: type) -> Any:
    """The chunk of ``path`` (None when it is absent, unreadable or not a chunk)."""
    try:
        with path.open("rb") as handle:
            chunk = pickle.load(handle)
    except _UNREADABLE:
        return None
    return chunk if isinstance(chunk, chunk_type) else None


def _start_entry(
    place: Path,
    expanded: _Expanded,
    reader: _ChunkReader,
) -> "_ChunkedTree":
    """Write the index of the expanded tree as the entry of the macros the expansion used in ``place``,
    and return the tree to read from in this process: it holds the tree, and builds (and writes) a chunk
    when the reader asks for it."""
    roots = tuple(reader.roots(expanded.tree))
    index = _top_level_index(reader, roots)
    entry = place / _entry_name(expanded.macros).removesuffix(".pickle")
    _write_index(entry, expanded.macros, index)
    return _ChunkedTree(reader, index, entry, lambda: expanded.tree, tree=expanded.tree, roots=roots)


def _write_index(entry: Path, macros: "MacroRecord", index: _TopLevelIndex) -> None:
    """Write the record of the macros and the index as the entry's ``index.pickle``."""

    def write(out: Any) -> None:
        pickle.dump(macros, out, protocol=pickle.HIGHEST_PROTOCOL)
        pickle.dump(index, out, protocol=pickle.HIGHEST_PROTOCOL)

    _write_file(entry, _INDEX, write)


def _write_file(entry: Path, name: str, write: Callable[[Any], None]) -> None:
    """Write ``entry/name`` atomically (a temporary file renamed); a file that cannot be written only
    costs building it again."""
    temporary: str | None = None
    try:
        entry.mkdir(parents=True, exist_ok=True)
        handle, temporary = tempfile.mkstemp(dir=entry, suffix=".tmp")
        with os.fdopen(handle, "wb") as out:
            write(out)
        os.replace(temporary, entry / name)
        temporary = None
    except (OSError, pickle.PicklingError, RecursionError, TypeError, AttributeError):
        return
    finally:
        if temporary is not None:
            with contextlib.suppress(OSError):
                os.unlink(temporary)
