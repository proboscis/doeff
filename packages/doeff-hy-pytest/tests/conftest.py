"""Fixtures for every test of doeff-hy-pytest."""

from __future__ import annotations

from collections.abc import Iterator

import pytest

from doeff._vm import native


@pytest.fixture(autouse=True)
def _compiled_module_restored() -> Iterator[None]:
    """Put back every name of the compiled VM module that a test replaced.

    The projects these tests run in-process replace the VM's counters from their own conftest, on the
    module the whole process shares. Left in place, a counter that stands still makes every later step
    budget of the process inert: a spin that never ends is no longer stopped.
    """
    before = dict(vars(native))
    yield
    for name, value in before.items():
        if getattr(native, name) is not value:
            setattr(native, name, value)
