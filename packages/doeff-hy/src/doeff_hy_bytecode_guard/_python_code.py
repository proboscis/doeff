"""Code of Python sources for a process that writes no bytecode (``PYTHONDONTWRITEBYTECODE``, or ``DOEFF_HY_TREE_BYTECODE=off``) while the store is named (``DOEFF_HY_CODE_STORE``).

Such a process already took its Hy code from the store (:mod:`doeff_hy_bytecode_guard._loader_hooks`), but compiled every Python source that has no .pyc, and pytest rewrote the
asserts of every plugin module, again in each process: the second collection of one test file took 1.66 times the CPU of a process that writes .pyc (2026-12-26).

Both are looked up here by the source content, in the one store (:mod:`doeff_hy_bytecode_guard._code_store`). Nothing is written next to the source, and the code of other contents is
never returned: the key is the sha256 of the bytes, not the file's time and size, which is all Python compares for a .pyc. So a tree made again at the same path, with every
file's time set to the time of its commit, cannot meet the code of the previous tree. That is also why the bytecode is not sent outside the tree with ``PYTHONPYCACHEPREFIX``.

It is loaded at startup, so imports are limited to light standard-library modules.
"""

import importlib._bootstrap_external as bootstrap_external
import importlib.machinery
import importlib.util
import os
import sys
from _thread import get_ident
from collections.abc import Callable
from types import CodeType, ModuleType

from doeff_hy_bytecode_guard import _code_store as code_store

#: ``off`` = a Python with this guard and a named store writes no .pyc. Unlike ``PYTHONDONTWRITEBYTECODE`` in the environment, it leaves alone every Python that cannot take its code from
#: the store (no guard, an earlier guard, no named store): those would compile their libraries again in each process.
TREE_BYTECODE_ENV = "DOEFF_HY_TREE_BYTECODE"

#: The pytest module that rewrites asserts, the function in it that rewrites one file, and the setting that changes what it writes.
REWRITER_MODULE = "_pytest.assertion.rewrite"
_REWRITE_FUNCTION = "_rewrite_test"
_REWRITE_SETTING = "enable_assertion_pass_hook"

#: Tag of the key of rewritten code (bump the number when the fields of the key change).
_REWRITTEN_TAG = "doeff-hy/pytest-rewrite/1"

#: Threads that are looking code up: the store loads hashlib, marshal and tempfile on first use, and those loads must not wait for themselves.
_looking_up: set[int] = set()


def _kept_instead_of_written() -> bool:
    """Whether this process writes no bytecode and names the store — the same condition as adding Hy code (an unnamed default store is not filled)."""
    return sys.dont_write_bytecode and code_store.store_is_named()


def obey_tree_setting() -> None:
    """Stop this process writing bytecode (``sys.dont_write_bytecode``) when :data:`TREE_BYTECODE_ENV` is ``off`` and a store is named. Called once, when the package loads."""
    if code_store.store_is_named() and os.environ.get(TREE_BYTECODE_ENV, "").strip() == "off":
        sys.dont_write_bytecode = True


def install() -> None:
    """Put the lookup in place on ``SourceFileLoader`` (Python sources) and, once it is loaded, on pytest's rewriter. Called once, when the package loads. A process that writes
    bytecode, or names no store, is left as it is: its loader is not touched."""
    if not _kept_instead_of_written():
        return
    loader = importlib.machinery.SourceFileLoader
    loader.get_code = _looking_get_code(loader.get_code)
    loader.exec_module = _noticing_exec_module(loader.exec_module)


# Leave the return types to inference from the inner functions: they are put back into the entries with the same shape.
def _looking_get_code(previous: Callable[[importlib.machinery.SourceFileLoader, str], CodeType | None]):
    """The load entry, taking the code of a Python source from the store when :func:`is_looked_up` says so."""

    def get_code(self: importlib.machinery.SourceFileLoader, fullname: str) -> CodeType | None:
        path = self.get_filename(fullname)
        return python_code(self, fullname, path) if is_looked_up(self, path) else previous(self, fullname)

    return get_code


def _noticing_exec_module(previous: Callable[[importlib.machinery.SourceFileLoader, ModuleType], None]):
    """The module-body entry, handing pytest's rewriter to :func:`keep_rewritten_code` right after its body ran."""

    def exec_module(self: importlib.machinery.SourceFileLoader, module: ModuleType) -> None:
        previous(self, module)
        if module.__name__ == REWRITER_MODULE:
            keep_rewritten_code(module)

    return exec_module


