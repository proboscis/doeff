"""An analysis answer kept on disk, reused while every module file it depends on has the same content.

A closure test (does a job's Program leave any effect unanswered under its foundation?) reads
hundreds of definitions and costs 1–7 s even with the expanded trees cached — spread over the
whole reader, so no single part is worth cutting (#1645). Its answer is a
function of what the analysis reads: the sources of the modules it follows, and the runtime values
(module attributes, handler marks, signatures, the foundation itself) that importing those modules
made. So the answer is stored with the module name and the content digest of the modules it depends
on (``_depended_modules``):

- the modules whose source the analysis read (``program_effects.reading_sources``) and the module of
  the analysis itself (``compute`` — the caller's code that runs the analyzer);
- and, from each of those, the modules its values were built from: its parent packages, the modules
  that define the values its namespace holds (a function's or class's module and the file of its
  code, an instance's class's module, the module a name is bound to, the macros a Hy module
  required), the modules its own code names (imports inside function bodies — the analysis follows
  them — and ``pkg.sub`` used through a bound ``pkg``), and the functions its functions wrap or close
  over — and so on from every module reached;
- except that the following stops at a module whose content was fixed when it was installed: a
  module of the standard library (or built into the interpreter) counts by the Python it runs on,
  which names the identity's directory already (``_place``), and a module of a distribution
  installed from a wheel (not editable — PEP 610's ``direct_url.json``) counts as that
  distribution: its name, version and the digest of its RECORD (PEP 376 — the hash of every file
  it installed), one ``_Installed`` for the whole package, as a lock file pins a dependency. An
  install that changes a file of it writes another RECORD. Modules of an editable install (the
  workspace's packages) and a module file no RECORD lists (a repo's own module, a file put into
  site-packages by hand, a distribution whose RECORD is missing or unreadable) are followed and
  keyed module by module as before.

Before, the key was every module the process had loaded (#1645). A test session loads hundreds of
test files a closure analysis never reads, and agora-controllers' daily run spreads 951 files over
three sessions, so a change in any of them in four hours (and ``conftest`` / ``__mp_main__``, loaded
alike from other files) made every closure test analyze in full — 20-60 s each.
A package's loaded submodules hang on it as attributes whoever imported them, so a submodule is
reached from its package only when a module reached names it.

An answer is reused when, for every module it names, the file this process loads that module from
has the same content: the loaded module's file, or — for a module this process has not loaded — the
file the import system would find, looked up without importing anything. A module this process
loaded from a file with other content misses (checkouts of one repo share the
machine's cache and name their modules alike).

The file's path is not part of the key. Before, each file was named by its
path and stat and an identity had one answer, so a new worktree always ran the analysis in full,
and two worktrees running the same test overwrote each other's answer (the screen job's closure
test took 5–7 s whenever another worktree had run it last). Now a worktree whose files have the
same content reads the answer another one stored, and answers of different contents are kept side
by side in the identity's directory, named by the content they were computed under.

A file is read only when it does not stat as it did where the answer was stored: each module file
is stored with its path and stat, and one that still stats the same (path, mtime, ctime, size,
inode) is taken as unchanged. The files that have to be read (all of them when an answer is
stored) are read side by side. An answer reused after reading files is stored again with this
process's stats, so the next process in the same checkout reads none. An identity keeps the
``_KEPT`` answers used most recently; storing another drops the rest.

What the key does not cover: a value decided at import time
from a file that is not a module (or from the environment); a module that rewrites other modules'
values when imported but is not reached from them (a test's conftest patching a job's module) —
before, such a module counted by its content only when the storing process had loaded it, never by
whether the reading process loaded it; plain data (a number, a string) a module built at import
time with a module it does not keep a reference to; a module of the workspace that, when imported,
writes its functions or classes into the namespace of an installed or standard module (the following
does not go on from there — a registry's entries were never covered: an instance's content is not
followed); and a file of an installed distribution edited by hand after the install (its RECORD
stays the same). agora-controllers does none of these at import time.

``DOEFF_EFFECT_ANALYZER_RESULT_CACHE=off`` turns this cache off (nothing read or written); the
expanded-tree cache's ``DOEFF_EFFECT_ANALYZER_CACHE=off`` turns both off. A miss (the analysis run
in full, and the digests stored with its answer) is observed like an uncached expansion, so a
test-time budget subtracts it.
"""

import contextlib
import csv
import dataclasses
import dis
import functools
import hashlib
import importlib.metadata
import importlib.util
import itertools
import json
import os
import pickle
import sys
import sysconfig
import tempfile
import types
from collections.abc import Callable, Iterator, Mapping
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from importlib.machinery import ModuleSpec
from pathlib import Path
from typing import Generic, Protocol, TypeVar, cast

from doeff_effect_analyzer import _derived_cache as derived_cache
from doeff_effect_analyzer import _env_places as env_places
from doeff_effect_analyzer._derived_cache import _hy_cache_dir
from doeff_effect_analyzer._program_effects import (
    _EXPANSION_OBSERVERS,
    ReadStore,
    SourcesRead,
    reading_sources,
    reading_with,
)

T = TypeVar("T")

# v1: the answer with the stat of every module file loaded when it was computed.
# v2: each file also names its module, so an answer from another checkout is not reused (#1864).
# v3: each file is named by its content (its path and stat only spare reading it), and an identity
#     is a directory of answers named by the contents they were computed under (#3777).
# v4: the files are those of the modules the answer depends on, not every loaded module.
# v5: a module of an installed (not editable) distribution counts as its distribution's RECORD, and a
#     standard module as the Python version; the following stops at them.
# v6: a RECORD is digested without its rows outside the site directory (``../`` — console scripts,
#     data; their shebang holds the venv's path), so the same wheels in another venv name the same entry.
# v7: the answer kept is a ``ProgramCoverage`` (the ``Coverage`` and the functions its analysis read —
#     ``CheckCoverage`` and ``CheckProgramCoverage`` share it); a v6 entry is a ``Coverage``.
# Entries of an older shape have another key and are never read (nothing deletes them).
_FORMAT = "v7"

