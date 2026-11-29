"""
The @do decorator — converts a generator function into a program factory.

    @do
    def my_program(x) -> EffectGenerator[int]:
        result = yield some_effect
        return result + x

    prog = my_program(42)  # returns Program[int] (not executed yet)
    result = run(prog)     # execute
"""
import ast
import inspect
import tokenize
import warnings
from collections.abc import Callable, Generator
from functools import partial
from textwrap import dedent
from types import FunctionType, MethodType
from typing import Any, Never, ParamSpec, TypeVar, overload

from doeff_vm import DoFunction

from doeff._named import wrapped_as
from doeff.program import Expand

P = ParamSpec("P")
_E = TypeVar("_E")
_T = TypeVar("_T")


class _ResumeYieldAnalysis(ast.NodeVisitor):
    def __init__(self, source_start_line: int) -> None:
        self.source_start_line = source_start_line
        self.function_depth = 0
        self.protected_depth = 0
        self.tail_resume_lines: set[int] = set()
        self.non_tail_resume_lines: set[int] = set()

    def visit_FunctionDef(self, node: ast.FunctionDef) -> None:
        if self.function_depth > 0:
            return
        self.function_depth += 1  # noqa: DOEFF002 - int counter, not a mutable container
        self._visit_statement_block(node.body)
        self.function_depth -= 1

    def visit_AsyncFunctionDef(self, node: ast.AsyncFunctionDef) -> None:
        if self.function_depth > 0:
            return
        self.function_depth += 1
        self._visit_statement_block(node.body)
        self.function_depth -= 1

    def visit_Return(self, node: ast.Return) -> None:
        if (
            self.protected_depth == 0
            and isinstance(node.value, ast.Yield)
            and _is_resume_call(node.value.value)
        ):
            self.tail_resume_lines.update(self._absolute_lines(node.value))
            return
        self.generic_visit(node)

    def visit_Yield(self, node: ast.Yield) -> None:
        if _is_resume_call(node.value):
            self.non_tail_resume_lines.add(self._absolute_line(node))
        self.generic_visit(node)

    def visit_If(self, node: ast.If) -> None:
        self.visit(node.test)
        self._visit_statement_block(node.body)
        self._visit_statement_block(node.orelse)

    def visit_For(self, node: ast.For) -> None:
        self.visit(node.target)
        self.visit(node.iter)
        self._visit_statement_block(node.body)
        self._visit_statement_block(node.orelse)

    def visit_AsyncFor(self, node: ast.AsyncFor) -> None:
        self.visit(node.target)
        self.visit(node.iter)
        self._visit_statement_block(node.body)
        self._visit_statement_block(node.orelse)

    def visit_While(self, node: ast.While) -> None:
        self.visit(node.test)
        self._visit_statement_block(node.body)
        self._visit_statement_block(node.orelse)

    def visit_Try(self, node: ast.Try) -> None:
        self.protected_depth += 1  # noqa: DOEFF002 - int counter, not a mutable container
        self.generic_visit(node)
        self.protected_depth -= 1

    def visit_With(self, node: ast.With) -> None:
        self.protected_depth += 1
        self.generic_visit(node)
        self.protected_depth -= 1

    def visit_AsyncWith(self, node: ast.AsyncWith) -> None:
        self.protected_depth += 1
        self.generic_visit(node)
        self.protected_depth -= 1

    def _absolute_line(self, node: ast.AST) -> int:
        lineno = int(getattr(node, "lineno", 0))
        return self.source_start_line + lineno - 1

    def _absolute_lines(self, node: ast.AST) -> range:
        lineno = int(getattr(node, "lineno", 0))
        end_lineno = int(getattr(node, "end_lineno", lineno))
        start = self._absolute_line(node)
        end = self.source_start_line + end_lineno - 1
        return range(start, end + 1)

    def _visit_statement_block(self, statements: list[ast.stmt]) -> None:
        index = 0
        while index < len(statements):
            if index + 1 < len(statements):
                yield_node = self._tail_assignment_resume_yield(
                    statements[index],
                    statements[index + 1],
                )
                if yield_node is not None:
                    self.tail_resume_lines.update(self._absolute_lines(yield_node))
                    index += 2
                    continue
            self.visit(statements[index])
            index += 1

    def _tail_assignment_resume_yield(
        self,
        first: ast.stmt,
        second: ast.stmt,
    ) -> ast.Yield | None:
        if self.protected_depth != 0:
            return None
        if not isinstance(second, ast.Return) or not isinstance(second.value, ast.Name):
            return None

        assigned_name: str | None = None
        assigned_value: ast.expr | None = None
        if isinstance(first, ast.Assign) and len(first.targets) == 1:
            target = first.targets[0]
            if isinstance(target, ast.Name):
                assigned_name = target.id
                assigned_value = first.value
        elif isinstance(first, ast.AnnAssign) and isinstance(first.target, ast.Name):
            assigned_name = first.target.id
            assigned_value = first.value

        if assigned_name != second.value.id or not isinstance(assigned_value, ast.Yield):
            return None
        if not _is_resume_call(assigned_value.value):
            return None
        return assigned_value


