"""The file watch on the operating system's change notices: the effects of ``doeff_events._effects.files`` answered
by inotify through ``asyncinotify`` on Linux and by the ``watchfiles`` library elsewhere (FSEvents on macOS — #3977).

``os_file_watch_handler()`` needs the optional dependency ``doeff-events[files]``. The module itself imports without
it; the library is imported when a watch is started.

- ``WatchFiles`` answers once the operating system watches the directory; a change made after that is kept until the
  next wait takes it (none is lost between two waits).
- ``NextFileChanges`` is one ``Await`` (``await_handler`` outside, inside ``scheduled``) on the event loop. Changes
  reported within ``DEBOUNCE_MS`` of the first come as one answer, sorted by path, each path once.
- ``CloseFileWatch`` ends a wait in progress with no changes and gives up the operating system's watch.

A feed starts and stops the operating system's watch and brings its notices to the event loop, where all state lives:

- ``_InotifyFeed`` (Linux) reads one inotify descriptor for all watches when the kernel has something to read, so quiet
  watches cost nothing; the library's notifier wakes every ``STEP_MS`` for each (56 used 0.2-0.3 core of a turn-host).
  Two watches on one directory get one number from the kernel, so a number has several holders.
- ``_LibraryFeed`` (elsewhere) gives each watch one thread that waits in the library's notifier and alone closes it,
  after its last wait: without the GIL, a close that meets a wait makes the library's Rust code panic, which ended a
  whole process (2026-10-10). The thread is its own: the loop's default executor also does the loop's name lookups,
  and quiet watches held all its threads until new connections timed out (2026-10-12).
"""

import asyncio
import contextlib
import os
import sys
import threading
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, ClassVar, Final, final

from doeff_core_effects import Await

from doeff import K, Pass, Resume, do
from doeff import handler as _program_handler
from doeff_events._effects.files import (
    CloseFileWatch,
    FilesChanged,
    FileWatch,
    NextFileChanges,
    WatchFiles,
    WatchRefused,
)

if TYPE_CHECKING:
    from asyncinotify import Inotify, Watch

    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

# Changes within this many ms come as one answer; the library's notifier checks its stop flag every STEP_MS.
DEBOUNCE_MS: Final = 50
STEP_MS: Final = 50
MAX_UNREAD: Final = 10_000  # of a watch with more changed paths, the rest is told as the directory's own path
NOTIFIER_TIMEOUT_MS: Final = 5_000  # the library's limit for one wait; its thread then waits again
LIBRARY_POLL_DELAY_MS: Final = 300  # used only if the operating system gave no notices (it does on macOS)


class _Unread(asyncio.Queue["str | FilesChanged | BaseException"]):
    """The changed paths, or the end, of one watch that nobody has taken yet."""

    def _init(self, maxsize: int) -> None:
        """Keep the entries in a set."""
        self._queue: set[str | FilesChanged | BaseException] = set()

    def _put(self, item: str | FilesChanged | BaseException) -> None:
        """Keep the entry unless it is there."""
        self._queue.add(item)

    def _get(self) -> str | FilesChanged | BaseException:
        """Take any one entry."""
        return self._queue.pop()


@final
@dataclass(frozen=True, eq=False)
class _Watched:
    """One watch on a directory. Its entries are put and taken on the thread of ``loop`` only."""

    directory: str
    loop: asyncio.AbstractEventLoop
    unread: _Unread = field(default_factory=_Unread)

    def note(self, path: str) -> None:
        """Keep the changed path for the next wait (the directory's own path once ``MAX_UNREAD`` are kept)."""
        self.unread.put_nowait(path if self.unread.qsize() < MAX_UNREAD else self.directory)

    async def next_changes(self, settle_ms: int) -> FilesChanged:
        """Answer the paths changed until ``settle_ms`` after the first, or no changes once the watch was closed, or
        raise the error that ended the watch."""
        taken = [await self.unread.get()]
        try:
            await asyncio.sleep(settle_ms / 1000 if isinstance(taken[0], str) else 0)
        except asyncio.CancelledError:
            self.unread.put_nowait(taken[0])
            raise
        while not self.unread.empty():
            taken.append(self.unread.get_nowait())
        for end in taken:
            if not isinstance(end, str):
                self.unread.put_nowait(end)  # a later wait ends the same way
                if isinstance(end, BaseException):
                    raise end
                return end
        return FilesChanged(tuple(sorted(path for path in taken if isinstance(path, str))))