# The answers one identity keeps — one per content its analysis was computed under (checkouts at
# different commits running the same test).
_KEPT = 8


@dataclass(frozen=True)
class _Stat:
    """A file as ``os.stat`` saw it — what decides whether it has to be read again."""

    path: str
    mtime_ns: int
    ctime_ns: int
    size: int
    inode: int


@dataclass(frozen=True)
class _Material:
    """One module file as it was when the answer was computed: the module loaded from it, the digest
    of its content (what the answer depends on), and how it stat'ed where it was stored."""

    module: str
    sha256: str
    stat: _Stat


@dataclass(frozen=True)
class _Located:
    """A loaded module and the file it was loaded from, before the file's content is read."""

    module: str
    stat: _Stat


@dataclass(frozen=True)
class _Installed:
    """One distribution installed from a wheel (not editable) that the answer depends on, as it was
    when the answer was computed: its name and version, the digest of its RECORD and how the RECORD
    stat'ed where it was stored. ``module`` is one of its modules the answer reached and
    ``module_path`` that module's file as the RECORD lists it (relative to the site directory): the
    RECORD this process would use is found from where this process loads that module, so another
    checkout (another venv) compares its own install. Not a ``_Material``: a RECORD is no module's
    file, and is found through a module of the distribution, not by the import system."""

    name: str
    version: str
    module: str
    module_path: str
    record: str
    sha256: str
    stat: _Stat


@dataclass(frozen=True)
class _Entry(Generic[T]):
    """A stored answer, the module files it was computed under and the installed distributions it
    depends on (each counted as one, by its RECORD)."""

    material: tuple[_Material, ...]
    installed: tuple[_Installed, ...]
    value: T


def importable_name(obj: object) -> str | None:
    """``module:qualname`` when that name leads back to ``obj`` itself, else None.

    Used to name the arguments of an analysis in the key: an object that cannot be found again by
    its name (a partial, a lambda, a def inside a function) has no name that pins what it is, so
    an analysis of it is not cached."""
    module_name = getattr(obj, "__module__", None)
    qualname = getattr(obj, "__qualname__", None)
    if not isinstance(module_name, str) or not isinstance(qualname, str) or "<" in qualname:
        return None
    found: object = sys.modules.get(module_name)
    for part in qualname.split("."):
        found = getattr(found, part, None)
    return f"{module_name}:{qualname}" if found is obj else None


@dataclass(frozen=True)
class Dependencies:
    """What an answer was keyed on, as a read-summary store keys each read of it: the module files
    of the key, and the modules each module of the key depends on directly (``_dependencies``)."""

    material: tuple[_Material, ...]
    # module name → the modules it depends on directly: a graph over module names, read only by
    # walking it (the closure of a read's modules — ``_read_summaries``).
    edges: Mapping[str, frozenset[str]]


class ReadSession(ReadStore, Protocol):
    """A read-summary store asked while one analysis is read (``_read_summaries.Session``): it
    keeps the reads of the analysis once its answer is stored, keyed on ``Dependencies``."""

    def save(self, dependencies: Dependencies) -> None: ...

    def stale(self) -> type[Exception]: ...

    def set_aside(self, error: Exception) -> None: ...


def cached_result(
    identity: tuple[str, ...] | None,
    compute: Callable[[], T],
    *,
    depends_on: tuple[object, ...] = (),
    read_store: Callable[[], ReadSession | None] | None = None,
) -> T:
    """``compute()``, or an answer stored under ``identity`` whose module files have the same
    content here. ``identity`` names the analysis and its arguments (None = the arguments cannot be
    named: compute without the cache). The answer must pickle, and hold only what ``compute`` read:
    a ``HandlerEffects`` in it would read its clauses not yet asked for when pickled — outside
    ``reading_sources``, so their modules would not be in the key (``_program_effects.Clause``).
    ``depends_on`` = the analysis' arguments (the Program function and the values bound to its
    parameters): the modules they were built from are in the key as ``compute``'s own are.
    ``read_store`` opens the read-summary store asked while ``compute`` reads on a miss (None, or
    an answer of None: every function is read), and is told the answer's dependencies once it is
    stored."""
    place = _place(identity)
    if place is None:
        try:
            return compute()
        finally:
            _derived_written()
    for path in _entries_most_recent_first(place):
        stored = _read_entry(path)
        if stored is None:
            continue
        current = _current_material(stored.material)
        if current is None:
            continue
        installed = _current_installed(stored.installed)
        if installed is None:
            continue
        _mark_used(path, _Entry(material=current, installed=installed, value=stored.value), stored)
        # The files of this identity were written by this function with this compute (the
        # identity names the analysis), so the value is a T; pickle does not carry the type parameter.
        return cast(T, stored.value)
    with contextlib.ExitStack() as observed:
        for observer in tuple(_EXPANSION_OBSERVERS):
            observed.enter_context(observer())
        session = None if read_store is None else read_store()
        answer = _computed_with(session, compute)
        try:
            depended = _depended_modules(answer.read, (compute, *depends_on))
            installed = _installed(depended.installed)
            if installed is None:
                # A RECORD read a moment ago is gone (an install running alongside): the answer is not
                # stored, rather than stored without that distribution in its key.
                return answer.value
            entry = _Entry(material=_material(depended.modules), installed=installed, value=answer.value)
            _write_entry(place / _entry_name(entry.material, entry.installed), entry)
            _drop_least_used(place)
            if session is not None:
                session.save(Dependencies(material=entry.material, edges=depended.edges))
        finally:
            # The chunks this miss built are on disk when the answer is (written alongside the above).
            derived_cache.written()
    return answer.value


