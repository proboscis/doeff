"""
Reference handlers — reader, state, writer.

Stateless handlers are pre-installed Program -> Program functions.
Parameterised handlers are factories that return Program -> Program installers.

Compose them by calling each handler with the program to wrap:

    prog = state(initial={"count": 0})(writer(body()))
    prog = reader(env={"key": "value"})(prog)
    run(prog)

writer uses lazy state init via Get/Put + Some
(same pattern as Hy defhandler's ``lazy`` clause). It requires
the ``state`` handler to be installed as an outer handler, so write
``state()(writer(prog))`` — not ``writer(state()(prog))``, which fails with
UnhandledEffect on the first Tell.

A factory given the program (``state(prog())``) and a handler called with no program
(``writer()(prog())``) are refused with a TypeError that names the call meant.
"""

import functools
import threading as _threading
import time as _time
import types as _types
from collections.abc import Awaitable, Generator, Mapping
from typing import Any

from doeff import do
from doeff._vm import native, program_shown, uncalled_do_function_call
from doeff.handler_utils import reinstaller
from doeff.program import (
    FormerFactoryHandler,
    Pass,
    ProgramHandler,
    Transfer,
    TransferThrow,
    _former_factory_handler,
    _named_handler,
    _rust_handler_installer,
)
from doeff.program import handler as _program_handler
from doeff_core_effects._effects import (
    Ask,
    Await,
    Get,
    Listen,
    Local,
    MissingEnvKeyError,
    Put,
    ReadWriterLog,
    Slog,
    Try,
    WriterTellEffect,
)
from doeff_core_effects._await_tally_effects import (
    AwaitStepTally,
    AwaitStepTallyBook,
    AwaitStepTallyEffect,
    CloseAwaitStepTally,
    OpenAwaitStepTally,
)
from doeff_core_effects._vm_probe_effects import (
    ReadInvariantChecks,
    ReadVmLiveCounts,
    ReadVmScanCounts,
    ReadVmWorkCounts,
    SetInvariantChecks,
    SetSchedulerStepBudgetArmed,
    SetSchedulerTraceInstalled,
)


def _refuse_program(factory: str, value: object, takes: str) -> None:
    """Refuse the program given to the handler factory ``factory`` in place of ``takes``, its
    argument: ``state(prog())`` is meant as ``state()(prog())``. Without this the factory
    fails on the program as a value (``dict(prog())``: "dictionary update sequence element
    #0 has length 1") or later, far from the call."""
    if value is None or isinstance(value, Mapping):
        return
    # doeff imports this module before it defines Program.
    from doeff import Program

    if isinstance(value, Program):
        got = "a program"
    elif uncalled_do_function_call(value) is not None:
        got = f"the @do function {getattr(value, '__name__', '')!r}"
    else:
        return
    raise TypeError(
        f"{factory}() got {got}, not {takes}: {factory} is a handler factory. "
        f"Call it to build the handler, then apply that to the program: "
        f"{factory}()({program_shown(value)})"
    )


def reader(env: Mapping[Any, Any] | None = None) -> ProgramHandler:
    """Reader handler: resolves Ask(key) from env dict.

    Args:
        env: dict mapping keys to values. Default empty.
    """
    _refuse_program("reader", env, "the env")
    if env is None:
        env = {}

    @do
    def handler(effect: Ask, k):
        if isinstance(effect, Ask):
            if effect.key in env:
                return (yield Transfer(k, env[effect.key]))
            return (yield TransferThrow(k, MissingEnvKeyError(effect.key, tuple(env))))
        yield Pass(effect, k)

    return _program_handler(handler)


def state(initial: Mapping[Any, Any] | None = None) -> ProgramHandler:
    """State handler: resolves Get(key) and Put(key, value) from mutable dict.

    Get of a missing key returns None (not an error): writer and Hy defhandler
    session val / var read their slot before the first Put and initialise it
    then (SPEC-EFF-002 D1).

    Args:
        initial: dict of initial state. Default empty.
    """
    _refuse_program("state", initial, "the initial state")
    store = dict(initial) if initial else {}
    # The VM answers Get / Put from the store itself, without a Python generator per
    # effect; the store stays this dict.
    return _rust_handler_installer(native.StateHandler(store, Get, Put))


# The declaration doeff-effect-analyzer reads for the state handler: it runs in Rust, so there are no
# clauses to read inside the factory — it answers Get and Put and performs nothing.
state.__doeff_handles__ = (Get, Put)  # type: ignore[attr-defined] — the analyzer's mark on a function (no typed slot)
state.__doeff_effects__ = ()  # type: ignore[attr-defined] — the analyzer's mark on a function (no typed slot)


_WRITER_LOG_KEY = "__doeff_writer_log__"


