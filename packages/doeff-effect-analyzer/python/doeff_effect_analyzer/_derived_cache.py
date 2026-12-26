"""What the reader derives from an expanded Hy tree, kept on disk one top-level definition at a time.

The reader (``program_effects``) follows a few definitions of each module it reaches. What it derives from
a definition — the defs nested in it, their body nodes, body facts and dispatch reading — is most of what an
analysis pays once the tree is read (#1590), so it is kept on disk, one chunk per top-level definition
(``chunk_build._Chunk``). This module keeps them: where they lie, how they are written, read and checked,
and when one is built. What a chunk holds is the reader's (``_ChunkReader``): this module imports no rule of
reading.

A chunk is built when the reader asks for a def under its top-level name (``_ChunkedTree.chunks_named``), not
when the module is reached: building every definition of every module reached was most of a cold
analysis (``_derived`` 46.0 s and 83.6 s of the two closure tests' cold runs,
while the analysis followed 50 % and 63 % of the chunks).

An entry is a directory per set of macros used (``_entry_name``) in the place of the source and the code
chunks are built with (``_TreeKey`` — ``_chunk_digest``): ``index.pickle`` holds the record of the macros and the top-level index (``_TopLevelIndex``),
and ``<number>.pickle`` holds one chunk. Each file is written to a temporary file and renamed, so a reader
sees a file whole or not at all; two processes that build the same chunk write the same value from the same
inputs, so no lock is needed. An unreadable chunk file is built again on its own; an unreadable index is
the miss of the whole entry, which writes a new index and builds no chunk until one is asked for.

The files are written on a thread of their own (``_Writes``): the reader goes on with the chunk it built
while it is pickled. Writing was a fifth of the cold overhead of a closure test (4.1 s of 19.8 s for the
patrol closure test: 5256 chunks and 591 indexes, mostly ``pickle.dump``), and nothing in this process
reads a file it wrote — it keeps the chunk it built. A chunk is never changed once built, so it pickles the
same on either thread. The analysis waits for the files still pending when it ends (``written`` — the result
cache's ``cached_result`` and the exit of the process), so the entry is on disk when an analysis returns.
When the thread cannot be started, a file is written on the reader's thread, as before, and that is named
once on stderr.
"""

import ast
import atexit
import contextlib
import functools
import hashlib
import importlib.util
import os
import pickle
import sys
import tempfile
import threading
from collections import Counter, deque
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal, Protocol, TypeVar

from doeff_effect_analyzer import _env_places as env_places
from doeff_effect_analyzer._hy_expansion import (
    _entry_name,
    _Expanded,
    _expansion_key,
    _ExpansionKey,
    _type_check_expansion,
)

if TYPE_CHECKING:
    from doeff_hy_bytecode_guard._definition_split import Definitions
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
# v12: the key names the code chunks are built with (_chunk_digest — chunk_build and what it imports),
# not every file of the package: a change of the reader that builds no chunk keeps them.
# v13: the top-level definitions (the chunks' numbers and names) are the cut of the import side
# (doeff_hy_bytecode_guard._definition_split — named in _chunk_digest), and a chunk is built from its
# definition alone, decoded from the import side's stored tree without the rest of the module.
_TREE_KEY_FORMAT = "v13"

_INDEX = "index.pickle"

# What reading a file of an entry may raise when it is cut short, of another shape or of another version
# of a class (the file is then read as absent).
_UNREADABLE = (OSError, pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError, TypeError, ValueError)


@dataclass(frozen=True)
class _TreeKey:
    """What the place of what this reader derives from an expanded tree is a function of: what the
    tree is a function of (``_ExpansionKey`` — the source's content, never its path), and the code
    that builds the chunks (``_chunk_digest`` — #2973). The macros used name the entry within the
    place (``_entry_name``), as in the expansion's place."""

    expansion: _ExpansionKey
    chunks: str

    def place(self, directory: Path) -> Path:
        """The directory of this source's entries: the digest of every field, so any change misses."""
        text = "\n".join([_TREE_KEY_FORMAT, self.expansion.text(), self.chunks])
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
    return _TreeKey(expansion=_expansion_key(source, module_name), chunks=_chunk_digest())