def _derived_written() -> None:
    """Wait for the files of the derived-value cache this analysis left to the writing thread
    (``derived_cache.written``), inside the observed miss: it is the tail of writing what a miss built."""
    if not derived_cache.writes_pending():
        return
    with contextlib.ExitStack() as observed:
        for observer in tuple(_EXPANSION_OBSERVERS):
            observed.enter_context(observer())
        derived_cache.written()


def _computed_with(session: ReadSession | None, compute: Callable[[], T]) -> "SourcesRead[T]":
    """``compute()`` and the sources it read, with ``session`` asked for the reads it has kept. A
    session that finds a kept read no longer fits what is read here (``session.stale()`` — a fault
    of the store, never of the analysis) is set aside and ``compute`` runs again reading every
    function, so a fault of the store costs time and never the answer."""
    if session is None:
        return reading_sources(compute)
    try:
        with reading_with(session):
            return reading_sources(compute)
    except session.stale() as error:
        session.set_aside(error)
        return reading_sources(compute)


def _place(identity: tuple[str, ...] | None) -> Path | None:
    """The directory of the answers for ``identity`` (None = not cached)."""
    if identity is None or env_places.result_cache_setting() == "off":
        return None
    trees = _hy_cache_dir()
    if trees is None:
        return None
    key = "\n".join([_FORMAT, sys.version, *identity])
    return trees / "results" / hashlib.sha256(key.encode("utf-8")).hexdigest()


def _entry_name(material: tuple[_Material, ...], installed: tuple[_Installed, ...]) -> str:
    """The file of an answer: the digest of the module names and contents and of the installed
    distributions it was computed under (not of their paths — another checkout with the same
    contents writes the same file)."""
    lines = (
        *(f"{used.module}={used.sha256}" for used in material),
        *(f"{each.name}=={each.version}={each.sha256}" for each in installed),
    )
    text = "\n".join(lines)
    return f"{hashlib.sha256(text.encode('utf-8')).hexdigest()}.pickle"


def _entries_most_recent_first(place: Path) -> tuple[Path, ...]:
    """The answers stored for an identity, the one used last first (none when the directory is absent)."""
    try:
        entries = tuple(place.glob("*.pickle"))
    except OSError:
        return ()
    return tuple(sorted(entries, key=_last_used, reverse=True))


def _last_used(path: Path) -> int:
    """When an answer was stored or last reused (-1 when it is gone — another process dropped it)."""
    try:
        return path.stat().st_mtime_ns
    except OSError:
        return -1


def _current_material(material: tuple[_Material, ...]) -> tuple[_Material, ...] | None:
    """The stored module files as this process finds them, when every one has the same content
    (None when one differs or cannot be found). A file that stats as it was stored is not read;
    the others are read side by side."""
    found = tuple(_stat_here(stored.module) for stored in material)
    statuses = tuple(status for status in found if status is not None)
    if len(statuses) != len(material):
        return None
    _read_ahead(tuple(status for stored, status in zip(material, statuses, strict=True) if status != stored.stat))
    current = tuple(_with_same_content(stored, status) for stored, status in zip(material, statuses, strict=True))
    kept = tuple(used for used in current if used is not None)
    return kept if len(kept) == len(material) else None


def _stat_here(module: str) -> _Stat | None:
    """The file this process loads ``module`` from, as it stats now (None when there is none)."""
    found = _file_of(module)
    return None if found is None else _stat_of(found)


def _with_same_content(stored: _Material, status: _Stat) -> _Material | None:
    """A stored module file as this process finds it (``status``), when it has the same content
    (None when it differs). A file that stats as it was stored is taken as unchanged."""
    if status == stored.stat:
        return stored
    if _digest(status) != stored.sha256:
        return None
    return _Material(module=stored.module, sha256=stored.sha256, stat=status)


def _mark_used(path: Path, current: "_Entry[object]", stored: "_Entry[object]") -> None:
    """Keep a reused answer: store it again when files were read to reuse it (so this checkout reads
    none next time), else only mark it as used now (an identity drops the answers used least recently)."""
    if current.material != stored.material or current.installed != stored.installed:
        _write_entry(path, current)
        return
    with contextlib.suppress(OSError):
        os.utime(path)


def _file_of(module: str) -> str | None:
    """The file this process loads ``module`` from: the loaded module's, else the one the import
    system would find (None when there is none)."""
    loaded = sys.modules.get(module)
    if loaded is not None:
        filename = getattr(loaded, "__file__", None)
        return filename if isinstance(filename, str) else None
    spec = _spec_without_import(module)
    origin = None if spec is None or not spec.has_location else spec.origin
    return origin if isinstance(origin, str) else None


def _spec_without_import(name: str) -> ModuleSpec | None:
    """The spec the import system finds for ``name``, asking the finders directly so that no
    package is imported on the way (``importlib.util.find_spec`` imports the parents): the lookup
    must not change what is loaded — an answer is keyed on that."""
    parent = name.rpartition(".")[0]
    locations = _search_locations(parent) if parent else None
    if parent and locations is None:
        return None
    for finder in tuple(sys.meta_path):
        find_spec = getattr(finder, "find_spec", None)
        if find_spec is None:
            continue
        try:
            spec = find_spec(name, locations)
        except (ImportError, OSError, ValueError, KeyError):
            # KeyError: the import system's namespace path (a package without ``__init__``) reads its
            # parent from ``sys.modules`` and raises when the parent is not loaded here — not found
            # here, so the stored answer is not reused and the analysis runs again.
            return None
        if isinstance(spec, ModuleSpec):
            return spec
    return None


