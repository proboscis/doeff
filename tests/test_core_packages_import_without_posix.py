"""Every module of the packages that a source install builds or loads can be imported on an OS without POSIX-only modules and functions.

Windows has no fork and no fcntl. A module that used them unconditionally at its top level (os.register_at_fork in doeff_hy_bytecode_guard and in
doeff_core_effects, import fcntl in the stub builder) broke every source install on Windows, and only the Windows CI job could see it. These tests import
the modules on any OS with those names taken away, so the daily test run names the module and the line.
"""

from __future__ import annotations

import subprocess
import sys

import pytest

# The import packages: the core four's own code, and doeff-hy, whose code runs in the build of doeff-core-effects.
PACKAGES = ("doeff", "doeff_vm", "doeff_core_effects", "doeff_hy_bytecode_guard", "doeff_hy")

# Runs in a child process: load the standard library that itself adapts to the OS, take the POSIX-only names away, then import every module of the package.
# A module that the interpreter loaded at startup (doeff-hy's .pth loads doeff_hy_bytecode_guard) ran with those names present, so it is run again.
# A module whose optional dependency is not installed is not this test's concern, so only failures that name a removed module or function are reported.
CHILD = """
import asyncio, concurrent.futures.process, importlib, logging.handlers, multiprocessing.util, os, pkgutil, shutil, subprocess, sys, tempfile, traceback
MODULES = ("fcntl", "grp", "pwd", "resource", "termios", "tty", "pty", "syslog")
FUNCTIONS = ("fork", "forkpty", "register_at_fork", "getuid", "geteuid", "getgid", "getpgid", "killpg", "setsid", "mkfifo", "sched_getaffinity", "uname")
loaded_at_startup = {name for name in sys.modules if name.split(".")[0] == sys.argv[1]}
for name in MODULES:
    sys.modules[name] = None
for name in FUNCTIONS:
    if hasattr(os, name):
        delattr(os, name)
def removed(error):
    while error is not None:
        if isinstance(error, ImportError) and error.name in MODULES: return True
        if isinstance(error, AttributeError) and error.obj is os and error.name in FUNCTIONS: return True
        error = error.__cause__ or error.__context__
    return False
count, broken = 0, []
def load(name):
    global count
    try:
        module = importlib.import_module(name)
        if name in loaded_at_startup:
            importlib.reload(module)
        count += 1
    except (Exception, SystemExit) as error:
        if removed(error):
            broken.append(f"{name}: {''.join(traceback.format_exception(error)[-3:])}")
package = sys.argv[1]
load(package)
if package in sys.modules:
    for found in pkgutil.walk_packages(sys.modules[package].__path__, package + ".", onerror=lambda name: None):
        if not found.name.endswith("__main__"):
            load(found.name)
print(f"imported {count}")
print("\\n".join(broken))
sys.exit(1 if broken or not count else 0)
"""


@pytest.mark.parametrize("package", PACKAGES)
def test_every_module_imports_without_posix_only_names(package: str) -> None:
    done = subprocess.run([sys.executable, "-c", CHILD, package], capture_output=True, text=True, check=False, timeout=300)
    assert done.returncode == 0, done.stdout + done.stderr[-2000:]
