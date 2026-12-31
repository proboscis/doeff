"""What the owner of a process kept running between uses may do with it.

What a process was started with (arguments, environment, directory) is fixed for its lifetime. The owner spells those conditions as one string, the launch
key, and keeps what it knows of the start as a ``Launch``. The next use asks with the key of the conditions it wants: a process is reused only when the two
keys are equal, and every other answer says why. The owner decides what goes into its key.
"""

from dataclasses import dataclass
from enum import StrEnum
from typing import Generic, Protocol, TypeVar, runtime_checkable

SpecT = TypeVar("SpecT")
SpecT_co = TypeVar("SpecT_co", covariant=True)


class _Launch:
    """What the owner of a process knows of its start."""

    @property
    def carried_key(self) -> str | None:
        """The key to pass on with the process, None when its next owner has to start a new one."""
        return None


@dataclass(frozen=True)
class NoLaunch(_Launch):
    """Nothing is running for this owner: not started yet, or handed over to another owner."""


@dataclass(frozen=True)
class KeyedLaunch(_Launch, Generic[SpecT_co]):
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

    @property
    def carried_key(self) -> str:
        """The key the process was started with."""
        return self.key


@dataclass(frozen=True)
class UnkeyedLaunch(_Launch):
    """A process taken over from an owner that did not pass on the key it was started with."""


@dataclass(frozen=True)
class SpentLaunch(_Launch):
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


@runtime_checkable
class DetachableProcess(RunningProcess, Protocol):
    """A process that goes on running after its owner let go of it."""

    def detach(self) -> None:
        """Let go of the process without ending it."""
        ...


@dataclass(frozen=True)
class HeldProcess:
    """What an owner sees of its process when it wants to let go of it.

    ``process`` is None when nothing runs. ``in_use`` says that a use is going on, or that somebody still waits for an answer of the process.
    """

    process: RunningProcess | None
    in_use: bool


class DetachObstacle(StrEnum):
    """Why an owner cannot let go of its process."""

    NOT_RUNNING = "not-running"
    OWN_CHILD = "own-child"
    IN_USE = "in-use"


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


def judge_detach(held: HeldProcess) -> DetachObstacle | None:
    """Tell what keeps an owner from letting go of its process, None when it can.

    When several obstacles hold, the answer names the one that waiting does not remove: a process that ended, then one that would end with its owner, then
    the use.
    """
    if held.process is None or not held.process.alive():
        return DetachObstacle.NOT_RUNNING
    if not isinstance(held.process, DetachableProcess):
        return DetachObstacle.OWN_CHILD
    if held.in_use:
        return DetachObstacle.IN_USE
    return None