@do
def _writer_handler(effect: WriterTellEffect | ReadWriterLog, k):
    """Writer handler: collects Tell(message) into a log list.

    Uses lazy state init via Get/Put + Some (same pattern as Hy
    defhandler's ``lazy`` clause).  Requires the ``state`` handler
    to be installed as an outer handler.

    Answers ``yield ReadWriterLog()`` with a copy of the collected log
    (an empty list before the first Tell).
    """
    from doeff.result import Some

    if isinstance(effect, WriterTellEffect):
        cached = yield Get(_WRITER_LOG_KEY)
        if isinstance(cached, Some):
            log = cached.value
        else:
            log = []
            yield Put(_WRITER_LOG_KEY, Some(log))
        log.append(effect.msg)
        return (yield Transfer(k, None))
    if isinstance(effect, ReadWriterLog):
        cached = yield Get(_WRITER_LOG_KEY)
        return (yield Transfer(k, list(cached.value) if isinstance(cached, Some) else []))
    yield Pass(effect, k)


writer: ProgramHandler = _named_handler(_writer_handler, "writer")


@do
def _try_handler(effect: Try, k):
    """Try handler: catches errors from Try(program) and returns Ok/Err.

    Captures inner handlers (between body and try_handler) via GetHandlers
    and reinstalls them around the Try program, so effects from the program
    can reach handlers at any position in the chain.

    Usage:
        try_handler(body)
        result = yield Try(some_program)  # Ok(value) or Err(error)
    """
    if isinstance(effect, Try):
        from doeff import Err, Ok
        from doeff.handler_utils import get_inner_handlers

        inner_hs = yield get_inner_handlers(k)

        @do
        def attempt():
            prog = effect.program
            # Reinstall inner handlers + try_handler itself so nested
            # Try effects and inner-handler effects are reachable.
            for h in inner_hs:
                prog = reinstaller(h)(prog)
            prog = try_handler(prog)
            try:
                value = yield prog
                return Ok(value)
            except Exception as e:
                return Err(e)
        return (yield Transfer(k, (yield attempt())))
    yield Pass(effect, k)


try_handler: ProgramHandler = _named_handler(_try_handler, "try_handler")


def _format_slog_line(effect):
    """One-line plain-text rendering of a SlogEffect: `   LEVEL msg key=value`."""
    kwargs = dict(effect.kwargs)
    level = str(kwargs.pop("level", "info")).upper()
    parts = [f"{level:>8}", str(effect.msg)]
    parts.extend(f"{key}={value}" for key, value in kwargs.items())
    return " ".join(parts)


# One slog line = one write() of the text and its newline, under this lock. print() writes the text and the
# newline as two calls, so a line from another thread could land between them and two lines became one (seen in a
# job host whose threads share stderr: about 1,250 joined lines a day, each followed by an empty line).
_slog_write_lock = _threading.Lock()


@do
def _slog_handler(effect: Slog, k):
    """Structured log sink: displays each SlogEffect on stderr and consumes it.

    Contract (ADR-DOE-CORE-EFFECTS-001 R2): installing this handler makes
    slog output visible — display is its ONLY job. It is the observability
    IO boundary; it collects nothing (no state, no side-channel).
    Capture flows as values via Listen(prog, types=(SlogEffect,));
    explicit silence is slog_discard_handler.
    (slog_log() is retired: with a display-only sink there is no slog
    state to read. Tell accumulation stays on writer, read back with
    ReadWriterLog.)
    """
    import sys

    if isinstance(effect, Slog):
        line = _format_slog_line(effect) + "\n"
        with _slog_write_lock:
            sys.stderr.write(line)
            sys.stderr.flush()
        return (yield Transfer(k, None))
    yield Pass(effect, k)


slog_handler: ProgramHandler = _named_handler(_slog_handler, "slog_handler")


@do
def _slog_discard_handler(effect: Slog, k):
    """Silent sink for SlogEffect: consumes without display (explicit opt-in,
    ADR-DOE-CORE-EFFECTS-001 R5). For assertions, capture via
    Listen(prog, types=(SlogEffect,)) inside the program instead."""
    if isinstance(effect, Slog):
        return (yield Transfer(k, None))
    yield Pass(effect, k)


slog_discard_handler: ProgramHandler = _named_handler(
    _slog_discard_handler, "slog_discard_handler"
)


_VmProbe = (
    ReadVmLiveCounts
    | ReadVmWorkCounts
    | ReadVmScanCounts
    | ReadInvariantChecks
    | SetInvariantChecks
    | SetSchedulerStepBudgetArmed
    | SetSchedulerTraceInstalled
)


def _asked_vm(effect: _VmProbe) -> object:
    """What the VM answers to ``effect``: the count it reads or None once the switch is set.

    The functions are internal to doeff-vm (no public name of ``doeff_vm.doeff_vm``) and are
    looked up at each effect, so a test can stand in a fake count for one of them.
    """

    answer: object
    try:
        match effect:
            case ReadVmLiveCounts():
                answer = native._vm_live_counts()
            case ReadVmWorkCounts():
                answer = native._vm_work_counts()
            case ReadVmScanCounts():
                answer = native._vm_scan_counts()
            case ReadInvariantChecks():
                answer = native._invariant_checks_enabled()
            case SetInvariantChecks():
                answer = native._set_invariant_checks(effect.enabled)
            case SetSchedulerStepBudgetArmed():
                answer = native._set_scheduler_step_budget_armed(effect.armed)
            case SetSchedulerTraceInstalled():
                answer = native._set_scheduler_trace_installed(effect.installed)
    except AttributeError as error:
        raise ImportError(
            f"vm_probe_handler cannot answer {effect!r}: the doeff_vm extension is older than "
            f"doeff_core_effects ({error}). Rebuild the Rust extension (`make sync` in a doeff "
            "checkout, or reinstall doeff-vm)"
        ) from error
    return answer


