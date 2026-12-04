"""Marker for whether the current compile is the expansion used for type checking. This module is its only owner (doeff_hy._static_view sets it, and the wrapper's compile hook reads it).

The expansion used for type checking (doeff-hy-check, :func:`doeff_hy._static_view.static_view`) emits code that
cannot run: it omits the :pre isinstance checks and the runtime imports. If, during that expansion, a macro-dependency
record were attached to the module providing a macro that was first loaded by require, that code would be kept in the
.pyc and in the shared code store (``DOEFF_HY_CODE_STORE``) under the same key as the normal expansion, and a later
normal import would read it and fail with ``NameError: name '_doeff_do' is not defined`` (reproduced in milestone I, I-3, 2026-10-03).
The wrapper's compile hook attaches no record to a compile made while this marker is set. Code without a record does
not enter the store, and even if written to a .pyc, the next normal import compiles it again.

It is imported from the wrapper that is loaded at startup, so it imports only the standard library.
"""

from contextvars import ContextVar, Token

#: Whether we are in the middle of the type-checking expansion (default = normal expansion). It is a per-context value, so it does not affect imports in other threads of the same process.
TYPE_CHECK_EXPANSION: ContextVar[bool] = ContextVar("doeff_hy_static_view", default=False)


def import_expansion() -> Token[bool]:
    """Mark the start of a module load (get_code / exec_module of the import system): a module placed by import is code that runs, so its
    expansion is always the normal one, even when a macro of the type-checking expansion imports it while it expands (a macro that
    imports a Hy helper module at expansion time, such as a defsystem that reaches ``doeff_hy/_wire.hy``). Before, the marker leaked into
    that import: the helper compiled without the ``_doeff_do`` import and its body failed with ``NameError: name '_doeff_do' is not
    defined`` — only where no bytecode of the helper was there yet (a cold ``DOEFF_HY_CODE_STORE`` and .pyc), so a warm tree passed and a
    fresh one failed with the same commits. Returns the token for :func:`end_import_expansion`."""
    return TYPE_CHECK_EXPANSION.set(False)


def end_import_expansion(token: Token[bool]) -> None:
    """Put back the marker the matching :func:`import_expansion` replaced (also when the load raised)."""
    TYPE_CHECK_EXPANSION.reset(token)
