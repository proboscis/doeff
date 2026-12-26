"""The exclusive file lock keeps one contract on POSIX and on Windows. The same tests run on Linux with every test run and on macOS and Windows in the
core install check (tools/verify_core_install.py), each on the lock of its own OS.

Failure case: _os_file.hy imported fcntl at its top level, so on Windows every module that answers a file effect failed at import.
"""

from __future__ import annotations

import errno
import os
import subprocess
import sys
import threading
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import pytest
from doeff_core_effects import _file_lock

CONTENTS = b"owner" * 1000


@dataclass(frozen=True)
class Opens:
    """Two opens of one lock file."""

    path: Path
    first: int
    second: int


@pytest.fixture
def two_opens(tmp_path: Path) -> Iterator[Opens]:
    path = tmp_path / "lock"
    path.write_bytes(CONTENTS)
    opens = Opens(path, os.open(path, os.O_RDWR), os.open(path, os.O_RDWR))
    yield opens
    os.close(opens.first)
    os.close(opens.second)


def test_a_held_lock_refuses_another_open_and_a_released_one_is_taken(two_opens: Opens) -> None:
    first, second = two_opens.first, two_opens.second
    _file_lock.lock_exclusive(first)
    with pytest.raises(BlockingIOError):
        _file_lock.try_lock_exclusive(second)
    _file_lock.unlock(first)
    _file_lock.try_lock_exclusive(second)
    with pytest.raises(BlockingIOError):
        _file_lock.try_lock_exclusive(first)


def test_waiting_ends_when_the_holder_releases(two_opens: Opens) -> None:
    first, second = two_opens.first, two_opens.second
    _file_lock.lock_exclusive(first)
    waiter = threading.Thread(target=_file_lock.lock_exclusive, args=(second,), daemon=True)
    waiter.start()
    waiter.join(0.2)
    assert waiter.is_alive(), "the second open took a lock that was still held"
    _file_lock.unlock(first)
    waiter.join(10)
    assert not waiter.is_alive()
    with pytest.raises(BlockingIOError):
        _file_lock.try_lock_exclusive(first)


def test_the_contents_of_a_held_lock_file_are_readable_and_unchanged(two_opens: Opens) -> None:
    # Windows refuses to read a locked byte through another handle, so a lock on a byte of the contents would hide who holds the lock.
    _file_lock.lock_exclusive(two_opens.first)
    assert two_opens.path.read_bytes() == CONTENTS
    assert two_opens.path.stat().st_size == len(CONTENTS)


def test_a_closed_file_is_an_error_and_not_a_lock_held_by_another(two_opens: Opens) -> None:
    # Waiting for a file that can never be locked would wait forever.
    closed = os.open(two_opens.path, os.O_RDWR)
    os.close(closed)
    for take in (_file_lock.lock_exclusive, _file_lock.try_lock_exclusive):
        with pytest.raises(OSError, check=lambda error: error.errno == errno.EBADF):
            take(closed)


def test_the_lock_of_a_process_that_ended_is_free(two_opens: Opens) -> None:
    holder = "import os, sys; from doeff_core_effects import _file_lock; _file_lock.lock_exclusive(os.open(sys.argv[1], os.O_RDWR)); print('held', flush=True); sys.stdin.read()"
    with subprocess.Popen([sys.executable, "-c", holder, str(two_opens.path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        assert process.stdout is not None
        assert process.stdout.readline().strip() == b"held"
        with pytest.raises(BlockingIOError):
            _file_lock.try_lock_exclusive(two_opens.first)
        process.kill()
    _file_lock.lock_exclusive(two_opens.first)
