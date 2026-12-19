"""Check both at runtime and with pyright that doeff's effects and Programs are typed.

Measured (agora-controllers experiment 2026-09-23): doeff had no py.typed, EffectBase was not Generic, and
@do replaced the return type with Expand, erasing it. Users were hand-writing a 300-line type layer (Eff[T]'s __iter__,
Prog[E, T], program, reply). The contents of that layer were moved into doeff itself:

- ``class ReadClock(EffectBase[int])`` -> in ``now = yield from ReadClock()``, now is int
- ``@do`` returns ``Callable[P, Expand[T, E]]`` (the arguments, result, and union of emitted effects are kept)
- The E of the generator annotation ``Generator[E, Any, T]`` is the declaration of "effects allowed to be emitted" (an outside effect is red)
- ``typed_resume(effect, k, value)`` checks the type of the handler's answer against the effect's T
- The runtime readers (``effect_result_type`` / ``program_signature``) read the same annotation (the basis for the Hy checks)
"""

import json
import re
import shlex
import subprocess
import sys
from collections.abc import Generator
from dataclasses import dataclass
from pathlib import Path
from typing import Any, TypeVar

import pytest
from doeff_core_effects import Put, state

from doeff import (
    EffectBase,
    EffectGenerator,
    Expand,
    ProgramSignature,
    Pure,
    do,
    effect_result_type,
    handler,
    program_signature,
    run,
    typed_resume,
    with_handlers,
)

T = TypeVar("T")


@dataclass(frozen=True)
class ReadClock(EffectBase[int]):
    pass


class WriteEffect(EffectBase[T]):
    pass


@dataclass(frozen=True)
class WriteShared(WriteEffect[bool]):
    key: str


@handler
def board(effect: ReadClock | WriteShared, k):
    if isinstance(effect, ReadClock):
        return (yield typed_resume(effect, k, 1000))
    return (yield typed_resume(effect, k, effect.key != "deny"))


@do
def elapsed(since: int) -> Generator[ReadClock, Any, int]:
    now = yield from ReadClock()
    return now - since


@do
def job() -> Generator[ReadClock | WriteShared, Any, tuple[int, bool, int, str]]:
    now = yield from ReadClock()
    ok = yield from WriteShared("row")
    spent = yield from elapsed(400)
    tag = yield from Pure("done")
    return now, ok, spent, tag


def test_yield_from_effects_and_programs_returns_the_answer() -> None:
    assert run(with_handlers([board], job())) == (1000, True, 600, "done")


def test_yield_and_yield_from_are_interchangeable() -> None:
    @do
    def mixed():
        a = yield ReadClock()
        b = yield from ReadClock()
        return a + b

    assert run(with_handlers([board], mixed())) == 2000


def test_handler_error_raises_at_the_yield_from_site() -> None:
    @handler
    def refuse(effect: WriteShared, k):
        raise PermissionError(effect.key)
        yield

    @do
    def body():
        try:
            yield from WriteShared("x")
        except PermissionError as error:
            return f"caught {error}"
        return "not raised"

    assert run(with_handlers([refuse], body())) == "caught x"


def test_core_effects_declare_their_answer_types() -> None:
    @do
    def body():
        yield from Put("k", 1)
        return "ok"

    assert run(state()(body())) == "ok"
    assert effect_result_type(Put) is None  # EffectBase[None]


def test_scheduler_effects_run_with_yield_from() -> None:
    from doeff_core_effects import CompletePromise, CreatePromise, Gather, Spawn, Wait, scheduled

    @do
    def parent():
        task = yield from Spawn(elapsed(400))
        value = yield from Wait(task)
        values = yield from Gather(task, task)
        promise = yield from CreatePromise[str]()
        yield from CompletePromise(promise, "done")
        text = yield from Wait(promise.future)
        return value, values, text

    assert run(scheduled(with_handlers([board], parent()))) == (600, [600, 600], "done")


def test_generic_effect_classes_are_subscriptable_at_runtime() -> None:
    assert EffectBase[int].__origin__ is EffectBase
    assert Expand[int, ReadClock].__args__ == (int, ReadClock)
    assert ReadClock.__orig_bases__ == (EffectBase[int],)


def test_effect_result_type_follows_generic_parents() -> None:
    assert effect_result_type(ReadClock) is int
    assert effect_result_type(WriteShared("k")) is bool
    assert effect_result_type(WriteEffect) is T


def test_program_signature_reads_the_do_annotation() -> None:
    assert program_signature(job) == ProgramSignature(
        (ReadClock, WriteShared), tuple[int, bool, int, str]
    )
    assert program_signature(elapsed) == ProgramSignature((ReadClock,), int)

    @do
    def open_effects() -> EffectGenerator[str]:
        yield ReadClock()
        return "x"

    assert program_signature(open_effects) == ProgramSignature(None, str)


