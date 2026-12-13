"""Types for hy.errors (declarations for type checking — at runtime hy/errors.py is read; a stub for the part doeff-hy distributes).

hy has no type declarations (py.typed or stubs), and __init__.pyi re-exports `from hy import errors as errors`, so pyright strict
reported "Stub file not found for \"hy.errors\"" (reportMissingTypeStubs) when a module imported `hy.errors`. The exception hierarchy
and exception-formatting helpers of hy.errors are declared here.
"""

from contextlib import AbstractContextManager
from types import TracebackType

from hy.models import Object

class HyError(Exception): ...
class HyInternalError(HyError): ...

class HyLanguageError(HyError):
    """Errors caused by invalid use of the Hy language."""

    msg: str
    text: str | None
    filename: str | None
    lineno: int | None
    offset: int | None
    arrow_offset: int | None
    def __init__(
        self,
        message: str,
        expression: Object | None = None,
        filename: str | None = None,
        source: str | None = None,
        lineno: int = 1,
        colno: int = 1,
    ) -> None: ...
    def compute_lineinfo(
        self,
        expression: Object | None,
        filename: str | None,
        source: str | None,
        lineno: int,
        colno: int,
    ) -> None: ...
    def __str__(self) -> str: ...

class HyCompileError(HyInternalError): ...
class HyTypeError(HyLanguageError, TypeError): ...
class HyRequireError(HyLanguageError): ...
class HyMacroExpansionError(HyLanguageError): ...
class HyEvalError(HyLanguageError): ...
class HySyntaxError(HyLanguageError, SyntaxError): ...
class HyWrapperError(HyError, TypeError): ...

def hy_exc_filter(
    exc_type: type[BaseException] | None,
    exc_value: BaseException | None,
    exc_traceback: TracebackType | None,
) -> str: ...
def hy_exc_handler(
    exc_type: type[BaseException] | None,
    exc_value: BaseException | None,
    exc_traceback: TracebackType | None,
) -> None: ...
def filtered_hy_exceptions() -> AbstractContextManager[None]: ...