def _search_locations(package: str) -> list[str] | None:
    """Where the submodules of ``package`` are looked for (None when it is not a package here)."""
    loaded = sys.modules.get(package)
    if loaded is not None:
        locations = getattr(loaded, "__path__", None)
        return None if locations is None else list(locations)
    spec = _spec_without_import(package)
    if spec is None or spec.submodule_search_locations is None:
        return None
    return list(spec.submodule_search_locations)


def _material(names: frozenset[str]) -> tuple[_Material, ...]:
    """The files of the loaded modules ``names``, by module name, with their content's digest — what
    an answer is stored with."""
    located = tuple(
        _Located(module=name, stat=status)
        for name in names
        if (module := sys.modules.get(name)) is not None and (status := _loaded_stat(module)) is not None
    )
    _read_ahead(tuple(place.stat for place in located))
    material = (
        _Material(module=place.module, sha256=digest, stat=place.stat)
        for place in located
        if (digest := _digest(place.stat)) is not None
    )
    return tuple(sorted(material, key=lambda used: used.module))


@dataclass(frozen=True)
class _Loaded:
    """The modules of this process, looked up while the modules of an answer are gathered: by name
    (``sys.modules`` as it was), by file (a function's code names the file it was compiled from,
    whatever its ``__module__`` says) and the loaded submodules of each package, by their last name."""

    by_name: Mapping[str, object]
    by_file: Mapping[str, str]
    children: Mapping[str, Mapping[str, str]]
    # The modules of each function met in this gathering (a function bound in many modules, or held
    # by a module and by the class it defines, is walked once).
    function_modules: dict[types.FunctionType, frozenset[str]] = dataclasses.field(default_factory=dict)

    def submodules(self, package: str, names: frozenset[str]) -> frozenset[str]:
        """The loaded submodules of ``package`` whose last name is one of ``names``."""
        found = self.children.get(package)
        return frozenset() if found is None else frozenset(found[last] for last in names & found.keys())


def _loaded_now() -> _Loaded:
    """This process's modules, indexed once for one gathering."""
    by_name = dict(sys.modules)
    by_file = {
        filename: name
        for name, module in by_name.items()
        if isinstance(filename := _module_namespace(module).get("__file__"), str)
    }
    submodules = sorted(name for name in by_name if "." in name)
    children = {
        package: {name.rpartition(".")[2]: name for name in names}
        for package, names in itertools.groupby(submodules, key=lambda name: name.rpartition(".")[0])
    }
    return _Loaded(by_name=by_name, by_file=by_file, children=children)


@dataclass(frozen=True)
class _Depended:
    """What an answer depends on: the modules keyed one by one by their content, and the modules of
    installed distributions (keyed by their distribution's RECORD), each with the file the RECORD
    lists it as. The standard modules reached are in neither (the Python version keys them)."""

    modules: frozenset[str]
    installed: Mapping[str, "_Owned"]
    # Each module walked (``__main__`` among them when reached), with the modules it depends on
    # directly — what the read-summary store closes each read's modules over (``Dependencies``).
    edges: Mapping[str, frozenset[str]] = dataclasses.field(default_factory=dict)


def _depended_modules(read: frozenset[str], analysis: tuple[object, ...]) -> _Depended:
    """The modules an answer depends on, so that it is keyed on them only: the modules whose source
    the analysis read, the modules of the analysis itself and of its arguments (``analysis``), and
    every module reached from them by ``_dependencies`` (the module docstring) — not going on from a
    standard module or a module of an installed distribution (``_installed_as``). ``__main__`` is
    the program that started the process (another runner for the same analysis), not a module of it."""
    loaded = _loaded_now()
    used = frozenset(found for value in analysis for found in _value_modules(value, "", frozenset(), loaded))
    frontier = (read | used) & loaded.by_name.keys()
    reached: dict[str, _Owned | _Standard | None] = {}
    edges: dict[str, frozenset[str]] = {}
    while frontier:
        found_here = {name: _installed_as(name, loaded.by_name[name]) for name in frontier}
        reached.update(found_here)
        walked = {name: _dependencies(name, loaded) for name, boundary in found_here.items() if boundary is None}
        edges.update(walked)
        frontier = frozenset(found for direct in walked.values() for found in direct) - reached.keys()
    return _Depended(
        modules=frozenset(name for name, boundary in reached.items() if boundary is None) - {"__main__"},
        installed={name: boundary for name, boundary in reached.items() if isinstance(boundary, _Owned)},
        edges=edges,
    )


# --- Where a module's content was fixed: the workspace, an installed distribution, the standard library


@dataclass(frozen=True)
class _Standard:
    """A module of the standard library or built into the interpreter (the Python version keys it)."""


_STANDARD = _Standard()

# The directories under the standard library's that are not part of it.
_SITE_DIRECTORIES = frozenset({"site-packages", "dist-packages"})


@dataclass(frozen=True)
class _Distribution:
    """An installed (not editable) distribution, by its RECORD's path relative to the site directory
    (``<name>-<version>.dist-info/RECORD``)."""

    name: str
    version: str
    record: str


@dataclass(frozen=True)
class _Owned:
    """A module file of an installed distribution: the distribution and the file as its RECORD lists
    it (relative to the site directory)."""

    distribution: _Distribution
    path: str