def is_looked_up(loader: importlib.machinery.SourceFileLoader, path: str) -> bool:
    """Whether the code of the Python source at path comes from :func:`python_code`. A .pyc that Python takes (the standard library's) is left to it. Only the standard
    loader class itself: a subclass may turn the same source into different code (instrumenting loaders override ``source_to_code``)."""
    return (
        _kept_instead_of_written()
        and not path.endswith(code_store.HY_SOURCE_SUFFIXES)
        and type(loader) is importlib.machinery.SourceFileLoader
        and get_ident() not in _looking_up
        and not _python_takes_pyc(path)
    )


def _python_takes_pyc(path: str) -> bool:
    """Whether Python would run the .pyc next to the source at path instead of compiling, by the import system's own check of its header (a hash-based one is left to Python). A .pyc
    left behind by an earlier version of the source is not taken, and this process does not rewrite it: without the store the source would be compiled in every process."""
    try:
        with open(importlib.util.cache_from_source(path), "rb", buffering=0) as pyc:
            header = pyc.read(16)
        if not bootstrap_external._classify_pyc(header, path, {}):
            source = os.stat(path)
            bootstrap_external._validate_timestamp_pyc(header, int(source.st_mtime), source.st_size, path, {})
    except (OSError, EOFError, ImportError):
        return False
    return True


class _LookingUp:
    """Marks this thread as looking code up while its body runs (:data:`_looking_up`)."""

    def __enter__(self) -> None:
        """Mark this thread."""
        _looking_up.add(get_ident())

    def __exit__(self, *_exc_info: object) -> None:
        """Take this thread's mark off."""
        _looking_up.discard(get_ident())


def python_code(loader: importlib.machinery.SourceFileLoader, fullname: str, path: str) -> CodeType:
    """The code of the Python source at path, from the store or compiled and added to it."""
    with _LookingUp():
        source = loader.get_data(path)
        key = code_store.code_key(path, source, fullname, "", sys.implementation.cache_tag or "", sys.flags.optimize)
        return _stored(key, path) or _added(key, loader.source_to_code(source, path))


def keep_rewritten_code(rewriter: ModuleType) -> None:
    """Make pytest's rewriter (the loaded module :data:`REWRITER_MODULE`) take rewritten code from the store. pytest keeps it only in a .pyc next to the source. A pytest whose
    rewriter has no function of that name is left as it is (it rewrites in each process, as before)."""
    rewrite = vars(rewriter).get(_REWRITE_FUNCTION)
    if rewrite is not None:
        setattr(rewriter, _REWRITE_FUNCTION, _keeping_rewrite(rewrite))


# Leave the types of pytest's own values (its Config, the function's shape) to inference: pytest is not a dependency of this package.
def _keeping_rewrite(rewrite: Callable[..., tuple[object, CodeType]]):
    """pytest's function that rewrites one file, looking the result up in the store first. It answers a pair: what the .pyc header records of the source (its stat or its hash,
    by the pytest version) and the code. pytest reads the first only to write the .pyc, which this process does not write, so it is None for code from the store."""

    def rewrite_test(fn, config):
        if not _kept_instead_of_written():
            return rewrite(fn, config)
        import pytest  # loaded: its rewriter is running

        path, before = str(fn), os.stat(fn)
        variant = (_REWRITTEN_TAG, pytest.__version__, sys.implementation.cache_tag or "", str(sys.flags.optimize), str(config.getini(_REWRITE_SETTING)))
        key = code_store.content_key(variant, fn.read_bytes())
        stored = _stored(key, path)
        if stored is not None:
            return None, stored
        recorded, code = rewrite(fn, config)
        # The rewriter reads the file itself: code of a file changed since the read above does not belong under its key.
        return recorded, _added(key, code) if _same_file_state(before, os.stat(fn)) else code

    return rewrite_test


def _same_file_state(before: os.stat_result, after: os.stat_result) -> bool:
    """Whether a file has the time, size and inode it had before, that is, it was not changed between two reads."""
    return before.st_mtime_ns == after.st_mtime_ns and before.st_size == after.st_size and before.st_ino == after.st_ino


def _stored(key: str, path: str) -> CodeType | None:
    """The code under key, naming path as its file (None when the store has none)."""
    store = code_store.store_dir()
    code = None if store is None else code_store.python_code(store, key)
    if code is not None:
        import _imp  # the same entry as the standard _compile_bytecode

        _imp._fix_co_filename(code, path)
    return code


def _added(key: str, code: CodeType) -> CodeType:
    """code, after adding it to the store under key. A store that cannot be written changes nothing for the caller (as for Hy code: it exists only for speed)."""
    store = code_store.store_dir()
    if store is not None:
        code_store.add_code(store, key, code)
    return code