def _vm_probe_handler(effect: _VmProbe, k):
    """VM probe handler: answers the effects that read the doeff-vm's counts and set its
    switches (``doeff_core_effects._vm_probe_effects``) by asking the VM of this process.

    Stateless and needs no other handler: ``run(vm_probe_handler(ReadVmWorkCounts()))``.
    The installer makes the def a ``@do`` function, as ``@handler`` does (ADR-DOE-CORE-003).
    """
    if isinstance(effect, _VmProbe):
        return (yield Transfer(k, _asked_vm(effect)))
    yield Pass(effect, k)


vm_probe_handler: ProgramHandler = _named_handler(_vm_probe_handler, "vm_probe_handler")


@do
def _local_handler(effect: Local, k):
    """Local handler: scoped env override with pass-on-miss semantics.

    Installs a scope reader that handles Ask for overridden keys only,
    passing non-overridden keys through to outer handlers (reader, lazy_ask).

    OCaml 5 semantics: the inner program must run with the same handler
    chain that was in scope when Local was performed. We capture inner
    handlers from the continuation (like the scheduler does for Spawn)
    and reinstall them around the inner program.

    Usage:
        local_handler(body)
    """
    if isinstance(effect, Local):
        from doeff.handler_utils import get_inner_handlers
        overrides = effect.env

        # Capture inner handlers from continuation (between Local site
        # and this handler) so the inner program sees the same chain.
        inner_handlers = yield get_inner_handlers(k)

        @do
        def scope_reader(inner_effect: Ask, inner_k):
            if isinstance(inner_effect, Ask) and inner_effect.key in overrides:
                return (yield Transfer(inner_k, overrides[inner_effect.key]))
            yield Pass(inner_effect, inner_k)

        # Reinstall inner handlers + local_handler itself (for nested Locals),
        # then scope_reader innermost
        prog = effect.program
        for h in inner_handlers:
            prog = reinstaller(h)(prog)
        prog = local_handler(prog)
        prog = _program_handler(scope_reader)(prog)

        inner_result = yield prog
        return (yield Transfer(k, inner_result))
    yield Pass(effect, k)


local_handler: ProgramHandler = _named_handler(_local_handler, "local_handler")


@do
def _listen_handler(effect: Listen, k):
    """Listen handler: collects effects of specified types during program execution.

    OCaml 5 semantics: reinstall inner handlers so the inner program
    sees the same handler chain as when Listen was performed. The
    sub-program runs outside this handler, so listen_handler reinstalls
    itself too (as try_handler does): a Listen inside the sub-program is
    handled by the same handler, captures only its own scope, and its
    entries still reach the outer Listen's observer.

    Usage:
        listen_handler(body)
    """
    if isinstance(effect, Listen):
        from doeff.handler_utils import get_inner_handlers
        collected = []
        types_to_collect = effect.types or (WriterTellEffect,)

        inner_handlers = yield get_inner_handlers(k)

        @do
        def observer_handler(inner_effect, inner_k):
            if isinstance(inner_effect, tuple(types_to_collect)):
                collected.append(inner_effect)
            yield Pass(inner_effect, inner_k)

        prog = effect.program
        for h in inner_handlers:
            prog = reinstaller(h)(prog)
        prog = _program_handler(observer_handler)(prog)
        # Reinstall listen_handler itself, outermost, so a nested Listen is reachable.
        prog = listen_handler(prog)

        inner_result = yield prog
        return (yield Transfer(k, (inner_result, collected)))
    yield Pass(effect, k)


listen_handler: ProgramHandler = _named_handler(_listen_handler, "listen_handler")


# --- Shared Await bridge loop (process-global singleton, issues #494/#498) ---
#
# One background asyncio loop + daemon thread for ALL await_handler instances,
# instead of one per instance (which leaked a thread + loop + fds per run).

_await_bridge_lock = _threading.Lock()
_await_bridge_state = {
    # (loop, thread) once created; replaced atomically under the lock.
    "bridge": None,
    # BaseException that killed the loop thread's run_forever, if any.
    "thread_error": None,
    "atexit_registered": False,
}


def _await_bridge_thread_main(loop):
    """Run the shared bridge loop, capturing whatever kills run_forever."""
    import asyncio

    asyncio.set_event_loop(loop)
    try:
        loop.run_forever()
    except BaseException as e:
        _await_bridge_state["thread_error"] = e
        raise