def test_typed_resume_counts_as_a_tail_resume() -> None:
    from doeff.do import _analyze_resume_yields

    def handler(effect, k):
        return (yield typed_resume(effect, k, 1))

    assert _analyze_resume_yields(handler, non_tail=False)


# --- pyright: correct code is clean, each deliberate mistake is caught ---------------------------

_SAMPLE = """\
from collections.abc import Callable, Generator
from dataclasses import dataclass
from typing import Any, TypeVar, assert_type

from doeff import EffectBase, Expand, Program, K, Pure, do, typed_resume
from doeff_core_effects._effects import Ask, Get, Put, Try
from doeff_vm import Ok, Err
from doeff_core_effects._scheduler import CreatePromise, Gather, Promise, Spawn, Task, Wait

T = TypeVar("T")


@dataclass(frozen=True)
class ReadClock(EffectBase[int]):
    pass


class WriteEffect(EffectBase[T]):
    pass


@dataclass(frozen=True)
class WriteShared(WriteEffect[bool]):
    key: str


@dataclass(frozen=True)
class Delete(EffectBase[None]):
    key: str


@do
def elapsed(since: int) -> Generator[ReadClock, Any, int]:
    now = yield from ReadClock()
    assert_type(now, int)
    return now - since


@do
def job() -> Generator[ReadClock | WriteShared | Ask | Get | Put | Try[int], Any, str]:
    ok = yield from WriteShared("row")
    assert_type(ok, bool)
    spent = yield from elapsed(1)
    assert_type(spent, int)
    tag = yield from Pure("x")
    assert_type(tag, str)
    anything = yield from Ask("worker")
    assert_type(anything, Any)
    stored = yield from Put("k", 1)
    assert_type(stored, None)
    tried = yield from Try(elapsed(1))
    assert_type(tried, Ok[int] | Err[Exception])
    return tag


elapsed_type: Callable[[int], Expand[int, ReadClock]] = elapsed
assert_type(job(), Expand[str, ReadClock | WriteShared | Ask | Get | Put | Try[int]])
program: Program[str] = job()


@do
def parent() -> Generator[Spawn[Any, Any] | ReadClock | Wait[int] | Gather[int] | CreatePromise[str], Any, int]:
    task = yield from Spawn(elapsed(1))
    assert_type(task, Task[int])
    value = yield from Wait(task)
    assert_type(value, int)
    values = yield from Gather(task, task)
    assert_type(values, list[int])
    promise = yield from CreatePromise[str]()
    assert_type(promise, Promise[str])
    return value


def clock(effect: ReadClock, k: K) -> Generator[Any, Any, None]:
    yield typed_resume(effect, k, 1000)


# ---- mistakes (each line below must be an error) ----
@do
def wrong_answer_type() -> Generator[ReadClock, Any, None]:
    now: str = yield from ReadClock()


@do
def undeclared_effect() -> Generator[ReadClock, Any, None]:
    yield from Delete("row")


@do
def undeclared_effect_of_a_called_program() -> Generator[WriteShared, Any, None]:
    yield from elapsed(1)


@do
def wrong_program_result() -> Generator[ReadClock, Any, None]:
    label: str = yield from elapsed(1)


def wrong_handler_answer(effect: ReadClock, k: K) -> Generator[Any, Any, None]:
    yield typed_resume(effect, k, "now")


@do
def spawn_without_child_effects() -> Generator[Spawn[Any, Any], Any, None]:
    yield from Spawn(elapsed(1))


@do
def wrong_wait_result(task: Task[int]) -> Generator[Wait[int], Any, None]:
    text: str = yield from Wait(task)


elapsed("1")
EffectBase("fetch", url="api.example.com")
"""

_MISTAKE_MARKER = "# ---- mistakes"


def _pyright_python(tmp_path: Path) -> Path:
    """The python to pass to pyright via --pythonpath (pyright launches it to ask for the search path). pyright launches it with `-I`
    and does not let it read PYTHONDONTWRITEBYTECODE, so place in tmp_path a wrapper that launches this process's python with `-B` (effective even under -I) and pass that."""
    wrapper = tmp_path / "python-without-bytecode"
    wrapper.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -B "$@"\n')
    wrapper.chmod(0o755)
    return wrapper


def test_the_python_pyright_starts_writes_no_bytecode(tmp_path: Path) -> None:
    # Failing case (daily full verification 2026-10-11 00:05 JST, doeff root stage): pyright launches the --pythonpath
    # python with `-I` (= -E -- does not read PYTHON* environment variables), so the caller's PYTHONDONTWRITEBYTECODE=1 has no effect, and at site startup
    # it wrote 6 .pyc files of modules the .pth reads (_virtualenv and __editable___doeff_vm_finder in .venv, and 4 of
    # packages/doeff-hy/src/doeff_hy_bytecode_guard) into the checkout -- the root conftest's end-of-session check (_bytecode_settings_pinned) ERRORs.
    python = _pyright_python(tmp_path)
    probe = subprocess.run([str(python), "-I", "-c", "import sys; print(sys.dont_write_bytecode)"],
                           capture_output=True, text=True, timeout=60, check=True)
    assert probe.stdout.strip() == "True", probe