def _installed_as(name: str, module: object) -> "_Owned | _Standard | None":
    """Where the content of the loaded module ``name`` was fixed: an installed distribution's RECORD
    lists its file, or it is a standard module (built in, or a file of the standard library outside
    its site-packages); None = a module of the workspace (an editable install, a repo's module, a file
    no RECORD lists), followed and keyed module by module. The file is looked up as loaded and, when
    that finds nothing, by its real path (a site directory reached through a link is still the install)."""
    if name in sys.builtin_module_names:
        return _STANDARD
    filename = _module_namespace(module).get("__file__")
    if not isinstance(filename, str):
        return None
    plain = os.path.normpath(os.path.abspath(filename))
    for path in _paths_of(plain):
        owned = _owner_of(path)
        if owned is not None:
            return owned
        if _is_standard(path):
            return _STANDARD
    return None


def _paths_of(plain: str) -> Iterator[str]:
    """A file's path as loaded and then its real path (when it differs) — the real path is resolved
    only when the first finds nothing."""
    yield plain
    real = os.path.realpath(plain)
    if real != plain:
        yield real


def _owner_of(path: str) -> "_Owned | None":
    """The installed distribution whose RECORD lists the file ``path`` (one of the site directories
    on ``sys.path``), or None."""
    for entry in tuple(sys.path):
        owned = _owners_at(os.path.abspath(entry or os.curdir)).get(path)
        if owned is not None:
            return owned
    return None


@functools.cache
def _standard_directories() -> tuple[str, ...]:
    """The standard library's directories (as given and resolved), each ending with a separator."""
    found = {
        os.path.join(each, "")
        for key in ("stdlib", "platstdlib")
        if (given := sysconfig.get_paths().get(key))
        for each in (os.path.normpath(given), os.path.realpath(given))
    }
    return tuple(sorted(found))


def _is_standard(path: str) -> bool:
    """Whether ``path`` is a file of the standard library (not of the site-packages inside it)."""
    for directory in _standard_directories():
        if path.startswith(directory):
            return path[len(directory) :].split(os.sep, 1)[0] not in _SITE_DIRECTORIES
    return False


@functools.cache
def _owners_at(entry: str) -> Mapping[str, _Owned]:
    """The files the installed (not editable) distributions of one ``sys.path`` entry list in their
    RECORDs, by real path — read once a process for each entry (a miss of another identity, or of the
    same one, reads no ``.dist-info`` again). A distribution whose RECORD is missing or unreadable
    lists nothing: its modules are followed and keyed module by module."""
    try:
        distributions = tuple(importlib.metadata.distributions(path=[entry]))
    except (OSError, ValueError):
        return {}
    return {path: owned for distribution in distributions for path, owned in _listed_files(distribution).items()}


def _listed_files(distribution: importlib.metadata.Distribution) -> Mapping[str, _Owned]:
    """The files one distribution's RECORD lists, by real path, when it was installed from a wheel
    (empty for an editable install, or without a RECORD naming itself)."""
    if _is_editable(distribution):
        return {}
    rows = _record_rows(distribution)
    record = next((row for row in rows if row.endswith(".dist-info/RECORD")), None)
    if record is None or record.count("/") != 1:
        return {}
    name, _, version = record.partition("/")[0].removesuffix(".dist-info").partition("-")
    site = os.path.realpath(str(distribution.locate_file("")))
    owner = _Distribution(name=name, version=version, record=record)
    return {
        os.path.normpath(os.path.join(site, row)): _Owned(distribution=owner, path=row)
        for row in rows
        if not row.startswith("../") and not row.startswith("/")
    }


def _record_rows(distribution: importlib.metadata.Distribution) -> tuple[str, ...]:
    """The file paths a distribution's RECORD lists (empty when it has none or it cannot be read)."""
    try:
        text = distribution.read_text("RECORD")
    except (OSError, UnicodeDecodeError):
        return ()
    if text is None:
        return ()
    try:
        return tuple(row[0] for row in csv.reader(text.splitlines()) if row)
    except csv.Error:
        return ()


def _is_editable(distribution: importlib.metadata.Distribution) -> bool:
    """Whether a distribution was installed editable (PEP 610 / PEP 660 — its files are the
    workspace's). A ``direct_url.json`` that cannot be read is taken as editable: its modules are
    then followed and keyed module by module, never dropped from the key."""
    try:
        text = distribution.read_text("direct_url.json")
    except (OSError, UnicodeDecodeError):
        return True
    if text is None:
        return False
    try:
        direct = json.loads(text)
    except ValueError:
        return True
    if not isinstance(direct, dict):
        return True
    if "dir_info" not in direct:
        return False  # installed from an archive or a VCS checkout: built into a wheel
    info = direct["dir_info"]
    return not isinstance(info, dict) or info.get("editable", False) is not False


def _installed(owned: Mapping[str, _Owned]) -> tuple[_Installed, ...] | None:
    """The installed distributions of the modules ``owned`` (module name → its file in the RECORD),
    one each, with their RECORD's digest — what an answer is stored with (None when a RECORD cannot
    be found or read any more)."""
    first: dict[_Distribution, str] = {}
    for name in sorted(owned):
        first.setdefault(owned[name].distribution, name)
    found = tuple(
        _Installed(
            name=distribution.name,
            version=distribution.version,
            module=module,
            module_path=owned[module].path,
            record=distribution.record,
            sha256="",
            stat=status,
        )
        for distribution, module in first.items()
        if (status := _record_stat(module, owned[module].path, distribution.record)) is not None
    )
    if len(found) != len(first):
        return None
    _read_ahead(tuple(each.stat for each in found), record=True)
    installed = tuple(
        dataclasses.replace(each, sha256=digest) for each in found if (digest := _record_digest(each.stat)) is not None
    )
    return tuple(sorted(installed, key=lambda each: each.record)) if len(installed) == len(found) else None


