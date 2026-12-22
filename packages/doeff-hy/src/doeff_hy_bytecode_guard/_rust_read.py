"""Optional fast path for the importer only (ADR-DOE-HY-008 R7).

Do not import Hy from the startup .pth. Keep the public reader lazy: a reader
macro can change how subsequent forms are parsed. Only the importer's plain,
verified reader and a whole file accepted by the indexer may use the fast path.
"""

import dataclasses
import functools
import sys
from _thread import RLock
from collections import Counter
from collections.abc import Callable
from types import ModuleType

from doeff_hy_bytecode_guard import _tree_rebuild

#: The name of the binding this guard owns in ``hy.importer``.
_BINDING_NAME = "read_many"


_LOCK = RLock()


def _locked(method):
    """Make ``method`` run under the one lock that guards the importer binding and the counts."""

    @functools.wraps(method)
    def locked(*args, **kwargs):
        with _LOCK:
            return method(*args, **kwargs)

    return locked


@dataclasses.dataclass
class _Tally:
    """The fallbacks counted in this process, by reason."""

    counts: Counter[str] = dataclasses.field(default_factory=Counter)

    @_locked
    def count(self, reason: str) -> None:
        """Add one fallback for ``reason``."""
        self.counts[reason] += 1


@dataclasses.dataclass(frozen=True)
class _Unbound:
    """Hy's importer has not been bound yet: the first install, or the retry once Hy is loaded, binds it."""


@dataclasses.dataclass(frozen=True)
class _Bound:
    """``hook`` was put in place of ``hy.importer.read_many`` (and holds the original it captured)."""

    hook: "_Importer"


@dataclasses.dataclass(frozen=True)
class _Disabled:
    """Uninstalled on purpose: only an explicit install binds again, never the automatic retry."""


#: The state of the one binding this guard owns, ``hy.importer.read_many``.
_BindingState = _Unbound | _Bound | _Disabled


@dataclasses.dataclass
class _Binding:
    """The importer binding of this process, whose hooks count their fallbacks in one tally."""

    tally: _Tally
    mut_state: _BindingState

    def awaits_hy(self) -> bool:
        """Answer whether nothing has bound the importer nor disabled it yet, so a loaded Hy is still to be bound."""
        match self.mut_state:
            case _Unbound():
                return True
            case _Bound() | _Disabled():
                return False

    def owns(self) -> bool:
        """Answer whether this guard's hook is the binding ``hy.importer`` has now."""
        match self.mut_state:
            case _Bound(hook):
                module = sys.modules.get("hy.importer")
                return module is not None and vars(module).get(_BINDING_NAME) is hook
            case _Unbound() | _Disabled():
                return False

    def bind(self, importer: ModuleType) -> None:
        """Replace ``importer.read_many`` with a hook that captures it, leaving the state bound to that hook."""
        hook = _Importer.over(importer.read_many, self.tally)
        self.mut_state = _Bound(hook)
        importer.read_many = hook

    def release(self) -> None:
        """Put back the captured binding when this guard owns it and leave the state disabled, so it is not installed again automatically."""
        match self.mut_state:
            case _Bound(hook) if self.owns():
                import hy.importer

                hy.importer.read_many = hook.original
            case _Bound() | _Unbound() | _Disabled():
                pass
        self.mut_state = _Disabled()


_guard = _Binding(_Tally(), _Unbound())


@_locked
def fallback_counts() -> dict[str, int]:
    """Cumulative importer fallbacks in this process, by reason."""
    return dict(_guard.tally.counts)


def identifier_cache_info():
    """Expose the same cache statistics as functools.lru_cache."""
    from doeff_hy_bytecode_guard import _rust_models

    return _rust_models.identifier_cache_info()


def installed() -> bool:
    """Whether this guard owns the importer's read_many binding."""
    return _guard.owns()


def install_if_hy_loaded() -> None:
    """Retry after partial imports, without loading Hy at interpreter startup."""
    if not _guard.awaits_hy():
        return
    importer = sys.modules.get("hy.importer")
    if importer is not None and "read_many" in vars(importer):
        install()


@_locked
def install() -> bool:
    """Install once. Even when disabled, count files passed through to Hy."""
    import hy.importer

    if not installed():
        _guard.bind(hy.importer)
    return True


@_locked
def uninstall() -> None:
    """Restore the captured binding and suppress automatic reinstallation."""
    _guard.release()


def _verified_hy() -> bool:
    """Answer whether the loaded Hy is one of the versions whose reading the Rust rows were verified against."""
    import hy

    return hy.__version__ in _tree_rebuild.VERIFIED_HY_VERSIONS


@dataclasses.dataclass(frozen=True)
class _Parsed:
    """The Rust read answered: ``lazy`` is what ``hy.importer.read_many`` answers."""

    lazy: object


@dataclasses.dataclass(frozen=True)
class _Fallback:
    """The original ``hy.importer.read_many`` must answer, for ``reason`` (the key the tally counts)."""

    reason: str


#: What one attempt of the Rust read answers: the result, or the reason the original reads instead.
_ReadAttempt = _Parsed | _Fallback