def _hy_cache_place(source: str, module_name: str) -> Path | None:
    """The directory of what this reader derived from these exact inputs (None = caching turned
    off); an entry in it is read only while the macros it was expanded with are unchanged."""
    directory = _hy_cache_dir()
    if directory is None:
        return None
    return _tree_key(source, module_name).place(directory)


# The module whose code builds the chunks (``chunk_build._derive_chunk``); the key names it and the modules it
# imports, found from its source.
_CHUNK_BUILDER = "_chunk_build"
# The module that cuts a tree into the top-level definitions the chunks are numbered by (the import side's —
# it stores its trees by the same cut); the key names its source too.
_DEFINITION_SPLIT = "doeff_hy_bytecode_guard._definition_split"


class ChunkDigestError(RuntimeError):
    """The closure of the code chunks are built with cannot be found: a file of it cannot be read or parsed,
    an import cannot be followed (a dynamic import, a relative import out of the package) or a module
    outside the package has no source file. Raised rather than keying the chunks on something narrower or
    wider: a key that misses a module of the closure would read chunks an older builder made."""


@dataclass(frozen=True)
class _ClosureFile:
    """One file of the closure of the chunk builder: a module of this package by its file name, or a
    module outside it (not of the standard library) by its module name — whose source is named but whose
    own imports are not followed."""

    name: str
    sha256: str


@functools.cache
def _chunk_digest() -> str:
    """The digest of the code chunks are built with: ``chunk_build`` and every module of this package it
    imports, at its top or inside a function, absolutely or relatively — followed — and each module
    outside the package and the standard library one of them imports (by its source, not followed further).
    Each file by its name and content, never its path, so another checkout of the same version reads the
    same chunks. The source of the cut the chunks are numbered by (``_DEFINITION_SPLIT``) is named too.
    Raises ``ChunkDigestError`` when the closure cannot be found."""
    files = (
        *_builder_closure(Path(__file__).parent, __name__.rpartition(".")[0], _CHUNK_BUILDER),
        _ClosureFile(name=f"{_DEFINITION_SPLIT}@outside", sha256=hashlib.sha256(_outside_source(_DEFINITION_SPLIT)).hexdigest()),
    )
    text = "\n".join(f"{file.name}={file.sha256}" for file in files)
    return f"chunks={hashlib.sha256(text.encode('utf-8')).hexdigest()}"


def _builder_closure(package_dir: Path, package: str, start: str) -> tuple[_ClosureFile, ...]:
    """The files of ``start`` (a module of ``package``, whose files lie in ``package_dir``) and of what it
    imports, sorted by name (``_chunk_digest``). The package is named by the module, not by the directory:
    a copy of the package elsewhere is the same package."""
    found: dict[str, _ClosureFile] = {}
    outside: set[str] = set()
    pending = [start]
    while pending:
        module = pending.pop()
        name = f"{module}.py"
        if name in found:
            continue
        source = _read_source(package_dir / name)
        found[name] = _ClosureFile(name=name, sha256=hashlib.sha256(source).hexdigest())
        for found_import in _imports_of(source, name, package):
            imported = found_import.module
            match found_import.kind:
                case "module":
                    pending.append(imported)
                case "member":  # ``from package import x``: the module ``x``, or a name of ``__init__``
                    pending.append(imported if (package_dir / f"{imported}.py").is_file() else "__init__")
                case "outside":
                    outside.add(imported)
    for external in sorted(outside):
        found[f"{external}@outside"] = _ClosureFile(
            name=f"{external}@outside", sha256=hashlib.sha256(_outside_source(external)).hexdigest()
        )
    return tuple(found[name] for name in sorted(found))


def _read_source(path: Path) -> bytes:
    try:
        return path.read_bytes()
    except OSError as error:
        raise ChunkDigestError(f"the chunk builder's closure cannot read {path}: {error}") from error


_ImportKind = Literal["module", "member", "outside", "stdlib"]