def _record_stat(module: str, module_path: str, record: str) -> _Stat | None:
    """The RECORD this process would use for the distribution of ``module``, as it stats now: found
    in the site directory this process loads ``module`` from (the module's file less ``module_path``,
    its path in the RECORD). None when the module is not found here, not at that path, or the RECORD
    is gone."""
    filename = _file_of(module)
    if filename is None:
        return None
    tail = os.sep + os.path.normpath(module_path)
    for path in _paths_of(os.path.normpath(os.path.abspath(filename))):
        if path.endswith(tail):
            return _stat_of(os.path.join(path[: -len(tail)], *record.split("/")))
    return None


def _current_installed(installed: tuple[_Installed, ...]) -> tuple[_Installed, ...] | None:
    """The stored installed distributions as this process finds them, when every one's RECORD has the
    same content (None when one differs or cannot be found). A RECORD that stats as it was stored is
    not read."""
    found = tuple(_record_stat(stored.module, stored.module_path, stored.record) for stored in installed)
    statuses = tuple(status for status in found if status is not None)
    if len(statuses) != len(installed):
        return None
    _read_ahead(
        tuple(status for stored, status in zip(installed, statuses, strict=True) if status != stored.stat), record=True
    )
    current = tuple(
        stored if status == stored.stat else dataclasses.replace(stored, stat=status)
        for stored, status in zip(installed, statuses, strict=True)
        if status == stored.stat or _record_digest(status) == stored.sha256
    )
    return current if len(current) == len(installed) else None


def _dependencies(name: str, loaded: _Loaded) -> frozenset[str]:
    """The loaded modules the values of the module ``name`` were built from: its parent packages,
    the modules of the values its namespace holds (and of the macros a Hy module required), and the
    modules its own code imports in function bodies or names as a dotted string."""
    parents = frozenset(name.rsplit(".", depth)[0] for depth in range(1, name.count(".") + 1))
    namespace = _module_namespace(loaded.by_name[name])
    package = namespace.get("__package__")
    own = _own_code(name, package if isinstance(package, str) else "", namespace)
    held = frozenset(
        found for value in _namespace_values(namespace) for found in _value_modules(value, name, own.names, loaded)
    )
    taken = frozenset(found for base in own.imported for found in loaded.submodules(base, own.names))
    return (parents | held | own.imported | taken) & loaded.by_name.keys()


def _module_namespace(module: object) -> Mapping[str, object]:
    """A loaded module's namespace, read without attribute access (an object standing in
    ``sys.modules`` may compute its attributes); empty for an object that is not a module."""
    return module.__dict__ if issubclass(type(module), types.ModuleType) else {}


def _namespace_values(namespace: Mapping[str, object]) -> tuple[object, ...]:
    """The values a module's namespace holds, with the macros a Hy module required (Hy keeps them in
    a dict of its own, not as names)."""
    macros = tuple(macro for table in _macro_tables(namespace) for macro in table.values())
    return (*tuple(namespace.values()), *macros)


@functools.cache
def _has_hy_records() -> bool:
    """Whether doeff-hy is installed here (looked up without importing it)."""
    return importlib.util.find_spec("doeff_hy_bytecode_guard") is not None


def _macro_tables(namespace: Mapping[str, object]) -> tuple[dict[str, object], ...]:
    """The macro tables Hy put in a module's namespace, named by the one home of the names Hy gives
    them (``doeff_hy_bytecode_guard._records``). Analyzing a Hy module needs doeff-hy, so a process
    without it has no Hy module here and no tables."""
    if not _has_hy_records():
        return ()
    from doeff_hy_bytecode_guard._records import macro_tables

    return macro_tables(namespace)


def _value_modules(value: object, owner: str, own_names: frozenset[str], loaded: _Loaded) -> frozenset[str]:
    """The modules a value of the module ``owner``'s namespace was built from (a module bound to a
    name: that module, and its submodules ``owner``'s code names; a function: its module, the file of
    its code and what it wraps or closes over; a class: its module; anything else: its class's
    module). A submodule of ``owner`` itself counts only when ``owner``'s code names it — a package
    holds every loaded submodule as an attribute, whoever imported it."""
    # The kind is read from type(value), not isinstance (a proxy's __class__ may run code); that does
    # not narrow value for the checker, so each cast below states the subclass check above it.
    kind = type(value)
    if issubclass(kind, types.ModuleType):
        return _bound_modules(value, owner, own_names, loaded)
    if issubclass(kind, types.FunctionType):
        return _function_modules(cast(types.FunctionType, value), loaded)
    if issubclass(kind, type):
        defined: object = cast(type, value).__dict__.get("__module__")
    elif issubclass(kind, types.BuiltinFunctionType):
        defined = cast(types.BuiltinFunctionType, value).__module__
    else:
        defined = kind.__module__
    return frozenset({defined}) if isinstance(defined, str) else frozenset()


def _bound_modules(module: object, owner: str, own_names: frozenset[str], loaded: _Loaded) -> frozenset[str]:
    """The modules a module bound to a name of the module ``owner`` stands for: itself and its
    submodules ``owner``'s code names — or, for a submodule of ``owner`` (an attribute the import
    system set on the package, whoever imported it), itself only when ``owner``'s code names it."""
    bound = _module_namespace(module).get("__name__")
    if not isinstance(bound, str):
        return frozenset()
    if owner and bound.startswith(f"{owner}."):
        return frozenset({bound}) if bound.rpartition(".")[2] in own_names else frozenset()
    return frozenset({bound}) | loaded.submodules(bound, own_names)


def _function_modules(function: types.FunctionType, loaded: _Loaded) -> frozenset[str]:
    """The modules of a function and of the functions it wraps (``__wrapped__`` — a defk keeps its
    body there) or closes over: each one's ``__module__`` and the module of the file its code was
    compiled from."""
    known = loaded.function_modules.get(function)
    if known is not None:
        return known
    found_here = frozenset(
        found
        for each in _functions_within(function)
        for found in (each.__module__, loaded.by_file.get(each.__code__.co_filename))
        if isinstance(found, str)
    )
    loaded.function_modules[function] = found_here
    return found_here