def _shutdown_await_bridge():
    """atexit hook: best-effort drain, stop and close the shared bridge loop.

    Cancels in-flight bridge coroutines (their ``ep.fail(CancelledError)``
    lands in an already-dead run queue and is ignored), stops the loop, joins
    the thread briefly, and closes the loop once run_forever has returned.
    """
    import asyncio

    with _await_bridge_lock:
        bridge = _await_bridge_state["bridge"]
        _await_bridge_state["bridge"] = None
    if bridge is None:
        return
    loop, thread = bridge
    if thread.is_alive() and not loop.is_closed():

        def _drain_and_stop():
            for task in asyncio.all_tasks():
                task.cancel()
            # Stop in the NEXT callback batch so the cancellations above get
            # one loop iteration to actually propagate into the coroutines.
            loop.call_soon(loop.stop)

        loop.call_soon_threadsafe(_drain_and_stop)
        thread.join(timeout=1.0)
    if not thread.is_alive() and not loop.is_closed():
        loop.close()


def _get_await_bridge_loop():
    """Return the process-global bridge loop, (re)creating it if needed.

    Double-checked locking. The bridge coroutine never lets an exception
    escape onto the loop, so the loop is expected to outlive the process;
    this replacement path is a backstop for external kills only (e.g. user
    code scheduled its own task on the loop and raised SystemExit, or a
    forked child inherited a bridge whose thread does not exist). It warns
    loudly, naming the killer exception, before starting a fresh loop.
    """
    import asyncio
    import atexit
    import warnings

    bridge = _await_bridge_state["bridge"]
    if bridge is not None:
        loop, thread = bridge
        if not loop.is_closed() and thread.is_alive():
            return loop
    with _await_bridge_lock:
        bridge = _await_bridge_state["bridge"]
        if bridge is not None:
            loop, thread = bridge
            if not loop.is_closed() and thread.is_alive():
                return loop
            # Previous loop is unusable — report loudly and replace it.
            killer = _await_bridge_state["thread_error"]
            warnings.warn(
                "doeff await bridge loop was unusable "
                f"(closed={loop.is_closed()}, thread_alive={thread.is_alive()}, "
                f"killed_by={killer!r}); starting a replacement loop",
                RuntimeWarning,
                stacklevel=2,
            )
            if not thread.is_alive() and not loop.is_closed():
                loop.close()  # reclaim the dead loop's fds
        new_loop = asyncio.new_event_loop()
        t = _threading.Thread(
            target=_await_bridge_thread_main,
            args=(new_loop,),
            name="doeff-await-bridge",
            daemon=True,
        )
        t.start()
        _await_bridge_state["bridge"] = (new_loop, t)
        _await_bridge_state["thread_error"] = None
        if not _await_bridge_state["atexit_registered"]:
            atexit.register(_shutdown_await_bridge)
            _await_bridge_state["atexit_registered"] = True
        return new_loop


def _observe_await_bridge_future(future):
    """Done-callback: observe the bridge future so a BaseException that
    escaped the bridge coroutine is never silently discarded (#494)."""
    import concurrent.futures
    import warnings

    try:
        exc = future.exception()
    except concurrent.futures.CancelledError:
        return
    if exc is not None:
        warnings.warn(
            f"doeff Await bridge coroutine terminated with {exc!r} "
            "(already reported to the waiting doeff task via ep.fail)",
            RuntimeWarning,
            stacklevel=2,
        )


def _cancel_await_bridge(future, loop, awaited):
    """ExternalPromise.on_cancel callback of one Await: cancel its bridge on the loop.

    From Python 3.12 on, run_coroutine_threadsafe cancels a bridge task that has
    not taken its first step before that step, so the bridge coroutine never
    starts and never awaits ``awaited``. Left alone, such an ``awaited`` reached
    the garbage collector unstarted and was reported as ``coroutine ... was never
    awaited`` — or, when collected inside a namedtuple's ``__new__`` (a frame
    with empty builtins), as ``KeyError: '__import__'`` from the warning's own
    import. The cancel runs on the loop thread, the only thread that starts
    ``awaited``, and closes ``awaited`` after the bridge task's pending first
    step (a coroutine still unstarted then will never be started).
    """
    try:
        loop.call_soon_threadsafe(_cancel_await_bridge_on_loop, future, loop, awaited)
    except RuntimeError:
        # The bridge loop is closed (atexit): nothing runs there any more.
        future.cancel()


def _cancel_await_bridge_on_loop(future, loop, awaited):
    """Loop-thread half of _cancel_await_bridge: cancel the bridge, then close an unstarted ``awaited``."""
    future.cancel()
    # Queued behind the bridge task's first step, which run_coroutine_threadsafe
    # queued before this callback.
    loop.call_soon(_close_unstarted_coroutine, awaited)


def _close_unstarted_coroutine(awaited):
    """Release a cancelled Await's coroutine that never started, so no code of it runs and the
    garbage collector does not report it as never awaited."""
    import inspect

    if inspect.iscoroutine(awaited) and inspect.getcoroutinestate(awaited) == inspect.CORO_CREATED:
        awaited.close()