@dataclasses.dataclass(frozen=True)
class _ReadCall:
    """The arguments of one ``hy.importer.read_many`` call, which the original answers with the same arguments when the Rust read does not."""

    stream: object
    filename: str
    reader: object
    skip_shebang: bool

    def keeps_shebang(self) -> bool:
        """Answer whether the stream starts with a ``#!`` line Hy is not told to skip (Hy then reads it as a form, which the Rust rows do not)."""
        return not self.skip_shebang and str(self.stream).startswith("#!")

    def answered_by(self, original: Callable) -> object:
        """Answer what ``original`` answers for these arguments."""
        return original(
            self.stream, filename=self.filename, reader=self.reader, skip_shebang=self.skip_shebang
        )


@dataclasses.dataclass(frozen=True)
class _Readable:
    """A call the Rust read may answer: ``source`` is the ``str`` stream it reads."""

    source: str


@dataclasses.dataclass(frozen=True)
class _Unavailable:
    """The reading of a process that has no Rust extension to use."""

    def attempt(self, call: _ReadCall) -> _ReadAttempt:
        """Answer the fallback of ``call`` with its reason: ``version`` for an unverified Hy, else ``missing``."""
        return _Fallback("missing" if _verified_hy() else "version")


def _accepts(plain: object, reader: object) -> bool:
    """Answer whether ``reader`` reads exactly like the ``plain`` reader, so the Rust rows are what it would have read."""
    return not (
        type(reader) is not type(plain)
        or reader.bracketed_templates  # type: ignore[attr-defined]
        or reader.reader_table != plain.reader_table  # type: ignore[attr-defined]
        or reader.ends_ident != plain.ends_ident  # type: ignore[attr-defined]
        or reader.reader_macros != plain.reader_macros  # type: ignore[attr-defined]
    )


def _screen(plain: object, call: _ReadCall) -> "_Readable | _Fallback":
    """Answer the readable ``str`` source of ``call``, or the fallback with the reason Rust cannot read it (``version``, ``stream``, ``reader`` or ``issues``)."""
    if not _verified_hy():
        return _Fallback("version")
    if type(call.stream) is not str:
        return _Fallback("stream")
    if call.reader is not None and not _accepts(plain, call.reader):
        return _Fallback("reader")
    if call.keeps_shebang():
        return _Fallback("issues")
    return _Readable(call.stream)


def _read_lazy(extension: ModuleType, stream: str, filename: str, reader) -> _ReadAttempt:
    """Answer the ``Lazy`` of the models the Rust ``extension`` read from ``stream`` (with Hy's ``source``, ``filename`` and ``reader`` on it), or the fallback with the reason Rust refused the source (what the model building raises propagates)."""
    from hy.models import Lazy
    from hy.reader import HyReader

    from doeff_hy_bytecode_guard._rust_models import build_forms

    # Preserve the original source on Lazy and the line numbers after a shebang.
    source = "\n" + stream.partition("\n")[2] if stream.startswith("#!") else stream
    reason, rows = extension.read_forms(source)
    if reason:
        return _Fallback(reason)
    active = HyReader() if reader is None else reader
    result = Lazy(iter(build_forms(rows, stream, filename, active)))
    result.source = stream
    result.filename = filename
    result.reader = active
    return _Parsed(result)


@dataclasses.dataclass(frozen=True)
class _Native:
    """The Rust extension with the plain Hy reader its callers' readers are compared to."""

    extension: ModuleType
    plain: object

    def attempt(self, call: _ReadCall) -> _ReadAttempt:
        """Answer the Rust read of ``call``, or the fallback with the reason the original must read (``model_<exception>`` when building the models raised)."""
        screened = _screen(self.plain, call)
        match screened:
            case _Fallback() as fallback:
                return fallback
            case _Readable(source):
                try:
                    return _read_lazy(self.extension, source, call.filename, call.reader)
                except Exception as error:
                    # Let Hy diagnose invalid input lazily at its original source location.
                    return _Fallback("model_" + type(error).__name__)


def _native_reading() -> "_Native | _Unavailable":
    """Answer the Rust extension with the plain reader, or the unavailable reading when Hy is not a verified version or the optional wheel is missing or incompatible."""
    if not _verified_hy():
        return _Unavailable()
    try:
        import doeff_hy_reader
    except ImportError:
        return _Unavailable()
    from hy.reader import HyReader

    return _Native(doeff_hy_reader, HyReader())


@dataclasses.dataclass(frozen=True)
class _Importer:
    """The replacement of ``hy.importer.read_many`` that answers from its reading when it can answer exactly and from the original otherwise."""

    original: Callable
    reading: "_Native | _Unavailable"
    tally: _Tally

    @classmethod
    def over(cls, original: Callable, tally: _Tally) -> "_Importer":
        """Answer the hook that captures ``original``, reading with the Rust extension when this process can use it."""
        return cls(original, _native_reading(), tally)

    def __call__(self, stream, filename="<string>", reader=None, skip_shebang=False):
        """Answer like ``hy.importer.read_many``, from the Rust read when it answered, else from the original after counting the fallback's reason in the tally."""
        call = _ReadCall(stream, filename, reader, skip_shebang)
        attempt = self.reading.attempt(call)
        match attempt:
            case _Parsed(lazy):
                return lazy
            case _Fallback(reason):
                self.tally.count(reason)
                return call.answered_by(self.original)


def reader_counts() -> Counter[str]:
    """Snapshot for the precompiler. Never import model helpers on cache hits."""
    counts = Counter(fallback_counts())
    counts["fallback"] = counts.total()
    if "doeff_hy_bytecode_guard._rust_models" in sys.modules:
        info = identifier_cache_info()
        counts.update(hits=info.hits, misses=info.misses)
    return counts