def _functions_within(function: types.FunctionType) -> tuple[types.FunctionType, ...]:
    """A function and the functions it holds — in its ``__dict__`` (what a decorator wrapped) and in
    its closure cells — and theirs, each once."""
    if not function.__closure__ and not function.__dict__:
        # Most functions hold nothing: answered without walking (tens of thousands a gathering).
        return (function,)
    reached: tuple[types.FunctionType, ...] = ()
    seen: frozenset[int] = frozenset()
    frontier: tuple[types.FunctionType, ...] = (function,)
    while frontier:
        reached = (*reached, *frontier)
        seen = seen | frozenset(id(each) for each in frontier)
        # Keyed by identity (a function's equality is its identity, but a set by id is not fooled by
        # an object standing in for one); the first of each kept, in the order found.
        frontier = tuple(
            {
                id(held): held
                for each in frontier
                for held in _held_functions(each)
                if id(held) not in seen
            }.values()
        )
    return reached


def _held_functions(function: types.FunctionType) -> tuple[types.FunctionType, ...]:
    """The functions a function holds directly: in its ``__dict__`` and its closure cells (an empty
    cell holds nothing)."""
    cells = tuple(
        content
        for cell in function.__closure__ or ()
        for content in _cell_content(cell)
    )
    return tuple(
        cast(types.FunctionType, held)
        for held in (*tuple(function.__dict__.values()), *cells)
        if issubclass(type(held), types.FunctionType)
    )


def _cell_content(cell: types.CellType) -> tuple[object, ...]:
    """What a closure cell holds (nothing while its variable is unassigned)."""
    try:
        return (cell.cell_contents,)
    except ValueError:
        return ()


@dataclass(frozen=True)
class _OwnCode:
    """What the code of the functions and classes a module defines refers to: the names it uses
    (globals and attributes — a submodule reached through a package it holds is one of them) and the
    modules it imports in its bodies (and names as a dotted string — ``__import__("pkg.mod")``, the
    form doeff-hy's expansions use); ``from a import x`` also takes the submodule ``a.x`` when ``x``
    is one of the names. A bare name is not taken for a module: code names ``conftest`` or ``test``
    without importing a module of that name."""

    names: frozenset[str]
    imported: frozenset[str]


def _own_code(owner: str, package: str, namespace: Mapping[str, object]) -> _OwnCode:
    """The names and imports of the code the module ``owner`` (in ``package``) defines — to find the
    modules that code imports when called and the submodules it reaches through a package."""
    # Each code object once (a function a class holds and the module binds too, a closure shared
    # by two wrappers), by identity.
    codes = tuple(
        {
            id(code): code
            for value in namespace.values()
            for function in _defined_functions(value, owner)
            for within in _functions_within(function)
            for code in _codes_within(within.__code__)
        }.values()
    )
    return _OwnCode(
        names=frozenset(name for code in codes for name in code.co_names),
        imported=_codes_imports(codes, package),
    )


def _defined_functions(value: object, owner: str) -> tuple[types.FunctionType, ...]:
    """The functions a namespace value defined in the module ``owner`` stands for: the function
    itself, or a class's methods (static, class and property ones unwrapped)."""
    kind = type(value)
    if issubclass(kind, types.FunctionType):
        function = cast(types.FunctionType, value)
        return (function,) if function.__module__ == owner else ()
    if issubclass(kind, type) and cast(type, value).__dict__.get("__module__") == owner:
        members = tuple(cast(type, value).__dict__.values())
        unwrapped = tuple(
            inner
            for member in members
            for inner in _member_functions(member)
        )
        return tuple(cast(types.FunctionType, inner) for inner in unwrapped if issubclass(type(inner), types.FunctionType))
    return ()


def _member_functions(member: object) -> tuple[object, ...]:
    """The functions a class member stands for (a method, or what a staticmethod, classmethod or
    property holds)."""
    kind = type(member)
    if issubclass(kind, (staticmethod, classmethod)):
        return (cast("staticmethod[..., object]", member).__func__,)
    if issubclass(kind, property):
        held = cast(property, member)
        return (held.fget, held.fset, held.fdel)
    return (member,)


def _codes_within(code: types.CodeType) -> tuple[types.CodeType, ...]:
    """A code object and the code nested in it (inner functions, comprehensions, class bodies)."""
    nested = tuple(const for const in code.co_consts if isinstance(const, types.CodeType))
    if not nested:
        return (code,)
    return (code, *(inner for each in nested for inner in _codes_within(each)))


_IMPORT_NAME = dis.opmap["IMPORT_NAME"]
# From 3.15 the import argument's two low bits mark a lazy or eager import (PEP 810); the index
# into ``co_names`` is the rest.
_IMPORT_NAME_SHIFT = 2 if sys.version_info >= (3, 15) else 0
_EXTENDED_ARG = dis.EXTENDED_ARG


def _codes_imports(codes: tuple[types.CodeType, ...], package: str) -> frozenset[str]:
    """The modules the code objects of one module import and the dotted module names they hold as
    strings. An import names its module by its argument (an index into ``co_names``), read from the
    code's bytes without decoding every instruction; a relative one (its depth is not read) may name
    the module under ``package`` or under any package above it (the packages above are worked out
    once for the module, not for each code object)."""
    dotted = frozenset(
        const for code in codes for const in code.co_consts if isinstance(const, str) and _is_dotted_name(const)
    )
    names = frozenset(code.co_names[index] for code in codes for index in _import_arguments(code.co_code))
    ancestors = tuple(package.rsplit(".", depth)[0] for depth in range(package.count(".") + 1)) if package else ()
    relative = frozenset(f"{ancestor}.{name}" for ancestor in ancestors for name in names)
    return dotted | names | relative