def _is_resume_call(node: ast.AST | None) -> bool:
    if not isinstance(node, ast.Call):
        return False
    return _call_leaf_name(node.func) in {"Resume", "ResumeThrow", "typed_resume"}


def _call_leaf_name(node: ast.AST) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return node.attr
    return None


# Keyed by (code object id via the object itself, non_tail).  `do()` is applied
# every time a handler/closure is CONSTRUCTED, which in Hy apps happens per
# handler instantiation (sometimes per request / per reconcile step) — without
# a cache every construction re-reads the source file and re-runs the CPython
# PEG parser.  Live incident 2026-07-04: a BFF serving ~114k requests spent
# essentially all its CPU inside ast.parse/getsourcelines from this diagnostic,
# starving the co-resident reconcile loop into wire timeouts.  The analysis
# depends only on the code object, so caching is behavior-identical (the
# non-tail warning fires once per code object instead of once per construction,
# which is strictly less noisy).
_RESUME_ANALYSIS_CACHE: dict[tuple[int, bool], tuple[int, ...]] = {}
_RESUME_ANALYSIS_CACHE_KEEPALIVE: list[Any] = []


def _analyze_resume_yields(fn: Callable[..., Any], *, non_tail: bool) -> tuple[int, ...]:  # noqa: DOEFF006 - immutable line-number set for IRStream
    # tail-resume analysis is purely a warning/diagnostic optimization. If we
    # cannot recover Python source for `fn` (e.g. Hy-defined handlers, lambdas
    # generated at runtime, frozen functions), silently skip — the runtime
    # behavior of the @do wrapper is unaffected.
    code = getattr(fn, "__code__", None)
    cache_key = None
    if code is not None:
        cache_key = (id(code), non_tail)
        cached = _RESUME_ANALYSIS_CACHE.get(cache_key)
        if cached is not None:
            return cached
        # Hy (and any non-.py) sources can never satisfy ast.parse — skip
        # before paying for the file read and the parse attempt.
        filename = getattr(code, "co_filename", "")
        if not filename.endswith(".py"):
            _RESUME_ANALYSIS_CACHE[cache_key] = ()
            _RESUME_ANALYSIS_CACHE_KEEPALIVE.append(code)
            return ()

    def _remember(result: tuple[int, ...]) -> tuple[int, ...]:  # noqa: DOEFF006 - same tuple as the cache value
        if cache_key is not None:
            _RESUME_ANALYSIS_CACHE[cache_key] = result
            # id(code) keys are only stable while the code object lives; keep
            # it alive so a recycled id cannot alias a different function.
            _RESUME_ANALYSIS_CACHE_KEEPALIVE.append(code)
        return result

    try:
        source_lines, start_line = inspect.getsourcelines(fn)
    except (OSError, TypeError, tokenize.TokenError, SyntaxError):
        return _remember(())

    try:
        module = ast.parse(dedent("".join(source_lines)))
    except (SyntaxError, ValueError):
        return _remember(())

    function_node = next(
        (
            node
            for node in ast.walk(module)
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and node.name == fn.__name__
        ),
        None,
    )
    if function_node is None:
        return _remember(())

    visitor = _ResumeYieldAnalysis(start_line)
    visitor.visit(function_node)
    if visitor.non_tail_resume_lines and not non_tail:
        sorted_lines = sorted(visitor.non_tail_resume_lines)
        lines = ", ".join(str(line) for line in sorted_lines)
        warnings.warn_explicit(
            "non-tail Resume/ResumeThrow in @do handler keeps the handler generator "
            "frame and its locals live until the resumed continuation returns; use "
            "@do(non_tail=True) to acknowledge this, or Transfer/TransferThrow when "
            f"the handler is done after resuming (line(s): {lines})",
            RuntimeWarning,
            fn.__code__.co_filename,
            sorted_lines[0],
        )

    return _remember(tuple(sorted(visitor.tail_resume_lines)))


