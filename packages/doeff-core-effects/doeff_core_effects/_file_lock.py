"""Exclusive lock on an opened file, the same on POSIX and on Windows (the file effects AcquireLock, TryLock and ReleaseLock in _os_file.hy call it).

POSIX uses fcntl.flock on the whole file. Windows has no fcntl, and its byte-range lock (msvcrt.locking) also stops other handles from reading the locked
bytes, so there the lock is one byte far past the end of any lock file, and the contents stay readable. In both, the lock belongs to the opened file: a second
open of the same path is refused even within one process, and the OS drops the lock when the holder ends.
"""

import importlib
import os
import time

try:
    import fcntl
except ImportError:  # Windows
    fcntl = None

#: The byte that stands for the whole file on Windows (the largest offset msvcrt.locking takes).
_WINDOWS_LOCK_BYTE = 0x7FFFFFFE
#: Seconds between tries while waiting on Windows, whose own waiting call gives up after ten tries.
_WINDOWS_RETRY_SECONDS = 0.05


def lock_exclusive(fd: int) -> None:
    """Take the exclusive lock of the opened file, waiting until no other holder has it, or raise OSError when the file cannot be locked."""
    if fcntl is not None:
        fcntl.flock(fd, fcntl.LOCK_EX)
    else:
        _windows_wait_for_lock(fd)


def try_lock_exclusive(fd: int) -> None:
    """Take the exclusive lock of the opened file without waiting, or raise BlockingIOError when another holder has it and OSError when the file cannot be locked."""
    if fcntl is not None:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return
    try:
        _windows_lock(fd, "LK_NBLCK")
    except PermissionError as error:
        raise BlockingIOError(error.errno, "the file is locked by another holder") from error


def unlock(fd: int) -> None:
    """Release the exclusive lock of the opened file, or raise OSError when it is not held."""
    if fcntl is not None:
        fcntl.flock(fd, fcntl.LOCK_UN)
        return
    _windows_lock(fd, "LK_UNLCK")


def _windows_wait_for_lock(fd: int) -> None:
    """Retry the Windows lock of the opened file until no other holder has it, or raise OSError when the file cannot be locked."""
    while True:
        try:
            return _windows_lock(fd, "LK_NBLCK")
        except PermissionError:
            time.sleep(_WINDOWS_RETRY_SECONDS)


def _windows_lock(fd: int, mode: str) -> None:
    """Apply one msvcrt.locking mode to the lock byte of the opened file, or raise PermissionError when another holder has the byte."""
    msvcrt = importlib.import_module("msvcrt")
    os.lseek(fd, _WINDOWS_LOCK_BYTE, os.SEEK_SET)
    msvcrt.locking(fd, getattr(msvcrt, mode), 1)