@dataclass(frozen=True)
class _Import:
    """How one module a source imports is followed (``_imports_of``)."""

    kind: _ImportKind
    module: str


def _imports_of(source: bytes, name: str, package: str) -> list[_Import]:
    """What the module ``name`` of ``package`` imports, anywhere in its source (at its top or inside a
    function): kind ``module`` for a module of the package, ``member`` for a name imported from the package
    itself (``from package import x`` / ``from . import x`` — the module ``x`` when it is one, else a name of
    ``__init__``), ``outside`` for a module outside the package and the standard library. A dynamic import or a relative import out of the package cannot be followed and raises."""
    try:
        tree = ast.parse(source, filename=name)
    except (SyntaxError, ValueError) as error:
        raise ChunkDigestError(f"the chunk builder's closure cannot parse {name}: {error}") from error
    found: list[_Import] = []
    for node in ast.walk(tree):
        match node:
            case ast.Import(names=aliases):
                found.extend(_classified(alias.name, package) for alias in aliases)
            case ast.ImportFrom(level=0, module=module, names=aliases) if module == package:
                found.extend(_Import("member", alias.name) for alias in aliases)
            case ast.ImportFrom(level=0, module=str(module)):
                found.append(_classified(module, package))
            case ast.ImportFrom(level=1, module=None, names=aliases):
                found.extend(_Import("member", alias.name) for alias in aliases)
            case ast.ImportFrom(level=1, module=str(module)):
                found.append(_Import("module", module.split(".")[0]))
            case ast.ImportFrom():
                raise ChunkDigestError(f"{name}:{node.lineno}: a relative import out of the package cannot be followed")
            case ast.Name(id="__import__") | ast.Attribute(attr="import_module"):
                raise ChunkDigestError(f"{name}:{node.lineno}: a dynamic import cannot be followed")
            case _:
                pass
    return [imported for imported in found if imported.kind != "stdlib"]


def _classified(module: str, package: str) -> _Import:
    """How an absolute import of ``module`` is followed: a module of ``package`` by its name in the package,
    a module outside it by its name, the standard library not at all (the key does not name it)."""
    top, _, rest = module.partition(".")
    if top == package:
        return _Import("module", rest.split(".")[0] if rest else "__init__")
    if top in sys.stdlib_module_names or top == "__future__":
        return _Import("stdlib", module)
    return _Import("outside", module)


def _outside_source(module: str) -> bytes:
    """The source of ``module``, a module outside the package the chunk builder imports."""
    try:
        spec = importlib.util.find_spec(module)
    except (ImportError, ValueError) as error:
        raise ChunkDigestError(f"the chunk builder imports {module}, which cannot be found: {error}") from error
    if spec is None or spec.origin is None or not spec.has_location:
        raise ChunkDigestError(f"the chunk builder imports {module}, which has no source file")
    return _read_source(Path(spec.origin))


class _ChunkReader(Protocol):
    """What this cache asks of the reader: the chunk of a top-level definition, and how a chunk read back
    is put where the reader looks for what it derived. The top-level definitions themselves — which they
    are, their order (the chunks' numbers) and their names — are the cut of
    ``doeff_hy_bytecode_guard._definition_split``, the one the import side stores its trees by."""

    chunk_type: type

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


def _top_level_index(definitions: Sequence[str]) -> _TopLevelIndex:
    """The index of a tree whose top-level definitions are named ``definitions``, in order
    (``Definitions.names``)."""
    names: dict[str, list[int]] = {}
    for number, name in enumerate(definitions):
        names.setdefault(name, []).append(number)
    return _TopLevelIndex(names={name: tuple(numbers) for name, numbers in names.items()}, count=len(definitions))


