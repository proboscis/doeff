"""Optional fast path for the importer only (ADR-DOE-HY-008 R7).

Do not import Hy from the startup .pth. Keep the public reader lazy: a reader
macro can change how subsequent forms are parsed. Only the importer's plain,
verified reader and a whole file accepted by the indexer may use the fast path.
"""

import sys
from _thread import RLock
from collections import Counter
from collections.abc import Callable

from doeff_hy_bytecode_guard import _tree_rebuild

_lock = RLock()
_counts: Counter[str] = Counter()
# A missing key means Hy has not loaded yet. None means explicitly disabled.
_binding: dict[str, "_Importer | None"] = {}


def fallback_counts() -> dict[str, int]:
    """Cumulative importer fallbacks in this process, by reason."""
    with _lock:
        return dict(_counts)


def identifier_cache_info():
    """Expose the same cache statistics as functools.lru_cache."""
    from doeff_hy_bytecode_guard import _rust_models

    return _rust_models.identifier_cache_info()


def installed() -> bool:
    """Whether this guard owns the importer's read_many binding."""
    module = sys.modules.get("hy.importer")
    current = _binding.get("read_many")
    return current is not None and module is not None and vars(module).get("read_many") is current


def install_if_hy_loaded() -> None:
    """Retry after partial imports, without loading Hy at interpreter startup."""
    if _binding:
        return
    importer = sys.modules.get("hy.importer")
    if importer is not None and "read_many" in vars(importer):
        install()


def install() -> bool:
    """Install once. Even when disabled, count files passed through to Hy."""
    import hy.importer

    with _lock:
        if not installed():
            hook = _Importer(hy.importer.read_many)
            _binding["read_many"] = hook
            hy.importer.read_many = hook
        return True


def uninstall() -> None:
    """Restore the captured binding and suppress automatic reinstallation."""
    with _lock:
        hook = _binding.get("read_many")
        if hook is not None and installed():
            import hy.importer

            hy.importer.read_many = hook.original
        _binding["read_many"] = None


class _Importer:
    """One binding captures its original function, even across a later reinstall."""

    def __init__(self, original: Callable) -> None:
        import hy

        self.original = original
        self.extension = None
        if hy.__version__ != _tree_rebuild.VERIFIED_HY_VERSION:
            return
        try:
            import doeff_hy_reader
        except ImportError:
            return  # Optional wheel missing or incompatible with this interpreter.
        from hy.reader import HyReader

        self.default = HyReader()
        self.extension = doeff_hy_reader

    def _unsupported(self, stream, reader, skip_shebang: bool) -> str:
        import hy

        if hy.__version__ != _tree_rebuild.VERIFIED_HY_VERSION:
            return "version"
        if self.extension is None:
            return "missing"
        if type(stream) is not str:
            return "stream"
        if reader is not None and (
            type(reader) is not type(self.default)
            or reader.bracketed_templates
            or reader.reader_table != self.default.reader_table
            or reader.ends_ident != self.default.ends_ident
            or reader.reader_macros != self.default.reader_macros
        ):
            return "reader"
        if not skip_shebang and stream.startswith("#!"):
            return "issues"
        return ""

    def __call__(self, stream, filename="<string>", reader=None, skip_shebang=False):
        reason = self._unsupported(stream, reader, skip_shebang)
        if not reason:
            try:
                reason, result = self._build(stream, filename, reader)
            except Exception as error:
                # Let Hy diagnose invalid input lazily at its original source location.
                reason = "model_" + type(error).__name__
            else:
                if not reason:
                    return result
        with _lock:
            _counts[reason] += 1
        return self.original(stream, filename=filename, reader=reader, skip_shebang=skip_shebang)

    def _build(self, stream: str, filename: str, reader):
        from hy.models import Lazy
        from hy.reader import HyReader

        from doeff_hy_bytecode_guard._rust_models import build_forms

        # Preserve the original source on Lazy and the line numbers after a shebang.
        source = "\n" + stream.partition("\n")[2] if stream.startswith("#!") else stream
        reason, rows = self.extension.read_forms(source)
        if reason:
            return reason, None
        active = HyReader() if reader is None else reader
        forms = build_forms(rows, stream, filename, active)
        result = Lazy(iter(forms))
        result.source = stream
        result.filename = filename
        result.reader = active
        return "", result


def reader_counts() -> Counter[str]:
    """Snapshot for the precompiler. Never import model helpers on cache hits."""
    counts = Counter(fallback_counts())
    counts["fallback"] = counts.total()
    if "doeff_hy_bytecode_guard._rust_models" in sys.modules:
        info = identifier_cache_info()
        counts.update(hits=info.hits, misses=info.misses)
    return counts