@final
@dataclass(eq=False)
class _InotifyFeed:
    """One inotify descriptor for all watches, open while there is a watch (module docstring)."""

    settle_ms: ClassVar[int] = DEBOUNCE_MS
    _mut_reading: "tuple[Inotify, asyncio.Task[None]] | None" = None
    _mut_watches: "dict[_Watched, Watch]" = field(default_factory=dict)
    _mut_holders: dict[int, set[_Watched]] = field(default_factory=dict)  # by the kernel's number of a watch

    def start(self, watched: _Watched) -> None:
        """Add the directory to the descriptor, which is open only while it has one."""
        from asyncinotify import Inotify, Mask

        # What says that an entry of the directory, or the directory itself, changed (reads and opens do not).
        changes = Mask.MODIFY | Mask.ATTRIB | Mask.CREATE | Mask.DELETE | Mask.MOVE | Mask.DELETE_SELF | Mask.MOVE_SELF
        if self._mut_reading is None:
            self._mut_reading = (inotify := Inotify(), asyncio.ensure_future(self._read(inotify)))
            # Not before the reader has ended: the event loop may still call it for this descriptor.
            self._mut_reading[1].add_done_callback(lambda _: inotify.close())
        try:
            watch = self._mut_reading[0].add_watch(watched.directory, changes | Mask.ONLYDIR)
            self._mut_watches[watched] = watch
            self._mut_holders.setdefault(watch.wd, set()).add(watched)
        finally:
            self._close_if_unused()

    def stop(self, watched: _Watched) -> None:
        """Give back to the kernel what only this watch held: its directory, with the last one the descriptor."""
        watch = self._mut_watches.pop(watched, None)
        if watch is not None and self._mut_reading is not None:
            self._mut_holders[watch.wd].remove(watched)
            if not self._mut_holders[watch.wd]:
                del self._mut_holders[watch.wd]
                with contextlib.suppress(OSError):  # the directory is gone, and the watch with it
                    self._mut_reading[0].rm_watch(watch)
            self._close_if_unused()

    def _close_if_unused(self) -> None:
        """End the reader, and with it the descriptor, when no watch is left."""
        if self._mut_reading is not None and not self._mut_watches:
            self._mut_reading[1].cancel()
            self._mut_reading = None

    async def _read(self, inotify: "Inotify") -> None:
        """Hand each notice to the watches that hold its number until reading fails, which ends every watch with it."""
        from asyncinotify import Mask

        try:
            async for event in inotify:
                if Mask.Q_OVERFLOW in event.mask:  # the kernel dropped notices: any entry may have changed
                    for watched in self._mut_watches:
                        watched.note(watched.directory)
                elif event.watch is not None:
                    for watched in self._mut_holders.get(event.watch.wd, ()):
                        watched.note(os.path.join(watched.directory, event.name or "").rstrip(os.sep))
        except Exception as error:
            for watched in tuple(self._mut_watches):
                watched.unread.put_nowait(error)
                self.stop(watched)


@final
@dataclass(eq=False)
class _LibraryFeed:
    """One thread per watch, waiting in the library's notifier (module docstring)."""

    settle_ms: ClassVar[int] = 0  # the library's notifier already waits DEBOUNCE_MS
    _mut_stops: dict[_Watched, threading.Event] = field(default_factory=dict)

    def start(self, watched: _Watched) -> None:
        """Start the library's notifier on the directory and the thread that waits in it."""
        from watchfiles._rust_notify import RustNotify

        notifier = RustNotify([watched.directory], False, False, LIBRARY_POLL_DELAY_MS, False, False)
        stop = self._mut_stops[watched] = threading.Event()

        def follow() -> None:
            """Wait again and again until the stop flag, then close the notifier."""
            # BaseException: the library's Rust panic is one, and the program would wait for ever if it only ended
            # the thread. RuntimeError: the loop is closed, nobody is left to tell.
            with contextlib.suppress(RuntimeError):
                try:
                    while (raw := notifier.watch(DEBOUNCE_MS, STEP_MS, NOTIFIER_TIMEOUT_MS, stop)) != "stop":
                        if isinstance(raw, set):
                            for _change, path in raw:
                                watched.loop.call_soon_threadsafe(watched.note, str(path))
                        elif raw != "timeout":
                            raise TypeError(f"unexpected answer from the file notifier: {raw!r}")
                except BaseException as error:
                    watched.loop.call_soon_threadsafe(watched.unread.put_nowait, error)
                finally:
                    notifier.close()

        threading.Thread(target=follow, name="doeff-file-watch", daemon=True).start()

    def stop(self, watched: _Watched) -> None:
        """Tell the thread to end after its current step."""
        self._mut_stops.pop(watched).set()


def _feed() -> _InotifyFeed | _LibraryFeed:
    """The feed of this operating system."""
    return _InotifyFeed() if sys.platform == "linux" else _LibraryFeed()


def os_file_watch_handler() -> "ProgramHandler":
    """Answer ``WatchFiles`` / ``NextFileChanges`` / ``CloseFileWatch`` from the operating system's change notices."""
    feed = _feed()
    watches: dict[FileWatch, _Watched] = {}

    async def start(directory: str) -> _Watched:
        """Start a watch on the event loop."""
        watched = _Watched(directory, asyncio.get_running_loop())
        feed.start(watched)
        return watched

    @do
    def handler(
        effect: WatchFiles | NextFileChanges | CloseFileWatch, k: K
    ) -> "EffectGenerator[object]":
        """Answer one file-watch operation."""
        answer: object = None
        match effect:
            case WatchFiles(directory=directory):
                if os.path.isdir(directory):
                    answer = FileWatch(directory)
                    watches[answer] = yield Await(start(directory))
                else:
                    answer = WatchRefused(f"{directory} is not a directory")
            case NextFileChanges(watch=watch):
                kept = watches.get(watch)
                answer = FilesChanged(()) if kept is None else (yield Await(kept.next_changes(feed.settle_ms)))
            case CloseFileWatch(watch=closing):
                kept = watches.pop(closing, None)
                if kept is not None:
                    with contextlib.suppress(RuntimeError):  # the loop is closed: nobody waits any more
                        kept.loop.call_soon_threadsafe(feed.stop, kept)
                        kept.loop.call_soon_threadsafe(kept.unread.put_nowait, FilesChanged(()))
            case _:
                yield Pass(effect, k)
                return None
        return (yield Resume(k, answer))

    return _program_handler(handler)
