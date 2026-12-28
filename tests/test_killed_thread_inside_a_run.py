"""A process that has finished ends with code 0 while a daemon thread is still inside a doeff run.

Python up to 3.13 ends such a thread with pthread_exit when it asks for the GIL during finalization. The unwind reached the Rust frames of the VM,
and the process ended with SIGABRT after the program had done its work. The VM stops the thread where the unwind enters Rust
(packages/doeff-vm/src/python_call.rs). Python 3.14 stops the thread by itself, so there the scenes pass without the guard.
"""

import subprocess
import sys
from pathlib import Path

import pytest

CHILD = Path(__file__).with_name("killed_thread_child.py")


SCENES = ("body", "called", "except", "nested", "without_yield", "scheduled", "reused_threads", "thread_per_call")
# The exit waits up to 0.5 seconds for the threads of the two pools (doeff_core_effects._offloaded_call), so only a longer call is ended there.
LONG_SCENES = ("body", "reused_threads", "thread_per_call")


@pytest.mark.parametrize(("scene", "seconds"), [*((scene, "0.2") for scene in SCENES), *((scene, "2") for scene in LONG_SCENES)])
def test_the_process_ends_with_code_0(scene: str, seconds: str) -> None:
    ended = subprocess.run([sys.executable, str(CHILD), scene, seconds], capture_output=True, text=True, timeout=40, check=False)
    assert (ended.returncode, ended.stdout) == (0, "main ends\n"), ended.stderr
