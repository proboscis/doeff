"""The exclusive file lock keeps one contract with fcntl (POSIX) and without it (Windows, whose msvcrt is imitated here).

Failure case: _os_file.hy imported fcntl at its top level, so on Windows every module that answers a file effect failed at import.
"""

from __future__ import annotations

import errno
import os
import sys
import threading
from dataclasses import dataclass, field
from pathlib import Path

import pytest
from doeff_core_effects import _file_lock


@dataclass
class ImitatedMsvcrt:
    """msvcrt.locking as Windows answers it: a byte locked through one handle refuses every other handle with EACCES, and so does releasing a byte not held."""

    LK_NBLCK: int = 2
    LK_UNLCK: int = 0
    held: dict[tuple[int, int], int] = field(default_factory=dict)

    def locking(self, fd: int, mode: int, count: int) -> None:
        assert count == 1
        byte = (os.fstat(fd).st_ino, os.lseek(fd, 0, os.SEEK_CUR))
        free = byte not in self.held if mode == self.LK_NBLCK else self.held.get(byte) == fd
        if not free:
            raise PermissionError(errno.EACCES, "Permission denied")
        if mode == self.LK_NBLCK:
            self.held[byte] = fd
        else:
            del self.held[byte]


@dataclass(frozen=True)
class Opens:
    """Two opens of one lock file."""

    first: int
    second: int


@pytest.fixture(params=["fcntl", "msvcrt"])
def two_opens(request: pytest.FixtureRequest, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Opens:
    """Two opens of one lock file, on the lock of this OS and on the imitated Windows one."""
    if request.param == "msvcrt":
        monkeypatch.setattr(_file_lock, "fcntl", None)
        monkeypatch.setitem(sys.modules, "msvcrt", ImitatedMsvcrt())
    path = tmp_path / "lock"
    path.write_text("owner", encoding="utf-8")
    opens = Opens(os.open(path, os.O_RDWR), os.open(path, os.O_RDWR))
    request.addfinalizer(lambda: [os.close(fd) for fd in (opens.first, opens.second)])
    return opens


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


def test_the_windows_lock_byte_is_outside_the_contents(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    # A locked byte cannot be read through another handle on Windows, so locking the first byte would hide the contents of the lock file.
    windows = ImitatedMsvcrt()
    monkeypatch.setattr(_file_lock, "fcntl", None)
    monkeypatch.setitem(sys.modules, "msvcrt", windows)
    path = tmp_path / "lock"
    path.write_bytes(b"x" * 4096)
    fd = os.open(path, os.O_RDWR)
    try:
        _file_lock.lock_exclusive(fd)
        assert [offset for _, offset in windows.held] == [_file_lock._WINDOWS_LOCK_BYTE]
        assert path.stat().st_size == 4096
    finally:
        os.close(fd)