def test_no_root_test_hands_pyright_the_bare_python() -> None:
    # Failing case (daily full verification, doeff root stage): 2 tests remained that pass a bare
    # sys.executable to pyright via --pythonpath without using the wrapper above (test_expand_program_static_types, test_handler_installer_typing), and they wrote the same 6 .pyc files into the
    # checkout. The root conftest's watcher goes red only when .venv is new (daily), so name the writer's shape here.
    # In daily 2026-10-11 16:00 the same shape remained in a test under packages (doeff-traverse's test_traverse_answer_types), so look under
    # packages too (the wrapper is defined in doeff_hy._static_check's python_without_bytecode -- doeff-hy-check's run_pyright uses the same wrapper).
    repo = Path(__file__).resolve().parents[1]
    bare = re.compile(r'"--pythonpath",\s*sys\.executable\b')
    places = (*(repo / "tests").rglob("*.py"), *(repo / "packages").glob("*/tests/**/*.py"))
    offenders = sorted(str(path.relative_to(repo)) for path in places if bare.search(path.read_text(encoding="utf-8")))
    assert offenders == [], f"a bare python is passed to pyright -- pass python_without_bytecode(tmp_path, sys.executable): {offenders}"


def _pyright(tmp_path: Path, source: str) -> dict:
    root = Path(__file__).resolve().parents[1]
    original = json.loads((root / "pyrightconfig.json").read_text())
    config = tmp_path / "pyrightconfig.json"
    config.write_text(json.dumps({
        "extends": str(root / "pyrightconfig.json"),
        "extraPaths": [str(root), *(str(root / path) for path in original["extraPaths"])],
    }))
    sample = tmp_path / "typed_sample.py"
    sample.write_text(source)
    result = subprocess.run(
        [sys.executable, "-m", "pyright", "--project", str(config),
         "--pythonpath", str(_pyright_python(tmp_path)), "--outputjson", str(sample)],
        cwd=root, capture_output=True, text=True, timeout=120, check=False,
    )
    return json.loads(result.stdout)


def test_pyright_accepts_typed_code_and_catches_each_mistake(tmp_path: Path) -> None:
    report = _pyright(tmp_path, _SAMPLE)
    errors = [item for item in report["generalDiagnostics"] if item["severity"] == "error"]
    lines = _SAMPLE.splitlines()
    first_mistake = next(i for i, line in enumerate(lines) if line.startswith(_MISTAKE_MARKER))
    clean_part = [e for e in errors if e["range"]["start"]["line"] < first_mistake]
    assert clean_part == [], clean_part
    flagged = {lines[e["range"]["start"]["line"]].strip() for e in errors}
    expected = {
        "now: str = yield from ReadClock()",
        'yield from Delete("row")',
        "yield from elapsed(1)",
        "label: str = yield from elapsed(1)",
        'yield typed_resume(effect, k, "now")',
        'elapsed("1")',
        # EffectBase does not keep arguments (TypeError at runtime -- tests/test_effect_base_refuses_dropped_arguments.py)
        'EffectBase("fetch", url="api.example.com")',
        "yield from Spawn(elapsed(1))",
        "text: str = yield from Wait(task)",
    }
    assert flagged == expected, (flagged ^ expected, errors)


@pytest.mark.parametrize("module", ["doeff", "doeff_vm", "doeff_core_effects"])
def test_packages_ship_py_typed(module: str) -> None:
    package = __import__(module)
    assert (Path(package.__file__).parent / "py.typed").is_file()


