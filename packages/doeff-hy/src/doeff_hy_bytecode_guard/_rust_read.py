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
    def snapshot(self) -> dict[str, int]:
        """Answer the fallback counts by reason, copied."""
        return dict(self.counts)

    @_locked
    def count(self, reason: str) -> None:
        """Add one fallback for ``reason``."""
        self.counts[reason] += 1


@dataclasses.dataclass
class _Binding:
    """The importer binding of this process, whose hooks count their fallbacks in one tally."""

    tally: _Tally
    # A missing key means Hy has not loaded yet. None means explicitly disabled.
    hooks: "dict[str, _Importer | None]" = dataclasses.field(default_factory=dict)

    def owns(self) -> bool:
        """Answer whether this guard's hook is the binding ``hy.importer`` has now."""
        module = sys.modules.get("hy.importer")
        current = self.hooks.get(_BINDING_NAME)
        return current is not None and module is not None and vars(module).get(_BINDING_NAME) is current

    @_locked
    def bind(self, importer: ModuleType) -> None:
        """Replace ``importer.read_many`` with a hook that captures it unless this guard's hook is already there."""
        if not self.owns():
            hook = _Importer(importer.read_many, _native_reading(), self.tally)
            self.hooks[_BINDING_NAME] = hook
            importer.read_many = hook

    @_locked
    def release(self) -> None:
        """Put back the captured binding when this guard owns it, after which it is not installed again automatically."""
        hook = self.hooks.get(_BINDING_NAME)
        if hook is not None and self.owns():
            import hy.importer

            hy.importer.read_many = hook.original
        self.hooks[_BINDING_NAME] = None


_guard = _Binding(_Tally())


def fallback_counts() -> dict[str, int]:
    """Cumulative importer fallbacks in this process, by reason."""
    return _guard.tally.snapshot()


def identifier_cache_info():
    """Expose the same cache statistics as functools.lru_cache."""
    from doeff_hy_bytecode_guard import _rust_models

    return _rust_models.identifier_cache_info()


def installed() -> bool:
    """Whether this guard owns the importer's read_many binding."""
    return _guard.owns()


def install_if_hy_loaded() -> None:
    """Retry after partial imports, without loading Hy at interpreter startup."""
    if _guard.hooks:
        return
    importer = sys.modules.get("hy.importer")
    if importer is not None and "read_many" in vars(importer):
        install()


def install() -> bool:
    """Install once. Even when disabled, count files passed through to Hy."""
    import hy.importer

    _guard.bind(hy.importer)
    return True


def uninstall() -> None:
    """Restore the captured binding and suppress automatic reinstallation."""
    _guard.release()


def _verified_hy() -> bool:
    """Answer whether the loaded Hy is the version whose reading the Rust rows were verified against."""
    import hy

    return hy.__version__ == _tree_rebuild.VERIFIED_HY_VERSION


@dataclasses.dataclass(frozen=True)
class _Unavailable:
    """The reading of a process that has no Rust extension to use."""

    def attempt(self, stream, filename: str, reader, skip_shebang: bool):
        """Answer no result and the reason the original must read: ``version`` for an unverified Hy, else ``missing``."""
        return ("missing" if _verified_hy() else "version"), None


@dataclasses.dataclass(frozen=True)
class _Native:
    """The Rust extension with the plain Hy reader its callers' readers are compared to."""

    extension: ModuleType
    plain: object

    def attempt(self, stream, filename: str, reader, skip_shebang: bool):
        """Answer ``(reason, result)``: the Lazy of the Rust read with an empty reason, or no result and the reason the original must read."""
        reason = self._unsupported(stream, reader, skip_shebang)
        if reason:
            return reason, None
        try:
            return self._build(stream, filename, reader)
        except Exception as error:
            # Let Hy diagnose invalid input lazily at its original source location.
            return "model_" + type(error).__name__, None

    def _accepts(self, reader: object) -> bool:
        """Answer whether ``reader`` reads exactly like the plain reader, so the Rust rows are what it would have read."""
        plain = self.plain
        return not (
            type(reader) is not type(plain)
            or reader.bracketed_templates  # type: ignore[attr-defined]
            or reader.reader_table != plain.reader_table  # type: ignore[attr-defined]
            or reader.ends_ident != plain.ends_ident  # type: ignore[attr-defined]
            or reader.reader_macros != plain.reader_macros  # type: ignore[attr-defined]
        )

    def _unsupported(self, stream, reader, skip_shebang: bool) -> str:
        """Answer the reason this call cannot be read by Rust, or an empty string when it can."""
        if not _verified_hy():
            return "version"
        if type(stream) is not str:
            return "stream"
        if reader is not None and not self._accepts(reader):
            return "reader"
        if not skip_shebang and stream.startswith("#!"):
            return "issues"
        return ""

    def _build(self, stream: str, filename: str, reader):
        """Read ``stream`` with the Rust extension and answer ``(reason, Lazy)``, where a non-empty reason means Rust refused the source."""
        from hy.models import Lazy
        from hy.reader import HyReader

        from doeff_hy_bytecode_guard._rust_models import build_forms

        # Preserve the original source on Lazy and the line numbers after a shebang.
        source = "\n" + stream.partition("\n")[2] if stream.startswith("#!") else stream
        reason, rows = self.extension.read_forms(source)
        if reason:
            return reason, None
        active = HyReader() if reader is None else reader
        result = Lazy(iter(build_forms(rows, stream, filename, active)))
        result.source = stream
        result.filename = filename
        result.reader = active
        return "", result


def _native_reading() -> "_Native | _Unavailable":
    """Answer the Rust extension with the plain reader, or the unavailable reading when Hy is not the verified version or the optional wheel is missing or incompatible."""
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

    def __call__(self, stream, filename="<string>", reader=None, skip_shebang=False):
        """Answer like ``hy.importer.read_many``, counting the reason whenever the original had to answer."""
        reason, result = self.reading.attempt(stream, filename, reader, skip_shebang)
        if result is not None:
            return result
        self.tally.count(reason)
        return self.original(stream, filename=filename, reader=reader, skip_shebang=skip_shebang)


def reader_counts() -> Counter[str]:
    """Snapshot for the precompiler. Never import model helpers on cache hits."""
    counts = Counter(fallback_counts())
    counts["fallback"] = counts.total()
    if "doeff_hy_bytecode_guard._rust_models" in sys.modules:
        info = identifier_cache_info()
        counts.update(hits=info.hits, misses=info.misses)
    return counts
