"""Exclusive lock on an opened file, the same on POSIX and on Windows (the file effects AcquireLock, TryLock and ReleaseLock in _os_file.hy call it).

POSIX locks the whole file with fcntl.flock. Windows has no fcntl; LockFileEx locks a range of bytes and stops other handles from reading that range, so there
the lock is one byte far past the end of any lock file, and the contents stay readable. In both, the kernel does the waiting, the lock belongs to the opened
file (a second open of the same path is refused even within one process), and the OS drops the lock when the holder ends.
"""

import ctypes
import errno
from dataclasses import dataclass
from functools import lru_cache
from types import ModuleType

# winbase.h and winerror.h
_LOCKFILE_FAIL_IMMEDIATELY = 0x1
_LOCKFILE_EXCLUSIVE_LOCK = 0x2
_ERROR_LOCK_VIOLATION = 33


def lock_exclusive(fd: int) -> None:
    """Take the exclusive lock of the opened file, waiting until no other holder has it, or raise OSError when the file cannot be locked."""
    _LOCK.wait(fd)


def try_lock_exclusive(fd: int) -> None:
    """Take the exclusive lock of the opened file without waiting, or raise BlockingIOError when another holder has it and OSError when the file cannot be locked."""
    _LOCK.take_now(fd)


def unlock(fd: int) -> None:
    """Release the exclusive lock of the opened file, or raise OSError when the OS refuses to release it."""
    _LOCK.release(fd)


@dataclass(frozen=True)
class _PosixLock:
    """The lock of an OS that has fcntl."""

    fcntl: ModuleType

    def wait(self, fd: int) -> None:
        """Take the flock of the opened file, waiting until no other holder has it, or raise OSError when the file cannot be locked."""
        self.fcntl.flock(fd, self.fcntl.LOCK_EX)

    def take_now(self, fd: int) -> None:
        """Take the flock of the opened file without waiting, or raise BlockingIOError when another holder has it and OSError when the file cannot be locked."""
        self.fcntl.flock(fd, self.fcntl.LOCK_EX | self.fcntl.LOCK_NB)

    def release(self, fd: int) -> None:
        """Release the flock of the opened file, or raise OSError when the OS refuses to release it."""
        self.fcntl.flock(fd, self.fcntl.LOCK_UN)


class _Overlapped(ctypes.Structure):
    """OVERLAPPED of minwinbase.h, which tells LockFileEx and UnlockFileEx where the locked range starts."""

    _fields_ = (
        ("Internal", ctypes.c_size_t),
        ("InternalHigh", ctypes.c_size_t),
        ("Offset", ctypes.c_uint32),
        ("OffsetHigh", ctypes.c_uint32),
        ("hEvent", ctypes.c_void_p),
    )


@dataclass(frozen=True)
class _WindowsLock:
    """The lock of Windows: one byte at the 2^62nd place of the file, which no lock file reaches."""

    offset_high: int = 0x40000000

    def wait(self, fd: int) -> None:
        """Lock the byte of the opened file, waiting in the kernel until no other holder has it, or raise OSError when the file cannot be locked."""
        if not _kernel32().LockFileEx(_handle(fd), _LOCKFILE_EXCLUSIVE_LOCK, 0, 1, 0, self._place()):
            raise ctypes.WinError(ctypes.get_last_error())

    def take_now(self, fd: int) -> None:
        """Lock the byte of the opened file without waiting, or raise BlockingIOError when another holder has it and OSError when the file cannot be locked."""
        if _kernel32().LockFileEx(_handle(fd), _LOCKFILE_EXCLUSIVE_LOCK | _LOCKFILE_FAIL_IMMEDIATELY, 0, 1, 0, self._place()):
            return
        code = ctypes.get_last_error()
        if code == _ERROR_LOCK_VIOLATION:
            raise BlockingIOError(errno.EWOULDBLOCK, "the file is locked by another holder")
        raise ctypes.WinError(code)

    def release(self, fd: int) -> None:
        """Unlock the byte of the opened file, or raise OSError when it is not locked."""
        if not _kernel32().UnlockFileEx(_handle(fd), 0, 1, 0, self._place()):
            raise ctypes.WinError(ctypes.get_last_error())

    def _place(self) -> object:
        """Return the pointer to a new OVERLAPPED that starts at the locked byte."""
        return ctypes.byref(_Overlapped(OffsetHigh=self.offset_high))


@lru_cache(maxsize=1)
def _kernel32() -> ctypes.CDLL:
    """Return kernel32 with the argument types of its two lock functions declared, or raise OSError when it cannot be loaded."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    word, place = ctypes.c_uint32, ctypes.POINTER(_Overlapped)
    kernel32.LockFileEx.argtypes = (ctypes.c_void_p, word, word, word, word, place)
    kernel32.UnlockFileEx.argtypes = (ctypes.c_void_p, word, word, word, place)
    return kernel32


def _handle(fd: int) -> int:
    """Return the Windows handle behind the opened file, or raise OSError when the descriptor is not open."""
    import msvcrt

    return msvcrt.get_osfhandle(fd)


def _lock_of_this_os() -> _PosixLock | _WindowsLock:
    """Return the lock of the OS this process runs on."""
    try:
        import fcntl
    except ImportError:
        return _WindowsLock()
    return _PosixLock(fcntl)


_LOCK = _lock_of_this_os()
