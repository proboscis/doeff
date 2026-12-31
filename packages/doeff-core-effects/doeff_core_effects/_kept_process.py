"""Whether a process kept running between uses can serve the next one, or has to be started again.

What a process was started with (arguments, environment, directory) is fixed for its lifetime. The owner spells those conditions as one string, the launch
key, and keeps what it knows of the start as a ``Launch``. The next use asks with the key of the conditions it wants: a process is reused only when the two
keys are equal, and every other answer says why. The owner decides what goes into its key.
"""

from dataclasses import dataclass
from typing import Generic, Protocol, TypeVar

SpecT = TypeVar("SpecT")
SpecT_co = TypeVar("SpecT_co", covariant=True)


@dataclass(frozen=True)
class NoLaunch:
    """Nothing is running for this owner: not started yet, or handed over to another owner."""


@dataclass(frozen=True)
class KeyedLaunch(Generic[SpecT_co]):
    """A process started with the conditions of ``key``.

    ``spec`` is the owner's own description of those conditions, for telling what differs. It is None for a process taken over from another owner, who
    passes on the key only.
    """

    key: str
    spec: SpecT_co | None = None

    def __post_init__(self) -> None:
        """Refuse an empty key, which would equal the empty key of any other process."""
        if not self.key:
            raise ValueError("a KeyedLaunch needs a key; a process without one is an UnkeyedLaunch")


@dataclass(frozen=True)
class UnkeyedLaunch:
    """A process taken over from an owner that did not pass on the key it was started with."""


@dataclass(frozen=True)
class SpentLaunch:
    """A process that must not serve another use although its key may still match. ``reason`` is one word for the log."""

    reason: str


Launch = NoLaunch | KeyedLaunch[SpecT] | UnkeyedLaunch | SpentLaunch


@dataclass(frozen=True)
class ReuseProcess:
    """The running process serves the next use. It cannot be built from two different keys."""

    launched_key: str
    asked_key: str

    def __post_init__(self) -> None:
        """Refuse a process without a key and a process started with other conditions."""
        if not self.launched_key or self.launched_key != self.asked_key:
            raise ValueError("a process is reused only under the key it was started with")


@dataclass(frozen=True)
class RestartProcess(Generic[SpecT_co]):
    """The next use needs a new process.

    ``reason`` is one word for the log. ``launched_with`` is the description of the running process when its key differs and its owner started it.
    """

    reason: str
    launched_with: SpecT_co | None = None


class RunningProcess(Protocol):
    """The part of a process that the judgment reads."""

    def alive(self) -> bool:
        """Tell whether the process still runs."""
        ...


class ProcessOwner(Protocol[SpecT_co]):
    """An owner that keeps at most one process."""

    @property
    def closed(self) -> bool:
        """Whether the owner stopped keeping its process."""
        ...

    @property
    def process(self) -> RunningProcess | None:
        """The process it keeps."""
        ...

    @property
    def launched(self) -> Launch[SpecT_co]:
        """How that process was started."""
        ...


def taken_over(key: str | None) -> KeyedLaunch[SpecT] | UnkeyedLaunch:
    """Return the launch of a process taken over with the key its previous owner passed on, if any."""
    return KeyedLaunch(key) if key else UnkeyedLaunch()


def carried_key(launch: Launch[object]) -> str | None:
    """Return the key to pass on with the process, or None when the next owner has to start a new one."""
    return launch.key if isinstance(launch, KeyedLaunch) else None


def judge_launch(launch: Launch[SpecT], asked_key: str) -> ReuseProcess | RestartProcess[SpecT]:
    """Decide from how the process was started alone, for an owner that has already seen that the process runs."""
    match launch:
        case NoLaunch():
            return RestartProcess("no-process")
        case SpentLaunch(reason):
            return RestartProcess(reason)
        case UnkeyedLaunch():
            return RestartProcess("launch-key-unknown")
        case KeyedLaunch(key, spec):
            if key == asked_key:
                return ReuseProcess(key, asked_key)
            return RestartProcess("launch-key-differs", spec)


def judge_reuse(owner: ProcessOwner[SpecT], asked_key: str) -> ReuseProcess | RestartProcess[SpecT]:
    """Decide whether the owner's process serves a use that asks for ``asked_key``."""
    if owner.closed:
        return RestartProcess("closed")
    if owner.process is None:
        return RestartProcess("no-process")
    if not owner.process.alive():
        return RestartProcess("process-exited")
    return judge_launch(owner.launched, asked_key)