# A generator function matches the overload above first (overloads are tried from the top), so the overload below
# only matches functions without yield. Python's types have no way to spell "a function that is not a generator",
# so pyright sees the two as overlapping — the order resolves the overlap
# (tests: tests/test_static_typing.py, packages/doeff-hy/tests/test_static_check_for_do.py).
@overload
def do(fn: Callable[P, Generator[_E, Any, _T]], /) -> Callable[P, Expand[_T, _E]]: ...  # pyright: ignore[reportOverlappingOverload]  # overlap resolved by order (comment above)


@overload
def do(fn: Callable[P, _T], /) -> Callable[P, Expand[_T, Never]]: ...


@overload
def do(
    *,
    non_tail: bool = False,
) -> Callable[[Callable[P, Generator[_E, Any, _T]]], Callable[P, Expand[_T, _E]]]: ...


def do(
    fn: Callable[P, Any] | None = None,
    /,
    *,
    non_tail: bool = False,
) -> Callable[P, Expand] | Callable[[Callable[P, Generator[Any, Any, Any]]], Callable[P, Expand]]:
    """Wrap a generator function so calling it returns a DoExpr tree.

    Typing: ``@do`` keeps the parameters, the effects and the result of the
    body. For ``def f(x: int) -> Generator[ReadShared | WriteShared, Any, bool]``,
    ``f`` is ``Callable[[int], Expand[bool, ReadShared | WriteShared]]``; a caller
    runs it with ``ok = yield from f(1)`` (``ok: bool``) and must itself declare
    ``ReadShared | WriteShared`` among the effects it yields. Yielding an effect
    that the body's annotation does not list is a type error.

    A function without ``yield`` is accepted too: the VM calls it and its return value
    becomes the program's value (``program_factory`` — ``DoFunction`` records whether ``fn``
    is a generator function), so ``f`` is ``Callable[P, Expand[T, Never]]``. This is the
    one type of ``do``: doeff-hy's type-check expansion (doeff_hy/_static_types.pyi) re-exports
    it instead of declaring a second ``do``, so a module that imports ``do`` as ``_doeff_do``
    itself (the for/do contract) does not give the name a second, different type.

    An ``async def`` function (a coroutine function or an async generator function) is a
    ``TypeError`` where ``@do`` is applied: calling it gives a coroutine or an async generator,
    which the VM would return as the value without awaiting it. The message says to write each
    ``await coro`` as ``yield Await(coro)`` and to run it as
    ``run(scheduled(await_handler(prog())))``.
    """

    def decorate(fn: Callable[P, Any]) -> Callable[P, Expand]:
        _refuse_async_function(fn)
        return program_factory(fn, _analyze_resume_yields(fn, non_tail=non_tail))

    if fn is None:
        return decorate

    return decorate(fn)


def _is_generator_function(fn: Callable[..., Any]) -> bool:
    """The answer of ``inspect.isgeneratorfunction(fn)`` — for a plain function, read the code flags directly.

    ``@do`` is also applied to handler closures on every call (handlers built per instance — measured at 1,811 times
    in one test). ``inspect.isgeneratorfunction`` unwraps partialmethod, method and partial before reading the same
    flag, so for a plain function with nothing to unwrap (its type is exactly ``FunctionType`` and it has no
    partialmethod mark ``__partialmethod__``) the answer is the same. Anything else is left to ``inspect``.
    """
    if type(fn) is FunctionType and "__partialmethod__" not in fn.__dict__:
        return bool(fn.__code__.co_flags & inspect.CO_GENERATOR)
    return inspect.isgeneratorfunction(fn)