class _AwaitedValue:
    """One-slot box carrying an awaited value from the bridge loop to the awaiter.

    The scheduler keeps a completed promise's result in its promise table until
    the terminal-entry sweep finds every handle dead, and that sweep runs once
    per ``HANDLE_SWEEP_INTERVAL`` id allocations (#502). Completing the Await's
    promise with the value itself kept up to that many awaited values alive
    after their awaiters had dropped them (a job reading 238 pages of ~3 MiB
    grew from 131 to 895 MiB). await_handler is the promise's only holder, so
    it completes the promise with this box and empties it on hand-over: the
    table keeps an empty box and the value lives as long as the awaiter keeps it.
    """

    __slots__ = ("_mut_value",)

    def __init__(self, value: object) -> None:
        self._mut_value = value

    def take(self) -> object:
        """Hand the value over once and drop the box's reference to it."""
        value = self._mut_value
        self._mut_value = None
        return value


def _bridged_error(error: BaseException) -> BaseException:
    """Drop the bridge coroutine's own frame from the head of ``error``'s traceback before it fails the promise.

    The scheduler keeps a failed promise's error in its promise table until the
    terminal-entry sweep finds every handle dead (#502). The head of the
    traceback is the bridge frame that caught the error, and that frame's
    closure holds the ExternalPromise (and the Await with its coroutine), so the
    row kept its own handle alive and was never swept: every failed Await kept
    its row, error, traceback, frames and the awaited coroutine's locals — an
    httpx client's failed requests kept their httpcore connection each
    (~0.8 a second in a messaging process). The
    rest of the traceback (the awaited coroutine's frames) is kept.
    """
    tb = error.__traceback__
    if tb is not None:
        error.__traceback__ = tb.tb_next
    return error


# One book per process, like the bridge loop. Only the loop thread adds to it; the lock lets
# ``_take_await_step_tally`` read and empty it from any thread.
_await_tally_lock = _threading.Lock()
_await_tally_state: dict[str, bool] = {"enabled": False}
_await_tally_book: dict[str, tuple[int, int, float]] = {}


def _set_await_step_tally(enabled: bool) -> None:
    """Turn the per-name step tally of the Await bridge on or off (off by default).

    While off, an Await takes the same path as without the tally: its coroutine is not
    wrapped. The setting is read when each Await is answered; an Await already handed to the
    loop keeps the setting it was answered with.
    """
    with _await_tally_lock:
        _await_tally_state["enabled"] = bool(enabled)


def _take_await_step_tally() -> tuple[AwaitStepTally, ...]:
    """Return what the tally gathered, most CPU seconds first, and empty the book."""
    with _await_tally_lock:
        rows = dict(_await_tally_book)
        _await_tally_book.clear()
    return tuple(
        sorted(
            (AwaitStepTally(name, awaits, steps, cpu) for name, (awaits, steps, cpu) in rows.items()),
            key=lambda row: row.cpu_seconds,
            reverse=True,
        )
    )


def _await_step_tally_enabled() -> bool:
    with _await_tally_lock:
        return _await_tally_state["enabled"]


def _add_await_step_tally(name: str, awaits: int, steps: int, cpu_seconds: float) -> None:
    with _await_tally_lock:
        old_awaits, old_steps, old_cpu = _await_tally_book.get(name, (0, 0, 0.0))
        _await_tally_book[name] = (old_awaits + awaits, old_steps + steps, old_cpu + cpu_seconds)


def _awaitable_name(awaitable: Awaitable[Any]) -> str:
    if isinstance(awaitable, _types.CoroutineType | _types.GeneratorType):
        return awaitable.__qualname__
    return type(awaitable).__name__


class _StepTimedAwaitable:
    """Awaitable that runs ``awaitable`` unchanged and adds its steps and thread CPU time to the tally.

    A step is one ``send`` or ``throw`` into the inner awaitable. The result and the
    exceptions pass through as they are; ``GeneratorExit`` closes the inner awaitable and
    is raised again.
    """

    __slots__ = ("_awaitable", "_name")

    def __init__(self, awaitable: Awaitable[Any]) -> None:
        self._awaitable = awaitable
        self._name = _awaitable_name(awaitable)

    def __await__(self) -> Generator[Any, Any, Any]:
        inner = self._awaitable.__await__()
        steps = 0
        cpu_seconds = 0.0
        sent: Any = None
        thrown: BaseException | None = None
        try:
            while True:
                started = _time.thread_time()
                steps += 1
                try:
                    if thrown is None:
                        yielded = inner.send(sent)
                    else:
                        error, thrown = thrown, None
                        # Drop the local before the error leaves this frame: the traceback of an error
                        # raised back out holds this frame, and a frame holding the error is a cycle
                        # that only the cycle collector frees (one per cancelled Await; a busy process
                        # left 200,000 such objects per collection).
                        try:
                            yielded = inner.throw(error)
                        finally:
                            del error
                except StopIteration as stop:
                    return stop.value
                finally:
                    cpu_seconds += _time.thread_time() - started
                try:
                    sent = yield yielded
                except GeneratorExit:
                    if isinstance(inner, Generator):
                        inner.close()
                    raise
                except BaseException as error:  # noqa: BLE001 - handed to the inner awaitable
                    thrown = error
                    sent = None
        finally:
            _add_await_step_tally(self._name, 1, steps, cpu_seconds)


