"""The Python entry of the process's deadline clock (src/deadline.rs): what the caller of ``_call_after`` sees.

The order of deadlines and the once-only hand-over are checked in Rust (the tests of src/deadline.rs). Checked here: the function is called on
a thread that is not the caller's, a cancelled one is not called, an error in one does not stop the later ones, and the child of a fork has a clock."""

import os
import sys
import threading

import pytest
from doeff_vm import doeff_vm as ext

pytestmark = pytest.mark.realtime

#: Longer than any wait a passing test makes, and a deadline no test reaches (seconds).
LIMIT = 10.0
FAR = 3600.0


def test_the_function_is_called_once_on_another_thread() -> None:
    called: list[int] = []
    done = threading.Event()

    def note() -> None:
        called.append(threading.get_ident())
        done.set()

    alarm = ext._call_after(0.01, note)
    assert done.wait(LIMIT)
    assert len(called) == 1
    assert called[0] != threading.get_ident()
    assert not alarm.cancel()


def test_a_cancelled_deadline_is_not_called() -> None:
    called: list[str] = []
    done = threading.Event()
    alarm = ext._call_after(0.05, lambda: called.append("cancelled"))
    assert alarm.cancel()
    assert not alarm.cancel()
    ext._call_after(0.1, done.set)
    assert done.wait(LIMIT)
    assert called == []


def test_an_error_is_reported_and_the_next_deadline_is_still_called(monkeypatch: pytest.MonkeyPatch) -> None:
    reported: list[BaseException | None] = []
    monkeypatch.setattr(sys, "unraisablehook", lambda seen: reported.append(seen.exc_value))
    done = threading.Event()

    def fail() -> None:
        raise LookupError("from the deadline")

    ext._call_after(0.0, fail)
    ext._call_after(0.02, done.set)
    assert done.wait(LIMIT)
    assert [str(error) for error in reported] == ["from the deadline"]


@pytest.mark.parametrize("seconds", [-1.0, float("nan"), float("inf")])
def test_seconds_that_cannot_be_waited_are_refused(seconds: float) -> None:
    with pytest.raises(ValueError, match="not a number of seconds"):
        ext._call_after(seconds, lambda: None)


@pytest.mark.skipif(not hasattr(os, "fork"), reason="os.fork")
@pytest.mark.filterwarnings("ignore::DeprecationWarning")
def test_the_child_of_a_fork_has_its_own_clock() -> None:
    ext._call_after(FAR, lambda: None).cancel()
    pid = os.fork()
    if pid == 0:
        done = threading.Event()
        ext._call_after(0.01, done.set)
        os._exit(0 if done.wait(LIMIT) else 1)
    assert os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]) == 0