class _ChunkedTree:
    """A module tree as the reader reads it through this cache: ``chunks_named`` hands it the chunks of a
    top-level name, each read from its file or — when the file is absent or unreadable — built from that
    definition alone and written. The tree's definitions (``Definitions``) are asked for only when a chunk
    is built or the whole tree is asked for (``module_ast``); a tree the import side stored decodes only
    the definitions asked for, so a cold analysis decodes the definitions it follows and not the rest of the
    module. ``find`` is the reader's (``program_effects`` chooses the def among the chunks)."""

    def __init__(
        self,
        reader: _ChunkReader,
        index: _TopLevelIndex,
        entry: Path,
        definitions: "Callable[[], Definitions]",
        *,
        held: "Definitions | None" = None,
    ) -> None:
        self._reader = reader
        self._index = index
        self._entry = entry
        self._read_definitions = definitions
        self._loaded: dict[int, Any] = {}
        self._definitions: Definitions | None = held

    def find(self, function: Any) -> Any:
        """The def of ``function`` (the reader chooses it among ``chunks_named``)."""
        return self._reader.find(self, function)

    @property
    def tree(self) -> ast.Module:
        """The whole tree (``module_ast``): every definition of it decoded, each once, with the ones read
        for chunks so far."""
        return self._asking(lambda definitions: definitions.whole())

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
        """The chunk ``number`` built from that top-level definition and written (None when the tree has
        not the top-level definitions the index names, or the chunk cannot be built)."""
        root = self._asking(lambda definitions: definitions.root(number) if len(definitions.names) == self._index.count else None)
        if root is None:
            return None
        try:
            chunk = self._reader.derive(root)
        except RecursionError:
            return None
        _write_later(self._entry, f"{number}.pickle", lambda out: pickle.dump(chunk, out, protocol=pickle.HIGHEST_PROTOCOL))
        return chunk

    def _asking(self, ask: "Callable[[Definitions], _Asked]") -> "_Asked":
        """``ask`` of the tree's definitions, read the first time. A stored tree found broken while a part of
        it is decoded is named and removed by its reader (``BrokenTreeError``); the definitions are then read
        once again — the import side writes the tree again, or the source is expanded here."""
        from doeff_hy_bytecode_guard._expansion_trees import BrokenTreeError

        if self._definitions is None:
            self._definitions = self._read_definitions()  # noqa: DOEFF002 — field for the lazily read definitions
        try:
            return ask(self._definitions)
        except BrokenTreeError:
            self._definitions = self._read_definitions()  # noqa: DOEFF002 — read again after a broken part
            return ask(self._definitions)


_Asked = TypeVar("_Asked")


def _find_cached_tree(
    place: Path,
    reader: _ChunkReader,
    definitions: "Callable[[], Definitions]",
) -> "_ChunkedTree | None":
    """The tree of the entry in ``place`` whose macros are this environment's (None when no
    entry is — the caller reads the tree and starts one). The entry written last is tried first: the
    others are of macros that changed since, and reading one only to find that costs a file read. The files
    this process has still to write into ``place`` are written first, so a source read again in the same
    process finds the entry it started."""
    _WRITES.wait_for(place)
    for entry in _entries_newest_first(place):
        index = _read_index(entry)
        if index is not None:
            return _ChunkedTree(reader, index, entry, definitions)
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
    definitions: "Callable[[], Definitions]",
) -> "_ChunkedTree":
    """Write the index of the expanded tree as the entry of the macros the expansion used in ``place``,
    and return the tree to read from in this process: it holds the expansion's definitions (a tree the
    import side stored is not decoded for the index — its table names the definitions), and builds (and
    writes) a chunk when the reader asks for it. ``definitions`` reads them again when a stored part is
    found broken."""
    index = _top_level_index(expanded.definitions.names)
    entry = place / _entry_name(expanded.macros).removesuffix(".pickle")
    _write_index(entry, expanded.macros, index)
    return _ChunkedTree(reader, index, entry, definitions, held=expanded.definitions)


def _write_index(entry: Path, macros: "MacroRecord", index: _TopLevelIndex) -> None:
    """Write the record of the macros and the index as the entry's ``index.pickle``."""

    def write(out: Any) -> None:
        pickle.dump(macros, out, protocol=pickle.HIGHEST_PROTOCOL)
        pickle.dump(index, out, protocol=pickle.HIGHEST_PROTOCOL)

    _write_later(entry, _INDEX, write)


_Write = tuple[Path, str, Callable[[Any], None]]