def _import_arguments(raw: bytes) -> tuple[int, ...]:
    """The arguments of the import instructions in a code object's bytes (two bytes an instruction —
    operation and argument — an ``EXTENDED_ARG`` before one carrying its higher bits)."""
    operations = raw[::2]
    found: tuple[int, ...] = ()
    at = operations.find(_IMPORT_NAME)
    while at != -1:
        found = (*found, _argument(raw, at) >> _IMPORT_NAME_SHIFT)
        at = operations.find(_IMPORT_NAME, at + 1)
    return found


def _argument(raw: bytes, at: int) -> int:
    """The full argument of the instruction at index ``at`` (counted in instructions)."""
    higher = _argument(raw, at - 1) << 8 if at > 0 and raw[2 * (at - 1)] == _EXTENDED_ARG else 0
    return higher | raw[2 * at + 1]


def _is_dotted_name(text: str) -> bool:
    """Whether a string reads as a dotted module name (``pkg.mod``)."""
    return "." in text and all(part.isidentifier() for part in text.split("."))


def _loaded_stat(module: object) -> _Stat | None:
    """The file a loaded module was loaded from, as it stats now (None when it has none — a built-in
    module — or the file is gone)."""
    filename = getattr(module, "__file__", None)
    return _stat_of(filename) if isinstance(filename, str) else None


def _stat_of(filename: str) -> _Stat | None:
    """The file as the key compares it (None when it is gone)."""
    try:
        status = os.stat(filename)
    except OSError:
        return None
    return _Stat(filename, status.st_mtime_ns, status.st_ctime_ns, status.st_size, status.st_ino)


# The content digest of each file this process has read, by how it stat'ed (a cache: a file that
# stats the same is not read twice in one process — the answers of one identity name mostly the same files).
_DIGESTS: dict[_Stat, str] = {}

# How many files are read at once. A file not in the page cache waits on the disk: one at a time, the
# 1,127 module files of the screen job's closure test took 16.3 s on a busy machine.
_READERS = 32


def _read_ahead(statuses: tuple[_Stat, ...], *, record: bool = False) -> None:
    """Read the files whose digest this process does not know yet side by side, so that ``_digest``
    (``_record_digest`` for RECORDs) answers from its cache."""
    known = _RECORD_DIGESTS if record else _DIGESTS
    unread = tuple(status for status in statuses if status not in known)
    if not unread:
        return
    with ThreadPoolExecutor(max_workers=_READERS) as pool:
        tuple(pool.map(_record_digest if record else _digest, unread))


def _digest(status: _Stat) -> str | None:
    """The sha256 of the file's content (None when it cannot be read)."""
    known = _DIGESTS.get(status)
    if known is not None:
        return known
    try:
        with open(status.path, "rb") as handle:
            digest = hashlib.file_digest(handle, "sha256").hexdigest()
    except OSError:
        return None
    _DIGESTS[status] = digest
    return digest


_RECORD_DIGESTS: dict[_Stat, str] = {}


def _record_digest(status: _Stat) -> str | None:
    """The sha256 of a RECORD's rows inside its site directory (None when it cannot be read or parsed).

    A row that starts with ``../`` (or ``/``) names a file outside the site directory — a console
    script, data — and an installer writes the venv's own path into such a script (its shebang), so
    its hash differs between venvs holding the same wheels. No module the analysis reads is among
    them (``_listed_files`` drops them too). The rows are compared as a set of fields, so a RECORD
    another installer ordered or quoted differently digests alike."""
    known = _RECORD_DIGESTS.get(status)
    if known is not None:
        return known
    try:
        with open(status.path, encoding="utf-8", newline="") as handle:
            rows = [tuple(row) for row in csv.reader(handle) if row]
    except (OSError, UnicodeDecodeError, csv.Error):
        return None
    inside = sorted(row for row in rows if not row[0].startswith(("../", "/")))
    digest = hashlib.sha256(json.dumps(inside, separators=(",", ":")).encode("utf-8")).hexdigest()
    _RECORD_DIGESTS[status] = digest
    return digest


def _read_entry(path: Path) -> "_Entry[object] | None":
    """The stored answer, or None when absent or unreadable (the caller computes it again)."""
    try:
        with path.open("rb") as handle:
            entry = pickle.load(handle)
    except (OSError, pickle.UnpicklingError, EOFError, AttributeError, ImportError, IndexError):
        return None
    return entry if isinstance(entry, _Entry) else None


def _write_entry(path: Path, entry: "_Entry[T]") -> None:
    """Store the answer atomically (a reader never sees half a file); a failed write only costs
    the next process one analysis. An answer that does not pickle — a gap of an effect class defined
    inside a function is found again by no name — is not stored either, and its half-written
    temporary file is removed (the answer itself is still returned)."""
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        handle, temporary = tempfile.mkstemp(dir=path.parent, suffix=".tmp")
    except OSError:
        return
    try:
        with os.fdopen(handle, "wb") as out:
            pickle.dump(entry, out, protocol=pickle.HIGHEST_PROTOCOL)
        os.replace(temporary, path)
    except (OSError, pickle.PicklingError, TypeError, AttributeError):
        with contextlib.suppress(OSError):
            os.unlink(temporary)


def _drop_least_used(place: Path) -> None:
    """Keep the ``_KEPT`` answers of an identity used most recently and delete the others."""
    for path in _entries_most_recent_first(place)[_KEPT:]:
        with contextlib.suppress(OSError):
            path.unlink()