@do
def _await_handler(effect: Await, k):
    """Await handler: runs async coroutines via a background thread with asyncio.

    Uses ExternalPromise to bridge async into the scheduler.
    Requires scheduler to be installed.

    All instances share one process-global event loop + daemon thread
    (#498); the loop is stopped/closed by an atexit hook. The bridge
    coroutine resolves its promise on EVERY exit, including BaseException
    such as asyncio.CancelledError (#494). ``ep.fail`` is the ONLY
    propagation channel: the scheduler's task wrapper catches only
    ``Exception``, so KeyboardInterrupt/SystemExit failed into the promise
    escape the scheduler and reach the ``run()`` caller's thread. They are
    deliberately NOT re-raised on the loop thread — that would kill the
    shared loop (asyncio re-raises them out of ``run_forever``), silently
    orphaning every other in-flight Await in the process, while gaining
    nothing: ``threading`` swallows SystemExit on daemon threads.

    Cancellation (#498): the run_coroutine_threadsafe future's ``cancel`` is
    registered as the promise's ``ExternalPromise.on_cancel`` callback.
    When ``Cancel`` removes the last live waiter of the Await (the awaiting
    task is cancelled), the scheduler cancels the promise and runs that
    callback: the bridge task is cancelled on the shared loop, the awaited
    coroutine receives ``asyncio.CancelledError`` at its current suspension
    point and its ``finally`` blocks run there. ``Cancel`` only REQUESTS
    this — it returns without waiting for the coroutine to unwind. A
    coroutine that swallows the CancelledError keeps running; its late
    completion is ignored (the promise is already ``cancelled``).

    Isolation trade-off of the shared loop: a bridged coroutine that blocks
    the loop (e.g. a synchronous call inside async code) now stalls every
    run's Awaits process-wide, not just its own run's.

    It has no settings, so it is a handler, not a factory (ADR-DOE-API-002):
    write ``await_handler(prog)`` or ``[await_handler, ...]``. The former call
    ``await_handler()`` answers the same handler with a DeprecationWarning for
    one release.
    """
    if isinstance(effect, Await):
        # Read when the first Await is answered (sys.modules afterwards): asyncio is not loaded
        # by importing doeff, and the scheduler module loads after this one.
        import asyncio

        from doeff_core_effects._scheduler import CreateExternalPromise, Wait

        ep = yield CreateExternalPromise(deadline=effect.deadline, source_alive=effect.source_alive)
        loop = _get_await_bridge_loop()

        # Wrapped only when the tally is on; the cancel path below keeps the bare coroutine.
        awaited = _StepTimedAwaitable(effect.coroutine) if _await_step_tally_enabled() else effect.coroutine

        async def run_coro():
            try:
                result = await awaited
            except BaseException as e:
                # Resolve the promise on EVERY exit — a swallowed
                # BaseException (e.g. asyncio.CancelledError) would
                # otherwise park the scheduler forever (#494).
                # Never re-raise here, not even KeyboardInterrupt or
                # SystemExit: asyncio would propagate it out of
                # run_forever and kill the SHARED loop thread, silently
                # hanging every other in-flight Await in the process.
                # ep.fail already delivers it to the run() caller.
                # The error goes without this bridge frame (_bridged_error).
                ep.fail(_bridged_error(e))
            else:
                # Boxed so the scheduler's promise table does not keep
                # the value after the hand-over (_AwaitedValue).
                ep.complete(_AwaitedValue(result))

        fut = asyncio.run_coroutine_threadsafe(run_coro(), loop)
        fut.add_done_callback(_observe_await_bridge_future)
        # Thread-safe: schedules the bridge task's cancel on the loop.
        ep.on_cancel(functools.partial(_cancel_await_bridge, fut, loop, effect.coroutine))
        box = yield Wait(ep.future)
        return (yield Transfer(k, box.take()))
    yield Pass(effect, k)


await_handler: FormerFactoryHandler = _former_factory_handler(_await_handler, "await_handler")


@do
def _await_step_tally_handler(effect: AwaitStepTallyEffect, k):
    """Answers the effects that turn the Await bridge's per-coroutine step tally on and off
    (``doeff_core_effects._await_tally_effects``). Stateless and needs no other handler: the book
    and the switch are the process's, next to the bridge loop that fills them."""
    if isinstance(effect, OpenAwaitStepTally):
        _set_await_step_tally(True)
        return (yield Transfer(k, AwaitStepTallyBook(take=_take_await_step_tally)))
    if isinstance(effect, CloseAwaitStepTally):
        _set_await_step_tally(False)
        return (yield Transfer(k, None))
    yield Pass(effect, k)