class _Writes:
    """The files of entries this process has still to write, written in order on a thread of its own (see
    the module's doc). ``submit`` returns at once; ``wait`` returns when every file submitted before it is
    written or given up (``_write_file`` gives up a file it cannot write, as before), ``wait_for`` when every
    one of a place is."""

    def __init__(self) -> None:
        self._mut_lock = threading.Condition()
        self._mut_queue: deque[_Write] = deque()
        self._mut_unfinished = 0
        self._mut_places: Counter[Path] = Counter()
        self._mut_thread: threading.Thread | None = None
        self._mut_cannot_start: str | None = None

    def reset(self) -> None:
        """Forget the thread and every file submitted (a forked child: the thread is not in it, and the files
        are its parent's to write)."""
        self._mut_lock = threading.Condition()
        self._mut_queue = deque()
        self._mut_unfinished = 0
        self._mut_places = Counter()
        self._mut_thread = None
        self._mut_cannot_start = None

    def submit(self, entry: Path, name: str, write: Callable[[Any], None]) -> None:
        """Write ``entry/name`` on the writing thread; on the caller's when that thread cannot be started."""
        with self._mut_lock:
            if self._started():
                self._mut_queue.append((entry, name, write))
                self._mut_unfinished += 1
                self._mut_places[entry.parent] += 1
                self._mut_lock.notify_all()
                return
        _write_file(entry, name, write)

    def pending(self) -> int:
        """How many submitted files are not written yet."""
        with self._mut_lock:
            return self._mut_unfinished

    def wait(self) -> None:
        """Return when every file submitted so far is written (or given up)."""
        with self._mut_lock:
            while self._mut_unfinished:
                self._mut_lock.wait()

    def wait_for(self, place: Path) -> None:
        """Return when every file submitted so far into an entry of ``place`` is written (or given up)."""
        with self._mut_lock:
            while self._mut_places[place]:
                self._mut_lock.wait()

    def _started(self) -> bool:
        """Whether the writing thread runs — started now when it is not yet (held under the lock)."""
        if self._mut_thread is not None:
            return True
        if self._mut_cannot_start is not None:
            return False
        thread = threading.Thread(target=self._run, name="doeff-effect-analyzer-cache-writes", daemon=True)
        try:
            thread.start()
        except RuntimeError as error:  # the interpreter is shutting down, or no thread can be made
            self._mut_cannot_start = str(error)
            print(
                "doeff-effect-analyzer: cannot start the thread that writes the derived-value cache "
                f"({error}) — writing its files on the reading thread",
                file=sys.stderr,
                flush=True,
            )
            return False
        self._mut_thread = thread
        return True

    def _run(self) -> None:
        while True:
            with self._mut_lock:
                while not self._mut_queue:
                    self._mut_lock.wait()
                entry, name, write = self._mut_queue.popleft()
            try:
                _write_file(entry, name, write)
            except Exception as error:  # a file not written only costs building it again; the thread goes on
                print(
                    f"doeff-effect-analyzer: cannot write {entry / name} of the derived-value cache "
                    f"({type(error).__name__}: {error}) — it is built again when next asked for",
                    file=sys.stderr,
                    flush=True,
                )
            finally:
                with self._mut_lock:
                    self._mut_unfinished -= 1
                    self._mut_places[entry.parent] -= 1
                    if not self._mut_places[entry.parent]:
                        del self._mut_places[entry.parent]
                    self._mut_lock.notify_all()


_WRITES = _Writes()


if hasattr(os, "register_at_fork"):  # absent on Windows, which has no fork
    os.register_at_fork(after_in_child=_WRITES.reset)


def _write_later(entry: Path, name: str, write: Callable[[Any], None]) -> None:
    """Write ``entry/name`` on the writing thread (``_Writes``)."""
    _WRITES.submit(entry, name, write)


def written() -> None:
    """Wait until every file of an entry this process submitted is written (the end of an analysis, and the
    exit of the process)."""
    _WRITES.wait()


def writes_pending() -> int:
    """How many files of entries this process submitted are not written yet."""
    return _WRITES.pending()


atexit.register(_WRITES.wait)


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
