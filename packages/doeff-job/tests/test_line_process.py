"""`doeff_job.LineProcess` as Python uses it: what the callbacks are given and what a failing one does.

The life of the child itself is tested in Rust (src/line_child/tests.rs).
"""

import queue
import signal
import sys

import pytest

import doeff_job

ENV = {"PATH": "/usr/bin:/bin", "PYTHONDONTWRITEBYTECODE": "1"}
WAIT = 20
ECHO = "import sys\nfor line in sys.stdin:\n    sys.stdout.write(line)\n    sys.stdout.flush()\n"


def start(script, on_line=None, **options):
    told = queue.Queue()
    process = doeff_job.LineProcess(
        [sys.executable, "-u", "-c", script],
        "/",
        ENV,
        on_line or (lambda line: told.put(line)),
        lambda code, tail: told.put((code, tail)),
        lambda: None,
        name="test",
        **options,
    )
    return process, told


def test_lines_go_both_ways_and_the_end_is_told_once():
    process, told = start(ECHO)
    process.send('{"text": "é"}')
    assert told.get(timeout=WAIT) == '{"text": "é"}\n'
    assert process.alive() and process.exit_code() is None and not process.exit_told()
    assert f"wchan=[{process.pid}:" in doeff_job.process_waits(process.pid)
    process.retire()
    assert told.get(timeout=WAIT) == (0, "")
    assert not process.alive() and process.exit_told() and told.empty()
    assert "unreadable" in doeff_job.process_waits(process.pid)


def test_a_line_over_the_cap_is_a_cut_line_here_and_from_another_process():
    process, told = start("print('A' * 5000); print('B' * 99)", line_cap=100, kept_head=10)
    cut = told.get(timeout=WAIT)
    assert isinstance(cut, doeff_job.CutLine)
    assert (cut.head, cut.size) == ("A" * 10, 5001)
    assert cut == doeff_job.capped_line("A" * 5000 + "\n", cap=100, kept_head=10)
    assert told.get(timeout=WAIT) == "B" * 99 + "\n" == doeff_job.capped_line("B" * 99 + "\n", cap=100)
    assert process.cut_lines == 1


def test_a_line_is_whole_up_to_64_mib_unless_the_caller_says_otherwise():
    assert doeff_job.LINE_CAP_BYTES == 64 * 1024 * 1024


@pytest.mark.filterwarnings("ignore::pytest.PytestUnraisableExceptionWarning")
def test_a_callback_that_raises_takes_the_child_down_and_the_end_says_why():
    def refuse(line):
        raise KeyError("no such event")

    process, told = start("print('x')\n" + ECHO, on_line=refuse)
    code, tail = told.get(timeout=WAIT)
    assert code == 0
    assert "stdout reader failed" in tail and "no such event" in tail
    assert process.retire_finished()


def test_what_cannot_be_started_raises():
    for argv, cwd, missing in ((["/no/such/program"], "/", "/no/such/program"), ([sys.executable], "/no/such/dir", "/no/such/dir")):
        with pytest.raises(FileNotFoundError, match=missing):
            doeff_job.LineProcess(argv, cwd, ENV, print, print, print, name="test")
    with pytest.raises(ValueError, match="line_cap"):
        start(ECHO, line_cap=0)
    with pytest.raises(ValueError, match="grace_seconds"):
        start(ECHO, grace_seconds=-1.0)


def test_a_child_that_does_not_read_is_not_fed_without_end():
    process, told = start("import time; time.sleep(60)", grace_seconds=0.1)
    large = "x" * (40 * 1024 * 1024)
    process.send(large)  # the writer takes it and blocks on the full pipe
    with pytest.raises(BufferError, match="not reading its stdin"):
        for _ in range(3):
            process.send(large)
    process.retire()
    code, _ = told.get(timeout=WAIT)
    assert code == -signal.SIGTERM