def _refuse_async_function(fn: Callable[..., Any]) -> None:
    """Make an ``async def`` function (a coroutine function or an async generator function) a TypeError where
    ``@do`` is applied.

    Calling one gives a coroutine or an async generator, which is not a program, so the VM returns it as the value —
    nobody awaits it, and the only sign was Python's "coroutine '…' was never awaited" warning (entry 13 of the
    error table). For a plain function the code flags are read directly, as in ``_is_generator_function``, so the
    decoration costs nothing more; anything else is left to ``inspect`` (which unwraps partial and method). The
    message is built only when the function is refused.
    """
    if type(fn) is FunctionType and "__partialmethod__" not in fn.__dict__:
        flags = fn.__code__.co_flags
        is_async_generator = bool(flags & inspect.CO_ASYNC_GENERATOR)
        is_coroutine = bool(flags & inspect.CO_COROUTINE)
    else:
        is_async_generator = inspect.isasyncgenfunction(fn)
        is_coroutine = inspect.iscoroutinefunction(fn)
    if is_async_generator:
        raise TypeError(_async_function_message(fn, async_generator=True))
    if is_coroutine:
        raise TypeError(_async_function_message(fn, async_generator=False))


def _async_function_message(fn: Callable[..., Any], *, async_generator: bool) -> str:
    """The message for an ``async def`` function ``fn`` that ``@do`` refused — it shows how to write
    ``yield Await(coro)`` and the one ``run`` line that installs ``await_handler`` inside ``scheduled()`` (the same
    form as the handler table of the README and the UnhandledEffect hint)."""
    target: object = fn
    while isinstance(target, partial):
        target = target.func
    name = target.__name__ if isinstance(target, (FunctionType, MethodType)) else repr(target)
    required = [
        parameter
        for parameter in inspect.signature(fn).parameters.values()
        if parameter.default is parameter.empty
        and parameter.kind not in (parameter.VAR_POSITIONAL, parameter.VAR_KEYWORD)
    ]
    call = f"{name}(...)" if required else f"{name}()"
    if async_generator:
        what = (
            "an async generator function (async def with yield), so calling it would return "
            "an async generator, not a program. Make it a plain def that keeps its yields and"
        )
    else:
        what = (
            "an async def function, so calling it would return a coroutine that nothing "
            "awaits, not a program. Make it a plain def and"
        )
    return (
        f"@do cannot wrap {name!r}: it is {what} write each await as a yield of Await: "
        "value = yield Await(coro) instead of value = await coro (Await from doeff). Await is "
        "handled by await_handler, which needs scheduled outside it: "
        f"run(scheduled(await_handler({call}))) (await_handler from "
        "doeff_core_effects._handlers, scheduled from doeff_core_effects._scheduler)."
    )


def program_factory(
    fn: Callable[P, Any],
    tail_resume_lines: tuple[int, ...],  # noqa: DOEFF006 - immutable line-number set for IRStream
) -> Callable[P, Expand[Any]]:
    """The runtime shape shared by ``@do`` and ``@effectful``.

    Calling the result builds one ``Call`` node (an ``Expand``) holding the definition and
    the arguments; the VM calls ``fn`` and runs the generator it returns (a non-generator
    result becomes the program's value). The definition (``DoFunction``) is built once
    here, so a call allocates a single node — not the ``Expand(Apply(Pure(Callable(thunk))))``
    chain and its closure. The node is built by the definition's
    ``make_call`` (a method called with vectorcall), not the ``Call`` constructor: no
    argument tuple for the constructor and no ``tp_new`` dispatch per call (#2817).
    """
    definition = DoFunction(fn, list(tail_resume_lines), _is_generator_function(fn))
    make_call = definition.make_call

    def wrapper(*args: P.args, **kwargs: P.kwargs) -> Expand[Any]:
        """(documentation given at run time by doeff._named)"""
        return make_call(args, kwargs)

    # Named as fn when it is made, not by writing its names after (doeff._named: a write of a
    # function's names stalls the scheduler thread on the free-threaded build, and @do runs at
    # run time for every def decorated inside a call).
    wrapper = wrapped_as(wrapper, fn)
    # Installed as a handler, the VM calls `fn` directly and runs the generator as
    # the handler's stream (same end state as evaluating the Expand above, without
    # building it per effect) — doeff_vm._effect_types.handler_spec.
    # wrapped_as copied fn.__dict__; a spec cached on fn (double @do) must not describe us.
    wrapper.__dict__.pop("__doeff_handler_spec__", None)
    wrapper.__doeff_generator_function__ = fn  # type: ignore[attr-defined]
    wrapper.__doeff_tail_resume_lines__ = tail_resume_lines  # type: ignore[attr-defined]
    return wrapper

