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

Entry contents: the pickle of the macro record, followed by the pickle of the tree (``ast.Module``), compressed with zlib. A tree is several times the size of the code for the same source
(about 196 KB on average; the pickle is a highly repetitive syntax tree and compresses to about 1/6 to 1/7), so it is stored compressed to keep the store at the same order of size as the bytecode
(compression costs about 2 ms per module). The cap on the number of entries (``code_store.TREE_ENTRIES_PER_KEY``) and the worker's sweep that deletes entries unused for 7 days
follow the ``code_store`` conventions: every hit refreshes the entry's timestamp to now.

Do not mix this with the analyzer's own store (``expansions/``): its keys carry the digest of the analyzer's own source, and the analyzer is the sole owner of the trees it wrote. Here, this module is the sole owner
of what the Hy compile hook received. Expansion trees for type checking are not written
(the hook records nothing for ``TYPE_CHECK_EXPANSION``, so none arrive here either).

This is not a module imported by the wrapper that is loaded at startup (it is loaded only when a Hy source is hit).
"""

import ast
import functools
import pickle
import sys
import zlib
from dataclasses import dataclass

from doeff_hy_bytecode_guard import _code_store as code_store
from doeff_hy_bytecode_guard._loader_hooks import (
    hy_store_key,
    macro_recording,
    record_fingerprint,
    record_is_current_here,
)
from doeff_hy_bytecode_guard._records import RECORD_TAG, MacroRecord

#: Tag for the tree entry format (bump the trailing number when the format or location changes; old entries then stop being listed). 2 = the store lives inside the bytecode store and
#: trees are stored compressed (1 = the version stored uncompressed under the analyzer's store). 3 = the trees lie in the directory of the code key of the same source.
TREE_TAG = "doeff-hy/import-trees/3"

#: Compression level (zlib 1 = fastest: a syntax-tree pickle shrinks to about 1/6.5 even at level 1, and higher levels gain only about 10% — measured 2026-10-21).
COMPRESSION_LEVEL = 1


@dataclass(frozen=True)
class ImportTree:
    """The tree expanded by import-time compilation and the record of the macros that expansion depended on (the same two as the analyzer's ``_Expanded``)."""

    tree: ast.Module
    macros: MacroRecord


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
    return "." + code_store.content_key((TREE_TAG, RECORD_TAG), b"")[:12]


def read_import_tree(module_name: str, source: str) -> ImportTree | None:
    """The tree and macro record that import-time compilation stored for this source (None if the store is not named or no entry can be used after checking against the current environment's macros).
    A hit entry has its timestamp set to now to mark it used (only when older than an hour — code_store.mark_used)."""
    store = tree_store()
    if store is None:
        return None
    for entry in code_store.tree_entries(store, _key(module_name, source), _format_mark()):
        found = _read_entry(entry)
        if found is not None:
            code_store.mark_used(entry)
            return found
    return None


class _BrokenEntryError(Exception):
    """An entry whose content is not of the shape this module writes."""


def _read_entry(entry: str) -> ImportTree | None:
    """The tree and record of an entry (None for an entry whose record is not from the current environment's macros, or one that cannot be read). The macro record is at the start of the entry, so the tree of an entry whose record
    does not match is never read. A broken entry is named in one line and removed (code_store.discard_entry — the import side writes it again when the analyzer asks); an entry that
    cannot be read for another reason is named and left."""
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
        return None  # removed by the sweep or a concurrent writer after the listing
    except OSError as error:
        print(f"doeff-hy: cannot read an import tree in the bytecode store ({error}) — not using {entry}", file=sys.stderr, flush=True)
        return None
    except (_BrokenEntryError, pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError, zlib.error) as error:
        code_store.discard_entry(entry, f"unreadable import tree: {type(error).__name__}: {error}")
        return None
    return ImportTree(tree=tree, macros=macros)


def add_import_tree(module_name: str, source: str | bytes, macros: MacroRecord, tree: object) -> None:
    """Store the tree expanded by import-time compilation together with the record of the macros used (do nothing if the store is not named, the tree is not a module, or writing fails —
    a failed write only costs the next analyzer one extra expansion. The reason for a failed write is not reported: the import hook runs at every Python startup in the venv).
    """
    store = tree_store()
    if store is None or not isinstance(tree, ast.Module):
        return
    try:
        data = pickle.dumps(macros, protocol=pickle.HIGHEST_PROTOCOL) + zlib.compress(
            pickle.dumps(tree, protocol=pickle.HIGHEST_PROTOCOL), COMPRESSION_LEVEL
        )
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
