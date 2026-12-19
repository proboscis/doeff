"""World phase marks for the step budget.

A simulated world (doeff-cluster's ``sim-main``) marks four events of its life: it ``begun``, it is
``up`` (every declared job started and the world settled), it began ``stopping`` and it ``ended``.
While a phase log is open (``open_phase_log`` — the pytest step-budget plugin opens one for the call
of each test it judges in steps), each mark is recorded with the doeff-vm step total of the process
at that moment, so the plugin can judge only the steps a world takes while it runs, and report the
steps of its start-up and shut-down apart. The world's own events cut the phases, not the clock.

With no log open (production, tests without the plugin) a mark records nothing and reads no count.

While the steps are also counted by handler (``count_steps_by_handler(True)`` — the plugin's ``--doeff-handler-steps`` flag),
each mark also records the process's steps by the handler whose body ran them, read at the same moment as the total, so the
plugin can say which handlers took a world's running steps. Turned off (the default), a mark reads the total only.
"""

from dataclasses import dataclass
from types import ModuleType
from typing import Literal

WorldPhase = Literal["begun", "up", "stopping", "ended"]


@dataclass(frozen=True)
class PhaseMark:
    """One world event with the process's doeff-vm step total and its steps by handler when it happened.

    The steps by handler are read only while the VM counts them (``count_steps_by_handler``); empty otherwise."""

    phase: WorldPhase
    steps: int
    # The process's running total of steps by the handler whose body ran them ("(program)" = in no handler's body), read with
    # ``steps`` — only while ``count_steps_by_handler`` is on; empty otherwise.
    handler_steps: tuple[tuple[str, int], ...] = ()


# The one phase log of the process, like the scheduler's armed step budget. None (the default)
# means a mark records nothing.
_open_log: tuple[PhaseMark, ...] | None = None


def _vm() -> ModuleType:
    """The doeff-vm extension whose counts and switches the marks read (imported on first use, not at module import)."""
    from doeff._vm import native

    return native


def _read_vm_steps() -> int:
    """The doeff-vm steps taken so far by the whole process (a running total)."""
    steps, _handler_calls = _vm()._vm_work_counts()
    return steps


def count_steps_by_handler(on: bool) -> None:
    """Switch the VM's per-handler step counts on or off.

    While on, the VM counts every step by the handler whose body runs it, and each mark reads that breakdown (the marks read
    the VM's switch itself, so there is one switch).
    """
    _vm()._set_handler_step_counts(on)


def read_handler_steps() -> tuple[tuple[str, int], ...]:
    """The process's running total of steps by the handler whose body ran them (only steps taken while the counts were on)."""
    return tuple(_vm()._vm_handler_step_counts())


def open_phase_log() -> None:
    """Start recording world marks (a log already open is dropped: one test call at a time)."""
    global _open_log  # noqa: PLW0603 - one log per process, written by every world of the call
    _open_log = ()


def close_phase_log() -> tuple[PhaseMark, ...]:
    """Stop recording and return the marks recorded since ``open_phase_log``, in order."""
    global _open_log  # noqa: PLW0603 - one log per process, written by every world of the call
    marks = _open_log or ()
    _open_log = None
    return marks


def mark_world_phase(phase: WorldPhase) -> None:
    """Record that a world reached ``phase``, with the step total and the steps by handler now (nothing when no log is open).

    The steps by handler are read only while the VM counts them (empty otherwise)."""
    global _open_log  # noqa: PLW0603 - one log per process, written by every world of the call
    if _open_log is not None:
        steps = _read_vm_steps()
        handler_steps = read_handler_steps() if _vm()._handler_step_counts_enabled() else ()
        _open_log = (*_open_log, PhaseMark(phase, steps, handler_steps))