# The lab's business code (agora-controllers controllers/worker/lab/typed_doeff/business.py)
# rewritten against doeff's own types, with no hand-written typing layer: strict pyright is clean.
_STRICT_SAMPLE = """\
# pyright: strict, reportUnusedCallResult=true
'''The agora-controllers lab business code, written with doeff's own types only.'''

from collections.abc import Generator
from dataclasses import dataclass
from typing import Any, TypeVar

from doeff import EffectBase, K, do, typed_resume
from doeff_core_effects._effects import Ask
from doeff_core_effects._scheduler import Gather, Spawn, Task, Wait

T = TypeVar("T")
Row = dict[str, Any]


@dataclass(frozen=True)
class ReadShared(EffectBase[dict[str, Row]]):
    prefix: str


class WriteEffect(EffectBase[T]):
    '''Parent of write effects. guard takes this via an annotation.'''


@dataclass(frozen=True)
class WriteShared(WriteEffect[bool]):
    key: str
    value: Row


@dataclass(frozen=True)
class SleepSeconds(EffectBase[None]):
    seconds: float


@do
def summarize(conv: str) -> Generator[Ask, Any, Row]:
    worker: str = yield from Ask("worker")
    return {"conversation": conv, "ranOn": worker}


@do
def turn_runner(cycles: int) -> Generator[Ask | ReadShared | WriteShared | SleepSeconds, Any, int]:
    ran = 0
    for _ in range(cycles):
        rows = yield from ReadShared("turn/")
        for key, row in sorted(rows.items()):
            if row.get("state") == "queued":
                if (yield from WriteShared(key, {"state": "running"})):
                    ran += 1
        digest = yield from summarize("c1")
        _ = yield from WriteShared("digest/c1", digest)
        yield from SleepSeconds(1.0)
    return ran


@do
def main() -> Generator[
    Spawn[Any, Any] | Wait[int] | Gather[int] | Ask | ReadShared | WriteShared | SleepSeconds,
    Any,
    list[int],
]:
    tasks: list[Task[int]] = []
    for _ in range(2):
        tasks.append((yield from Spawn(turn_runner(2))))
    return (yield from Gather(*tasks))


def board(rows: dict[str, Row]):
    @do
    def handle(effect: ReadShared | WriteShared | SleepSeconds, k: K) -> Generator[Any, Any, Any]:
        if isinstance(effect, ReadShared):
            found = {key: v for key, v in rows.items() if key.startswith(effect.prefix)}
            return (yield typed_resume(effect, k, found))
        if isinstance(effect, WriteShared):
            rows[effect.key] = effect.value
            return (yield typed_resume(effect, k, True))
        return (yield typed_resume(effect, k, None))

    return handle


@do
def read_only_guard(effect: WriteEffect[Any], k: K) -> Generator[Any, Any, None]:
    raise PermissionError(type(effect).__name__)
    yield
"""


def test_lab_style_code_is_strict_clean_without_a_typing_layer(tmp_path: Path) -> None:
    report = _pyright(tmp_path, _STRICT_SAMPLE)
    problems = [d for d in report["generalDiagnostics"] if d["severity"] in {"error", "warning"}]
    assert problems == [], problems


# Code written before effects and programs carried type arguments names them bare: a handler
# that sees every effect (`effect: EffectBase`), a handler alias, "some program" (`Program`).
# Shapes taken from agora-controllers (controllers/kanban/shared/runner/handlers.py, conftest.py).
# Bare means `EffectBase[Any]` / `Program[Any, Any]`, so strict pyright stays clean
# (measured 2026-09-23: without the defaults, kanban 17 → 119 and screen 3 → 128 errors).
_BARE_SAMPLE = """\
# pyright: strict
from collections.abc import Callable

from doeff import EffectBase, K, Pass, Program, Resume


Handler = Callable[[EffectBase, K], Resume | Pass]


def forward_everything(effect: EffectBase, continuation: K) -> Resume | Pass:
    return Pass(effect, continuation)


def installed() -> Handler:
    return forward_everything


def run_it(program: Program) -> Program:
    return program
"""


def test_bare_effect_and_program_are_strict_clean(tmp_path: Path) -> None:
    report = _pyright(tmp_path, _BARE_SAMPLE)
    problems = [d for d in report["generalDiagnostics"] if d["severity"] in {"error", "warning"}]
    assert problems == [], problems


_WAIT_WITHIN_TASK_SAMPLE = """\
# pyright: strict
from collections.abc import Generator
from dataclasses import dataclass
from typing import Any

from doeff import EffectBase, do
from doeff_core_effects._scheduler import Spawn
from doeff_time import WaitWithin, WaitWithinEffect, wait_within


@dataclass(frozen=True)
class ReadClock(EffectBase[int]):
    pass


@do
def elapsed(since: int) -> Generator[ReadClock, Any, int]:
    now = yield from ReadClock()
    return now - since


@do
def wait_on_task() -> Generator[Spawn[Any, Any] | WaitWithinEffect[int] | EffectBase, Any, tuple[Any, Any]]:
    task = yield from Spawn(elapsed(1))
    first = yield from WaitWithin(task, 1.0)
    second = yield from wait_within(task, 1.0)
    return first, second
"""


def test_wait_within_accepts_spawned_task(tmp_path: Path) -> None:
    report = _pyright(tmp_path, _WAIT_WITHIN_TASK_SAMPLE)
    argument_type_errors = [
        d for d in report["generalDiagnostics"] if d.get("rule") == "reportArgumentType"
    ]
    assert argument_type_errors == [], argument_type_errors
    problems = [d for d in report["generalDiagnostics"] if d["severity"] in {"error", "warning"}]
    assert problems == [], problems

