"""A doeff process that imports httpx does not load the httpx command line client (rich, pygments, click).

httpx/__init__ imports httpx._main whenever click, rich and pygments are installed; doeff_core_effects marks
httpx._main as unimportable before any handler imports httpx. The check runs in a fresh interpreter, because pytest
itself loads pygments.

Failure case: removing the sys.modules entry from doeff_core_effects/__init__.py loads rich, click and pygments here.
"""

import json
import subprocess
import sys

import pytest

PROBE = """
import json, sys
import doeff_core_effects
import httpx
from doeff_core_effects import _http_handlers_impl
cli = sorted({name.split(".")[0] for name in sys.modules} & {"rich", "click", "pygments"})
print(json.dumps({"cli": cli, "client": httpx.Client.__name__, "main": httpx.main.__module__}))
"""


def test_importing_httpx_through_doeff_leaves_its_command_line_client_out() -> None:
    """Purpose: keep the 81 modules of the httpx command line client out of every process that uses the HTTP handlers."""
    pytest.importorskip("httpx")
    done = subprocess.run([sys.executable, "-c", PROBE], capture_output=True, text=True, check=False, timeout=120)
    assert done.returncode == 0, done.stderr
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    assert seen["cli"] == [], seen
    assert seen["client"] == "Client", seen
    assert seen["main"] == "httpx", seen