await_step_tally_handler: ProgramHandler = _named_handler(_await_step_tally_handler, "await_step_tally_handler")


def lazy_ask(env: Mapping[Any, Any] | None = None, *, strict: bool = False) -> ProgramHandler:  # noqa: PLR0915 - baseline cleanup keeps existing control flow unchanged
    """Lazy Ask handler — replaces reader per SPEC-EFF-001.

    Handles Ask, Local, and lazy program evaluation. Takes env directly —
    no separate reader handler needed.

    Ask resolution order:
    1. Local overrides (from active Local scopes)
    2. Base env (passed to lazy_ask())
    3. Miss behavior:
       - strict=False (default): ``Pass(effect, k)`` — delegate to outer
         handler so composition like ``(lazy-ask (env-var-ask ...))`` works.
       - strict=True: ``TransferThrow(KeyError)`` — legacy behavior when you
         want the handler to be authoritative and loud about misses.

    If the resolved value is a Program (any DoExpr node — Expand, Perform,
    Pure, etc.), it is evaluated lazily with caching. Concurrent asks for
    the same key coordinate via per-key semaphore.

    Local creates a new handler scope with merged env/overrides and an
    isolated scope cache for override-dependent entries.

    Cache isolation:
    - shared_cache: entries whose deps don't intersect any active override keys.
      Shared across all scopes and spawned tasks.
    - scope_cache: per-Local entries whose deps intersect override keys.
      Isolated per Local scope; tasks spawned inside the same scope share it.

    Requires scheduler (for semaphores) to be installed as an outer handler.
    """
    _refuse_program("lazy_ask", env, "the env")
    if env is None:
        env = {}

    from doeff import Program
    from doeff.handler_utils import get_inner_handlers
    from doeff_core_effects._scheduler import (
        AcquireSemaphore,
        CreateSemaphore,
        ReleaseSemaphore,
    )

    shared_cache = {}       # key → value (override-independent entries)
    shared_deps = {}        # key → frozenset of dep keys
    eval_stack = []         # stack of dep-tracking sets for nested evals
    sems = {}               # key → Semaphore handle

    def _make_handler(effective_env, override_keys=frozenset()):  # noqa: PLR0915 - baseline cleanup keeps existing control flow unchanged
        """Create a handler with the given effective env (base + overrides)."""
        scope_cache = {}    # key → value (override-dependent, isolated per scope)
        scope_deps = {}     # key → frozenset of dep keys

        def _cache_lookup(key):
            """Check scope cache, then shared cache (validated against overrides)."""
            if key in scope_cache:
                return scope_cache[key], scope_deps.get(key, frozenset())
            if key in shared_cache:
                deps = shared_deps.get(key, frozenset())
                if not (deps & override_keys):
                    return shared_cache[key], deps
            return None, None

        def _cache_store(key, value, deps):
            """Store in scope or shared cache based on override dependency."""
            if deps & override_keys:
                scope_cache[key] = value
                scope_deps[key] = deps
            else:
                shared_cache[key] = value
                shared_deps[key] = deps

        @do
        def handler(effect: Ask | Local, k):  # noqa: PLR0911, PLR0912, PLR0915 - baseline cleanup keeps existing control flow unchanged
            if isinstance(effect, Ask):
                # Track as dependency if inside a lazy evaluation
                if eval_stack:
                    eval_stack[-1].add(effect.key)

                # Resolve from effective env (overrides + base)
                if effect.key in effective_env:
                    raw = effective_env[effect.key]
                else:
                    if strict:
                        return (yield TransferThrow(
                            k, MissingEnvKeyError(effect.key, tuple(effective_env))
                        ))
                    # Forward to outer handler so env-var-ask (or other
                    # fallback handlers) can resolve the key.
                    yield Pass(effect, k)
                    return None

                # Plain value — resume directly
                if not isinstance(raw, Program):
                    return (yield Transfer(k, raw))

                # Cache lookup (scope then shared)
                cached_val, cached_dep = _cache_lookup(effect.key)
                if cached_val is not None:
                    if eval_stack:
                        eval_stack[-1].update(cached_dep)
                    return (yield Transfer(k, cached_val))

                # Create per-key semaphore on first lazy access
                if effect.key not in sems:
                    sem = yield CreateSemaphore(1)
                    sems[effect.key] = sem

                yield AcquireSemaphore(sems[effect.key])

                # Double-check after acquiring
                cached_val, cached_dep = _cache_lookup(effect.key)
                if cached_val is not None:
                    yield ReleaseSemaphore(sems[effect.key])
                    if eval_stack:
                        eval_stack[-1].update(cached_dep)
                    return (yield Transfer(k, cached_val))

                # Evaluate the program under this handler so effects
                # flow through lazy_ask and see the current env.
                # Reinstall inner handlers (between lazy_ask and the
                # Ask source) so the lazy Program's effects are handled.
                inner_hs = yield get_inner_handlers(k)
                wrapped = raw
                for h in inner_hs:
                    wrapped = reinstaller(h)(wrapped)
                eval_stack.append(set())
                error = None
                value = None
                try:
                    value = yield _program_handler(handler)(wrapped)
                except Exception as e:
                    error = e

                deps = frozenset(eval_stack.pop() if eval_stack else set())
                yield ReleaseSemaphore(sems[effect.key])

                if error is not None:
                    return (yield TransferThrow(k, error))

                _cache_store(effect.key, value, deps)
                if eval_stack:
                    eval_stack[-1].update(deps)
                return (yield Transfer(k, value))

            elif isinstance(effect, Local):
                # Create a new handler with merged env and fresh scope cache
                merged = {**effective_env, **effect.env}
                merged_overrides = override_keys | frozenset(effect.env.keys())
                inner_handler = _make_handler(merged, merged_overrides)

                # Reinstall inner handlers so effects from the Local
                # body flow through handlers between lazy_ask and the
                # Local call site.
                inner_hs = yield get_inner_handlers(k)
                prog = effect.program
                for h in inner_hs:
                    prog = reinstaller(h)(prog)

                error = None
                inner_result = None
                try:
                    inner_result = yield inner_handler(prog)
                except Exception as e:
                    error = e

                if error is not None:
                    return (yield TransferThrow(k, error))
                return (yield Transfer(k, inner_result))

            yield Pass(effect, k)

        return _program_handler(handler)

    return _make_handler(dict(env))


