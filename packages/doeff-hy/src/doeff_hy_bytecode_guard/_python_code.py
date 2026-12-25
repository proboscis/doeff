"""Code of Python sources for a process that writes no bytecode (``PYTHONDONTWRITEBYTECODE``) while the store is named (``DOEFF_HY_CODE_STORE``).

Such a process already took its Hy code from the store (:mod:`doeff_hy_bytecode_guard._loader_hooks`), but compiled every Python source that has no .pyc, and pytest rewrote the
asserts of every plugin module, again in each process: the second collection of one test file took 1.66 times the CPU of a process that writes .pyc (2026-12-26).

Both are looked up here by the source content, in the one store (:mod:`doeff_hy_bytecode_guard._code_store`). Nothing is written next to the source, and the code of other contents is
never returned: the key is the sha256 of the bytes, not the file's time and size, which is all Python compares for a .pyc. So a tree made again at the same path, with every
file's time set to the time of its commit, cannot meet the code of the previous tree. That is also why the bytecode is not sent outside the tree with ``PYTHONPYCACHEPREFIX``.

It is loaded at startup, so imports are limited to light standard-library modules.
"""

import importlib.machinery
import importlib.util
import os
import sys
from _thread import get_ident
from collections.abc import Callable
from types import CodeType, ModuleType

from doeff_hy_bytecode_guard import _code_store as code_store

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


def is_looked_up(loader: importlib.machinery.SourceFileLoader, path: str) -> bool:
    """Whether the code of the Python source at path comes from :func:`python_code`. An existing .pyc is left to Python's own check (the standard library's). Only the standard
    loader class itself: a subclass may turn the same source into different code (instrumenting loaders override ``source_to_code``)."""
    return (
        _kept_instead_of_written()
        and type(loader) is importlib.machinery.SourceFileLoader
        and get_ident() not in _looking_up
        and not os.path.exists(importlib.util.cache_from_source(path))
    )


def python_code(loader: importlib.machinery.SourceFileLoader, fullname: str, path: str) -> CodeType:
    """The code of the Python source at path (:func:`_code_by_content`), with this thread marked as looking up until it returns."""
    thread = get_ident()
    _looking_up.add(thread)
    try:
        return _code_by_content(loader, fullname, path)
    finally:
        _looking_up.discard(thread)


def _code_by_content(loader: importlib.machinery.SourceFileLoader, fullname: str, path: str) -> CodeType:
    """The code of the Python source at path, from the store or compiled and added to it."""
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
    code = None if store is None else code_store.current_code(store, key, lambda _code: True)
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
