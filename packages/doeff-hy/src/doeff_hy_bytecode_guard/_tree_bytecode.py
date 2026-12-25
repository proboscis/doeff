"""The setting that stops a Python with this guard writing .pyc next to the sources (``DOEFF_HY_TREE_BYTECODE=off``).

``PYTHONDONTWRITEBYTECODE`` in an environment shared by many Pythons also reaches those that cannot take their code from the store (no guard, an earlier guard, no named store):
they would compile their libraries again in each process. This setting is read by the guard itself, and only with a named store, so it leaves those alone.

It is loaded at startup, so imports are limited to light standard-library modules.
"""

import os
import sys

#: The environment variable; ``off`` = write no .pyc. Any other value changes nothing.
TREE_BYTECODE_ENV = "DOEFF_HY_TREE_BYTECODE"


def obey() -> None:
    """Stop this process writing bytecode (``sys.dont_write_bytecode``) when :data:`TREE_BYTECODE_ENV` is ``off`` and a store is named. Called once, when the package loads."""
    if os.environ.get(TREE_BYTECODE_ENV, "").strip() != "off":
        return
    from doeff_hy_bytecode_guard import _code_store as code_store  # only when the setting is there

    if code_store.store_is_named():
        sys.dont_write_bytecode = True