def env_var_ask(*, prefix: str = "DOEFF_") -> ProgramHandler:
    """Ask handler backed by ``os.environ``.

    Contract
    --------
    Each ``Ask(key)`` looks up ``os.environ[prefix + key]`` on every call.

    - Missing → ``Pass(effect, k)`` (forward to outer handler).
    - Plain string → resume directly, no caching.
    - ``"{module.path}"`` → import the symbol on every Ask.
      If it's a Program, evaluate it with the current inner handlers
      reinstalled so recursive Ask resolves naturally, then cache the
      resolved value keyed on ``(ask_key, raw_env_value)``. A change to
      the env var's raw string invalidates the cache.
      Otherwise resume with the imported object verbatim.

    Concurrency
    -----------
    A per-key semaphore ensures that concurrent Asks for the same lazy
    Program evaluate it only once — matching ``lazy_ask``'s semantics.

    The handler never calls ``strict=True``-style throws; unresolved keys
    always flow through to outer handlers (or Unhandled).
    """
    import os

    from doeff import Program
    from doeff.cli.run_services import import_symbol
    from doeff.handler_utils import get_inner_handlers
    from doeff_core_effects._scheduler import (
        AcquireSemaphore,
        CreateSemaphore,
        ReleaseSemaphore,
    )

    # cache[key] = (raw_env_value, resolved_value)
    cache: dict = {}
    sems: dict = {}

    @do
    def handler(effect: Ask, k):  # noqa: PLR0911 - baseline cleanup keeps existing control flow unchanged
        if not isinstance(effect, Ask):
            yield Pass(effect, k)
            return None

        env_key = f"{prefix}{effect.key}"
        raw = os.environ.get(env_key)
        if raw is None:
            yield Pass(effect, k)
            return None

        # Plain string — no caching, always fresh.
        if not (raw.startswith("{") and raw.endswith("}")):
            return (yield Transfer(k, raw))

        # {module.path} — cache with raw-value invalidation.
        cached = cache.get(effect.key)
        if cached is not None and cached[0] == raw:
            return (yield Transfer(k, cached[1]))

        # Per-key semaphore serialises concurrent evals.
        if effect.key not in sems:
            sems[effect.key] = yield CreateSemaphore(1)
        yield AcquireSemaphore(sems[effect.key])

        # Double-check after acquiring the semaphore.
        cached = cache.get(effect.key)
        if cached is not None and cached[0] == raw:
            yield ReleaseSemaphore(sems[effect.key])
            return (yield Transfer(k, cached[1]))

        try:
            path = raw[1:-1].strip()
            value = import_symbol(path)
            # If the imported symbol is a zero-arg factory (typical for @do
            # functions), call it to produce the Program. A value that's
            # already a Program is used verbatim.
            if (
                not isinstance(value, Program)
                and callable(value)
                and not isinstance(value, type)
            ):
                try:
                    maybe_program = value()
                except TypeError:
                    maybe_program = value
                value = maybe_program
            if isinstance(value, Program):
                inner_hs = yield get_inner_handlers(k)
                wrapped = value
                for h in inner_hs:
                    wrapped = reinstaller(h)(wrapped)
                resolved = yield wrapped
            else:
                resolved = value
            cache[effect.key] = (raw, resolved)
        except Exception as e:
            yield ReleaseSemaphore(sems[effect.key])
            return (yield TransferThrow(k, e))

        yield ReleaseSemaphore(sems[effect.key])
        return (yield Transfer(k, resolved))

    return _program_handler(handler)
