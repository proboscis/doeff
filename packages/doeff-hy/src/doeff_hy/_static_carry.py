"""The carry of doeff-hy-check (`--carry <file>`): a .hy whose inputs did not change since the previous run is not given to pyright; the previous run's pyright diagnostics are carried over instead.

Why: the daily type measurement of agora-controllers (hy-type-trend) gave every .hy in scope (about 3,000) to pyright on each run; the seconds grew with the size of the repo and
the load on the machine, and the run was cut off twice in a row by the 7,200-second limit of the processing stage. The diagnostics pyright emits for one file are
determined only by the expansion of that file, the declarations that fix the types of the names it uses (inside the modules reached by import), and the environment (pyright version, configuration, python search path).
A file for which all of these are the same as in the previous run reuses the previous run's diagnostics as they are.

Inputs (digest per file: InputGraph.inputs_of):
- The file itself: the .hy source, the expanded Python, and the position map (a diagnostic position is mapped back to the .hy position through the expansion and the map).
- The declaration of each name the file uses (one module name: _Node), and the declarations of the names its surface uses, transitively (InputGraph._walk). Surface = the part pyright reads on the caller side
  to decide the type of that name. A class is split into its head and its members (doeff_hy._carry_members): a base of a class the file defines is an input as
  a whole (with its bases as a whole); a class the file uses directly is an input by its head, its bases as used and the members a construction reads (fields,
  class values, __init__, __new__); a class a surface only refers to (a field type, a parameter type) is an input by its head. Any other member is an input only
  when the member is a dunder pyright reads implicitly (operators, iteration, calls) or its name is read by the file or by a surface the walk reached (attribute names, keyword names, class pattern keywords,
  identifier strings). A Protocol, TypedDict, NamedTuple, Enum or a class with keywords is read as a whole, and its member names count as read (a structural
  check compares members by name). Before, every member of every class reached was an input: one new field in a leaf record re-checked every file that
  reached the record through any chain of annotations.
  - A function whose types are all declared (arguments and result) = decorators and signature. If the body is empty (`...`, `pass`, or a raise of NotImplementedError) it is kept as is;
    if it is only a docstring it becomes a mark, and any other body is replaced by a single mark (an empty method of a Protocol counts as a method with no implementation, so whether the body is empty is part of the surface).
  - A class = its head and its members (methods are reduced by the rule for functions above; but a method that assigns to an attribute of self / cls keeps its whole body, since pyright
    infers the attribute type from there, and it is also a member under each attribute it assigns).
  - A function without type declarations, a function with global / nonlocal, a variable, a type alias, etc. = the whole statement (pyright infers the type from the value and the body). At module level,
    import statements are split per name.
  - Docstrings are dropped and line numbers are not looked at (ast.dump without positions): rewriting a description or moving lines is not passed on to the users.
  - __all__: for the declaration of a single name, only whether that name is in __all__ is included (adding another name to __all__ is not passed on to users). A module that writes __all__ in a
    form pyright cannot read (anything other than assignment of a sequence of strings, +=, extend, append), and the whole set of names of a module (star import), use
    the whole of the __all__ statements.
- Where the modules the file imports resolve to (in each directory of the search path, the existing ones among the candidate files pyright may hit: Resolution).
  The digest changes when candidates appear or disappear (a new file hides a previous resolution, or an import that failed to resolve now resolves). The digest of a name declaration also includes the
  resolution of its module.
- The environment fingerprint (Environment.fingerprint): the version of the carry format, the pyright version, the pyright configuration, the python version and search path, the names of the contents of the search-path
  directories under the python prefix that no installed distribution owns (the standard library, stray files in site-packages), the contents of .pth files, and the source of the functions that produce diagnostics (semantics:
  it is a syntax tree, so comments and indentation are not included). The fingerprint is kept in named parts (Environment.parts, the field parts of the carry document), so a run that
  checks everything because the fingerprint changed names the parts that changed.
- Distributions (Environment.distributions): an installed distribution (a dist-info in a search path under the prefix) is an input of the files that reach its top-level modules, not of the
  whole run. A module whose top-level name a distribution provides (its RECORD lists it, or a `-stubs` package of it) resolves to one more candidate, kind `dist:<digest>`, whose digest covers the
  identity (name and version; editable: the name alone) of the distributions that own it and of everything they require (Requires-Dist, transitively: a distribution's types may come from the
  ones it requires). Before, the names of every item in site-packages were in the fingerprint, so adding one dependency to the lock checked every .hy again (about 9,700 files in
  agora-controllers' daily measurement); now it checks the files that reach the new or changed distributions and no other. A dist-info whose RECORD cannot be read owns nothing, and its
  modules stay in the fingerprint (falling to the safe side). The `-stubs` packages an editable distribution installed (InstalledModule.editable_stubs: the types
  of its Hy modules) change while its identity does not, so a module of that name is also resolved there and read per declaration like a source file. Refresh (below) watches for a type that comes from a distribution not declared as a requirement. Search paths whose contents are looked at per file (the root, extraPaths, typings, directories outside the prefix: the checkout of
  doeff installed as editable) are not put into the fingerprint (for an editable dist-info, only the name without the version): even when the pin or version of doeff goes up, only the .hy files that use
  a changed declaration are checked again.
- Place marks (Places): a daily run puts the root under a per-task working directory and puts the checkout of the doeff pin next to the root (the path differs on every run).
  The spelling of the root and the root's parent inside the digest material is replaced by marks (@root, @parent), so measuring the same tree in a different place gives the same digest.

Falling to the safe side: a Python module that cannot be read because of a syntax error gets a different digest on every run (the files that use it are checked every time). A reference that uses a module as a value, and
a star import, depend on all names of that module (_Node name = None). When a name is not in the module, it depends on the targets of star imports, the module's __getattr__, and
the modules under the same name. Names inside function bodies are not distinguished from module names (the same spelling depends on it: this only causes extra checking).

Refresh (refresh_runs): each run re-checks the ceil(count / refresh_runs) files with unchanged inputs whose last check is oldest, counts the files whose result differs
from the carried diagnostics, and reports them (refresh_mismatches in the summary). If this definition of inputs misses a dependency, it shows up here (a file whose pyright answer
varies with the order of checking also shows up here).

Carry document (JSON, version CARRY_VERSION): {"version", "fingerprint", "run", "summary", "files": {relative path: {"inputs", "checked",
"rows": [[line, column, severity, rule, message], …]}}}. run = the run number (1 for a run without a carry); checked = the run number in which the file was given to pyright;
rows = the pyright diagnostics of that run (.hy positions, in pyright's order, before tidying; the tidying (static_check.settle) is applied every time to the carried and the freshly checked ones together).
summary is the field read by the user (scripts/hy_type_trend.hy of agora-controllers): run, checked, carried, reasons, refresh_mismatches, mismatched.

The plan line (plan_line): before any file goes to pyright, the run prints how many files it checks and why. A run that checks everything -- no carry file (absent), an unreadable one
(unreadable), a changed fingerprint (environment, with the changed parts) -- says so before it starts, so it is never silent even when it is cut off in its first group. The other
runs print their counts per reason (new, changed, refresh) and the number carried.

Groups (group_reach): each group is a separate pyright process, which resolves again the declarations of every module its files reach. Before the groups run, the run prints how many
module resolutions the groups need, how many distinct modules they are, the difference (modules resolved again in another group), and the most repeated modules. Checking fewer files
(the distributions above) is what lowers it.

Per-group rewriting (--carry-group): the files to check are split into groups and given to pyright, and each time a group is finished,
an interim document is written (next_record's done = the files already checked). The interim document holds only the current diagnostics of the checked files, the carried files, and the previous run's records of the
refresh files not yet checked; it does not hold new or changed files not yet checked (the next run treats them as new). Even if the user cuts the
tool off by time, the diagnostics of the finished groups remain for the next run. Previously a cut-off run wrote no document, and when the run that checks everything (the run where the environment fingerprint changed) exceeded the limit,
the next run checked everything again and could never finish measuring (13 daily runs, 2026-10-27 to 29).
"""

import ast
import functools
import hashlib
import importlib.abc
import importlib.util
import inspect
import json
import keyword
import math
import os
import re
import sqlite3
import subprocess
import sys
import textwrap
import uuid
from collections import Counter
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, replace
from itertools import groupby
from operator import itemgetter
from pathlib import Path
from types import MappingProxyType
from typing import TypeVar

from doeff_hy._carry_members import assigned_attributes, member_name, split_class
from doeff_hy._carry_reads import attribute_names, implicit

#: Version of the carry document and of how inputs are decided (raise it when the decision changes: it enters the fingerprint, so everything carried from the previous run is checked again).
CARRY_VERSION = 2
#: Default refresh period (runs): even a file with unchanged inputs is checked again once within this number of runs (agora-controllers: 6 daily runs / day over 2 days).
DEFAULT_REFRESH_RUNS = 12
#: Words for the reason a file is checked (keys of the summary's reasons): absent = no carry file (first run); unreadable = the carry file cannot be read;
#: environment = the environment fingerprint differs; new = a file not in the previous run; changed = the inputs changed; refresh = refresh.
REASONS = ("absent", "unreadable", "environment", "new", "changed", "refresh")
#: Upper limit on the number of files, listed by name in the summary, whose answer differed on refresh.
MISMATCH_SHOWN = 20
#: Upper limit on the length of a string constant in the surface that is read as an annotation expression (a long message is not an expression).
_ANNOTATION_TEXT_LIMIT = 400
#: Characters of a string that is read as an annotation (names, attributes, subscripts, unions, strings and numbers inside Literal); a message containing other characters is not read as an expression.
_ANNOTATION_TEXT = re.compile(r"[\w.\[\](),|'\"\s*=-]+")
#: The mark put in place of a reduced body (non-empty body), and the mark for a docstring-only body.
_BODY_MARK = "<body>"
_DOCSTRING_MARK = "<docstring>"
#: The spelling of the pyright version (even if the wrapper tool adds a notice about a newer version, the fingerprint is decided by the version alone).
_PYRIGHT_VERSION = re.compile(r"pyright \d+\.\d+\.\d+")
#: The command that reads the python search path (pyright also asks the same python for the search path).
_PATH_PROBE = (
    "import json, sys; print(json.dumps({'path': sys.path, 'prefix': sys.prefix, "
    "'base': sys.base_prefix, 'version': sys.version}))"
)


@dataclass(frozen=True, order=True)
class CarriedRow:
    """One pyright diagnostic (a .hy position): a row of the carry document (the path is held by the owning CarriedFile)."""

    line: int
    column: int
    severity: str
    rule: str
    message: str


@dataclass(frozen=True)
class Candidate:
    """One candidate for where a module resolves: path and kind (pyi, py, hy, hy-failed, hy-unstaged, package, init, native, typed:<digest of contents>)."""

    path: str
    kind: str


#: Where a module resolves: in search-path order, the sequence of existing candidates. Empty = not on the root, the editable search paths or a stubs package of an
#: editable distribution (the rest of site-packages and the standard library: covered by the fingerprint, or unresolvable).
Resolution = tuple[Candidate, ...]

_V = TypeVar("_V")


def _grouped(pairs: Iterable[tuple[str, _V]]) -> dict[str, tuple[_V, ...]]:
    """Turn a sequence of (key, value) into a tuple of values per key (values in arrival order), to build an index from a name to its declarations."""
    ordered = sorted(
        ((key, order, value) for order, (key, value) in enumerate(pairs)), key=itemgetter(0, 1)
    )
    return {
        key: tuple(value for _, _, value in group)
        for key, group in groupby(ordered, key=itemgetter(0))
    }


def _resolution_json(resolution: Resolution) -> str:
    """To turn a resolution into a string for the digest material."""
    return json.dumps(
        [[candidate.path, candidate.kind] for candidate in resolution], ensure_ascii=False
    )


# --- carry document ------------------------------------------------------------------------------------------------------


@dataclass(frozen=True)
class FileInputs:
    """The input of one file in this run: path = path relative to the root; inputs = the input digest (InputGraph.inputs_of)."""

    path: str
    inputs: str


@dataclass(frozen=True)
class FileRows:
    """The pyright diagnostics of one file in this run (in pyright's order)."""

    path: str
    rows: tuple[CarriedRow, ...]


@dataclass(frozen=True)
class CarriedFile:
    """One file of the carry document: inputs = the input digest when it was checked; checked = the run number when it was checked; rows = the pyright diagnostics of that run (
    in pyright's order, so the output order of a carried run is the same as that of a run that checked everything)."""

    path: str
    inputs: str
    checked: int
    rows: tuple[CarriedRow, ...]


@dataclass(frozen=True)
class CarryRecord:
    """One carry document: fingerprint = the environment fingerprint; run = the run number; files = the record per file (in path order)."""

    fingerprint: str
    run: int
    files: tuple[CarriedFile, ...]
    #: The named parts of the fingerprint (Environment.parts) -- the next run names the parts that changed. Empty in a document written before the parts were kept.
    parts: tuple[tuple[str, str], ...] = ()


class CarryUnreadableError(ValueError):
    """The carry file exists but cannot be read, or its shape or version differs (the caller checks everything: the carry is a shortcut for the measurement and must not be a reason to stop the measurement)."""


def read_carry(path: Path) -> CarryRecord | None:
    """Read the previous run's carry file (None = no file: first run). If it cannot be read or its shape or version differs, CarryUnreadableError."""
    try:
        text = path.read_text(encoding="utf-8")
    except FileNotFoundError:
        return None
    except (OSError, UnicodeDecodeError) as error:
        raise CarryUnreadableError(f"cannot read carry file {path}: {error}") from error
    try:
        loaded: object = json.loads(text)
    except json.JSONDecodeError as error:
        raise CarryUnreadableError(f"carry file {path} is not JSON: {error}") from error
    return _record_of(loaded, path)


def _record_of(loaded: object, path: Path) -> CarryRecord:
    """Read the JSON of a carry document (a JSON boundary: missing fields are not filled with defaults)."""
    match loaded:
        case {"version": int(version), "fingerprint": str(fingerprint), "run": int(run), "files": dict(files)} if (
            version == CARRY_VERSION
        ):
            return CarryRecord(
                fingerprint,
                run,
                tuple(_file_of(str(key), value, path) for key, value in sorted(files.items())),
                _parts_of(_parts_field(loaded), path),
            )
        case {"version": version} if version != CARRY_VERSION:
            raise CarryUnreadableError(
                f"cannot read version {version!r} of carry file {path} (readable version = {CARRY_VERSION})"
            )
        case _:
            raise CarryUnreadableError(
                f"the shape of carry file {path} differs (version, fingerprint, run, and files are required)"
            )


def _parts_field(loaded: object) -> object:
    """The optional field parts of the carry document's JSON (None when absent)."""
    match loaded:
        case {"parts": value}:
            return value
        case _:
            return None


def _parts_of(value: object, path: Path) -> tuple[tuple[str, str], ...]:
    """Read the optional field parts of the carry document (None = absent: a document written before the parts were kept -- empty)."""
    match value:
        case None:
            return ()
        case dict(parts) if all(isinstance(k, str) and isinstance(v, str) for k, v in parts.items()):
            return tuple((str(k), str(v)) for k, v in parts.items())
        case other:
            raise CarryUnreadableError(f"the field parts of carry file {path} is not an object of strings: {other!r}"[:400])


def _file_of(key: str, value: object, path: Path) -> CarriedFile:
    """Read one file of the carry document."""
    match value:
        case {"inputs": str(inputs), "checked": int(checked), "rows": list(rows)}:
            return CarriedFile(key, inputs, checked, tuple(_row_of(row, path) for row in rows))
        case _:
            raise CarryUnreadableError(
                f"{key} in carry file {path} lacks inputs, checked, or rows: {value!r}"[
                    :400
                ]
            )


def _row_of(row: object, path: Path) -> CarriedRow:
    """Read one diagnostic of the carry document."""
    match row:
        case [int(line), int(column), str(severity), str(rule), str(message)]:
            return CarriedRow(line, column, severity, rule, message)
        case _:
            raise CarryUnreadableError(f"the shape of a diagnostic in carry file {path} differs: {row!r}"[:400])


@dataclass(frozen=True)
class ReasonCount:
    """One reason for checking (a REASONS word) and the number of files checked for that reason."""

    reason: str
    count: int


@dataclass(frozen=True)
class Summary:
    """The numbers of one carry run: checked = files given to pyright; carried = files whose previous diagnostics were carried; reasons = counts per reason for checking (in the order of REASONS);
    mismatched = files re-checked on refresh whose answer differed from the carried diagnostics."""

    run: int
    checked: int
    carried: int
    reasons: tuple[ReasonCount, ...]
    mismatched: tuple[str, ...]

    def as_json(self) -> dict[str, object]:
        """Shape the summary field of the carry document read by users (a JSON boundary: names up to MISMATCH_SHOWN, counts for all)."""
        return {
            "run": self.run,
            "checked": self.checked,
            "carried": self.carried,
            "reasons": {count.reason: count.count for count in self.reasons},
            "refresh_mismatches": len(self.mismatched),
            "mismatched": list(self.mismatched[:MISMATCH_SHOWN]),
        }

    def line(self) -> str:
        """Make a one-line description for people of how many were checked and how many carried in this run (printed to standard error)."""
        reasons = (
            ", ".join(f"{count.reason} {count.count}" for count in self.reasons if count.count)
            or "none"
        )
        shown = ", ".join(self.mismatched[:MISMATCH_SHOWN])
        mismatch = f": {shown}" if self.mismatched else ""
        return (
            f"carry (run {self.run}): checked with pyright: {self.checked} .hy files, carried from previous run: {self.carried} .hy files"
            f" (reasons for checking: {reasons}); answer differed on refresh: {len(self.mismatched)} files{mismatch}"
        )


def carry_text(record: CarryRecord, summary: Summary) -> str:
    """Turn the carry document into a JSON string (a JSON boundary: files in path order; the same content gives the same string)."""
    files = {
        carried.path: {
            "inputs": carried.inputs,
            "checked": carried.checked,
            "rows": [
                [row.line, row.column, row.severity, row.rule, row.message] for row in carried.rows
            ],
        }
        for carried in sorted(record.files, key=lambda f: f.path)
    }
    document = {
        "version": CARRY_VERSION,
        "fingerprint": record.fingerprint,
        "run": record.run,
        "summary": summary.as_json(),
        **({"parts": dict(record.parts)} if record.parts else {}),
        "files": files,
    }
    return json.dumps(document, ensure_ascii=False, separators=(",", ":")) + "\n"


def write_carry(path: Path, text: str) -> None:
    """Keep this run's carry document for the next run (write under another name in the same directory and then replace, so if cut off midway the previous run's one remains)."""
    temporary = path.with_name(f".{path.name}.{os.getpid()}.tmp")
    temporary.write_text(text, encoding="utf-8")
    temporary.replace(path)


# --- deciding which files to check ----------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Checking:
    """One file to give to pyright in this run: reason = the reason (a REASONS word); before = the previous run's record when checking for a refresh (compared with the re-checked answer;
    None if not a refresh)."""

    path: str
    reason: str
    before: CarriedFile | None = None


@dataclass(frozen=True)
class Plan:
    """The carry plan of this run: checking = files to give to pyright; carried = files whose previous diagnostics are carried; run = the number of this run."""

    checking: tuple[Checking, ...]
    carried: tuple[CarriedFile, ...]
    run: int

    @property
    def checked_paths(self) -> frozenset[str]:
        """The set of relative paths of the files to give to pyright (to select the files to check)."""
        return frozenset(checking.path for checking in self.checking)


def plan_carry(
    previous: CarryRecord | CarryUnreadableError | None,
    fingerprint: str,
    inputs: Sequence[FileInputs],
    refresh_runs: int,
) -> Plan:
    """Pure: decide the files to check and the files to carry in this run, from the previous run's carry (None = none; CarryUnreadableError = unreadable) and the current inputs."""
    if (
        previous is None
        or isinstance(previous, CarryUnreadableError)
        or previous.fingerprint != fingerprint
    ):
        reason = (
            "absent"
            if previous is None
            else "unreadable"
            if isinstance(previous, CarryUnreadableError)
            else "environment"
        )
        run = previous.run + 1 if isinstance(previous, CarryRecord) else 1
        return Plan(tuple(Checking(file.path, reason) for file in inputs), (), run)
    known = {
        carried.path: carried for carried in previous.files
    }  # index from path to the previous run's record (local to this function)
    moved = tuple(
        Checking(file.path, "new" if before is None else "changed")
        for file in inputs
        if (before := known.get(file.path)) is None or before.inputs != file.inputs
    )
    moved_paths = frozenset(checking.path for checking in moved)
    same = tuple(known[file.path] for file in inputs if file.path not in moved_paths)
    quota = math.ceil(len(inputs) / refresh_runs) if refresh_runs > 0 else 0
    refreshed = tuple(sorted(same, key=lambda carried: (carried.checked, carried.path))[:quota])
    refreshed_paths = frozenset(carried.path for carried in refreshed)
    return Plan(
        (*moved, *(Checking(carried.path, "refresh", carried) for carried in refreshed)),
        tuple(carried for carried in same if carried.path not in refreshed_paths),
        previous.run + 1,
    )


def next_record(  # noqa: DOEFF006 — a small internal grouped return
    plan: Plan,
    fingerprint: str,
    inputs: Sequence[FileInputs],
    fresh: Sequence[FileRows],
    done: frozenset[str] | None = None,
    parts: tuple[tuple[str, str], ...] = (),
) -> tuple[CarryRecord, Summary]:
    """Pure: build this run's carry document and counts (checked files get the current diagnostics `fresh` and the current number; carried files keep the previous run's record). done =
    the files finished in the interim document of a group run (None = everything finished); the previous run's records of refresh files not yet checked are kept as they are, and
    new or changed files not yet checked are not kept (header comment "per-group rewriting"). The counts also count only the finished files."""
    answered = {
        rows.path: rows.rows for rows in fresh
    }  # index from path to this run's diagnostics (local to this function)
    carried = {
        kept.path: kept for kept in plan.carried
    }  # index from path to the record to carry (local to this function)
    checked = plan.checked_paths if done is None else plan.checked_paths & done
    waiting = {
        checking.path: checking.before
        for checking in plan.checking
        if checking.path not in checked and checking.before is not None
    }  # previous run's records of refresh files not yet checked (local to this function)
    files = tuple(
        CarriedFile(file.path, file.inputs, plan.run, answered.get(file.path, ()))
        if file.path in checked
        else carried[file.path]
        if file.path in carried
        else waiting[file.path]
        for file in inputs
        if file.path in checked or file.path in carried or file.path in waiting
    )
    finished = tuple(checking for checking in plan.checking if checking.path in checked)
    mismatched = tuple(
        sorted(
            checking.path
            for checking in finished
            if checking.before is not None
            and sorted(checking.before.rows) != sorted(answered.get(checking.path, ()))
        )
    )
    reasons = tuple(
        ReasonCount(reason, sum(1 for checking in finished if checking.reason == reason))
        for reason in REASONS
    )
    summary = Summary(plan.run, len(finished), len(plan.carried), reasons, mismatched)
    return CarryRecord(fingerprint, plan.run, files, parts), summary


#: The reasons that check every file (no previous diagnostics can be carried).
EVERYTHING_REASONS = ("absent", "unreadable", "environment")


def plan_line(
    plan: Plan,
    total: int,
    previous: "CarryRecord | CarryUnreadableError | None",
    parts: Sequence[tuple[str, str]],
) -> str:
    """Pure: the one line, printed before any file is given to pyright, that says how many files this run checks and why (header comment "the plan line").
    When everything is checked, the line names the reason -- no carry file, an unreadable one (with the error), or the fingerprint parts that changed -- so a run
    that checks everything never does so silently, even when it is cut off before the first group ends."""
    counts = Counter(checking.reason for checking in plan.checking)
    everything = next((reason for reason in EVERYTHING_REASONS if counts.get(reason)), None)
    head = f"carry plan (run {plan.run}): checking {len(plan.checking)} of {total} .hy files"
    if everything is not None:
        match previous:
            case None:
                why = "no carry file from a previous run"
            case CarryUnreadableError() as error:
                why = f"the carry file is unreadable: {str(error)[:200]}"
            case CarryRecord(parts=()):
                why = "the environment fingerprint changed (the previous carry does not name its parts)"
            case CarryRecord(parts=before):
                changed = changed_parts(before, parts)
                why = f"the environment fingerprint changed in: {', '.join(changed) or 'an unnamed part'}"
        return f"{head} -- everything, reason {everything}: {why}"
    reasons = ", ".join(f"{reason} {counts[reason]}" for reason in REASONS if counts.get(reason)) or "none"
    return f"{head} (reasons: {reasons}), carrying {len(plan.carried)}"


# --- environment fingerprint ---------------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Place:
    """One place that differs per run: path = the spelling in this run; mark = the mark that is the same across runs."""

    path: str
    mark: str


@dataclass(frozen=True)
class Places:
    """Replace the spelling of per-run places inside digest material with marks (header comment "place marks"). places = from the longest spelling; pattern = a regex that matches any of
    them and picks it up only where it is followed by a path continuation (/) or a delimiter (the matched group number is the index in places + 1)."""

    places: tuple[Place, ...]
    pattern: re.Pattern[str] | None

    def spell(self, text: str) -> str:
        """Replace the spelling of places inside text with marks."""
        if self.pattern is None:
            return text
        return self.pattern.sub(lambda hit: self.places[(hit.lastindex or 1) - 1].mark, text)


def places_of(root: Path) -> Places:
    """Build the set of places that replace the root with @root and the root's parent (the sibling where the doeff pin checkout is put) with @parent (both the absolute and
    the resolved spelling, so a spelling through a symlink gets the same mark)."""
    absolute = Path(os.path.normpath(root.absolute()))
    pairs = [(absolute, "@root"), (absolute.resolve(), "@root")]
    if absolute.parent != absolute:
        pairs.extend([(absolute.parent, "@parent"), (absolute.resolve().parent, "@parent")])
    places = tuple(
        sorted(
            {Place(str(path), mark) for path, mark in pairs if path.parent != path},
            key=lambda place: (-len(place.path), place.path),
        )
    )
    if not places:
        return Places((), None)
    alternatives = "|".join(f"({re.escape(place.path)})" for place in places)
    return Places(places, re.compile(f"(?:{alternatives})" + r"(?=[/\"'\s,;:\])]|$)"))


@dataclass(frozen=True)
class InstalledModule:
    """A top-level module name the installed distributions provide, with the digest and the editable `-stubs` dirs that stand for its types."""

    name: str
    #: The digest of the identities of the distributions that decide its types.
    digest: str
    #: The directories under the prefix that hold a `<name>-stubs` package an editable distribution installed. Their contents change without the
    #: distribution's version changing, so a module of this name is also resolved there and read file by file, like the editable sources.
    editable_stubs: tuple[Path, ...] = ()


@dataclass(frozen=True)
class Environment:
    """One run's environment inputs that decide diagnostics (the fingerprint with its named parts, the per-file search paths, the installed modules, the place marks).

    The searched paths are the directories outside the prefix (directories of editable checkouts); the places are the marks inside the digest material."""

    fingerprint: str
    searched: tuple[Path, ...]
    places: Places
    #: The modules in site-packages (header comment "distributions"). A module of a distribution resolves to a "dist" candidate carrying its digest, so
    #: the files that reach it are checked again when it changes.
    distributions: tuple[InstalledModule, ...] = ()
    #: The named parts of the fingerprint (part name -> digest): when the fingerprint differs from the previous run, the run names the parts that changed.
    parts: tuple[tuple[str, str], ...] = ()


class CarryDigestError(RuntimeError):
    """The import closure of the carry analysis code cannot be determined (unreadable or unparsable module,
    dynamic import, relative import leaving the package, or an external import without source). Raised loudly
    instead of silently falling back to a narrower digest that could reuse stale cached results."""


@dataclass(frozen=True)
class _ClosureModule:
    """One module in the analysis import closure: its module name (or `<name>@outside`) and syntax digest."""

    name: str
    syntax_digest: str


@dataclass(frozen=True)
class _PackageModule:
    """An import targeting a module inside the analyzed package."""

    module: str


@dataclass(frozen=True)
class _PackageMember:
    """A named import from the analyzed package root (either a submodule or an `__init__` binding)."""

    name: str


@dataclass(frozen=True)
class _PackageStar:
    """A star import from the analyzed package root, resolved to `__init__`."""


@dataclass(frozen=True)
class _OutsideModule:
    """An import targeting a non-stdlib module outside the analyzed package."""

    module: str


_FollowableImport = _PackageModule | _PackageMember | _PackageStar | _OutsideModule


def _module_source(fullname: str) -> str:
    """Read a module's source via importlib without referencing module location attributes."""
    try:
        spec = importlib.util.find_spec(fullname)
    except (ImportError, ValueError) as error:
        raise CarryDigestError(f"cannot locate {fullname} for the carry digest: {error}") from error
    if spec is None or spec.loader is None or not isinstance(spec.loader, importlib.abc.InspectLoader):
        raise CarryDigestError(f"{fullname} has no readable source for the carry digest")
    try:
        source = spec.loader.get_source(fullname)
    except (OSError, ImportError, UnicodeDecodeError) as error:
        raise CarryDigestError(f"cannot read {fullname} for the carry digest: {error}") from error
    if source is None:
        raise CarryDigestError(f"{fullname} returned no source for the carry digest")
    return source


def _module_exists(fullname: str) -> bool:
    """Whether fullname resolves to an importable module spec."""
    try:
        return importlib.util.find_spec(fullname) is not None
    except (ImportError, ValueError):
        return False


def _classified(module: str, package: str) -> _PackageModule | _OutsideModule | None:
    """Classify an absolute import as same-package, outside, or None for stdlib and `__future__`."""
    top, _, rest = module.partition(".")
    if top == package:
        return _PackageModule(rest.split(".")[0] if rest else "__init__")
    if top in sys.stdlib_module_names or top == "__future__":
        return None
    return _OutsideModule(module)


def _member_edge(name: str) -> _PackageMember | _PackageStar:
    """Convert a package-root import alias into a typed member or star edge."""
    return _PackageStar() if name == "*" else _PackageMember(name)


def _imports_of(tree: ast.AST, name: str, package: str) -> tuple[_FollowableImport, ...]:
    """Return every followable import edge from a parsed module tree, rejecting unfollowable imports."""
    return tuple(_iter_imports_of(tree, name, package))


def _iter_imports_of(tree: ast.AST, name: str, package: str) -> Iterator[_FollowableImport]:
    """Yield every followable import edge found in a parsed module tree so unfollowable imports fail loudly."""
    for node in ast.walk(tree):
        match node:
            case ast.Import(names=aliases):
                for alias in aliases:
                    classified = _classified(alias.name, package)
                    if classified is not None:
                        yield classified
            case ast.ImportFrom(level=0, module=module, names=aliases) if module == package:
                yield from (_member_edge(alias.name) for alias in aliases)
            case ast.ImportFrom(level=0, module=str(module)):
                classified = _classified(module, package)
                if classified is not None:
                    yield classified
            case ast.ImportFrom(level=1, module=None, names=aliases):
                yield from (_member_edge(alias.name) for alias in aliases)
            case ast.ImportFrom(level=1, module=str(module)):
                yield _PackageModule(module.split(".")[0])
            case ast.ImportFrom():
                raise CarryDigestError(
                    f"{name}:{node.lineno}: a relative import out of the package cannot be followed"
                )
            case ast.Name(id="__import__") | ast.Attribute(attr="import_module"):
                raise CarryDigestError(f"{name}:{node.lineno}: a dynamic import cannot be followed")
            case _:
                pass


def _parse_module_source(source: str, name: str) -> ast.Module:
    """Parse one module's source through the shared syntax parser for import discovery and hashing."""
    try:
        return _parse_syntax(source, name)
    except (SyntaxError, ValueError) as error:
        raise CarryDigestError(f"cannot parse {name} for the carry digest: {error}") from error


def _module_digest(tree: ast.AST) -> str:
    """Digest a parsed module tree through the shared syntax-tree normalization."""
    return _digest((_syntax_of_tree(tree),))


def _package_closure(package: str, start: str) -> tuple[_ClosureModule, ...]:
    """Return sorted syntax digests of every module reached by following imports from `package.start` inside `package`.
    External (non-stdlib, non-package) modules are digested by their own syntax tree without following their imports."""
    found: dict[str, _ClosureModule] = {}
    outside: set[str] = set()
    pending: tuple[str, ...] = (start,)
    while pending:
        module, *rest = pending
        pending = tuple(rest)
        if module in found:
            continue
        fullname = f"{package}.{module}"
        tree = _parse_module_source(_module_source(fullname), module)
        found[module] = _ClosureModule(module, _module_digest(tree))
        for edge in _imports_of(tree, module, package):
            match edge:
                case _PackageModule(module=target):
                    pending = (*pending, target)
                case _PackageMember(name=member):
                    pending = (*pending, member if _module_exists(f"{package}.{member}") else "__init__")
                case _PackageStar():
                    pending = (*pending, "__init__")
                case _OutsideModule(module=external):
                    outside.add(external)
    for external in sorted(outside):
        ext_tree = _parse_module_source(_module_source(external), external)
        key = f"{external}@outside"
        found[key] = _ClosureModule(key, _module_digest(ext_tree))
    return tuple(found[name] for name in sorted(found))


def _package_closure_digest(package: str, start: str) -> str:
    """Digest the sorted syntax trees of `package.start` and every module in its import closure."""
    return _digest(
        f"{entry.name}={entry.syntax_digest}" for entry in _package_closure(package, start)
    )


@functools.cache
def _analysis_closure_digest() -> str:
    """Cache the import-closure digest of this carry module so every check pays the AST walk once."""
    package, _, start = __name__.rpartition(".")
    return _package_closure_digest(package, start)


def semantics_digest(functions: Iterable[Callable[..., object]]) -> str:
    """Build the digest of the source of the functions that produce pyright diagnostics and map them back to .hy positions,
    and of the import closure of this module inside its package (if any of them changes, the previous run's diagnostics are not carried).
    Module sources are discovered by walking imports and read via importlib (not from a place path; tested by
    test_doeff_hy_sources_do_not_read_their_place in tests/test_static_cache.py). The material is the syntax tree (_syntax_of), and a rewrite
    of comments, indentation, or blank lines alone does not change the fingerprint (on 2026-10-17 adding four `# noqa` comment lines made every .hy be checked again)."""
    return _digest(
        (
            *(_syntax_of(inspect.getsource(function)) for function in functions),
            _analysis_closure_digest(),
        )
    )


def _parse_syntax(source: str, filename: str = "<unknown>") -> ast.Module:
    """Pure: parse dedented Python source into a syntax tree for digesting."""
    return ast.parse(textwrap.dedent(source), filename=filename)


def _syntax_of_tree(tree: ast.AST) -> str:
    """Pure: render a syntax tree without comments, indentation, or blank lines."""
    return ast.dump(tree)


def _syntax_of(source: str) -> str:
    """Pure: the spelling of the syntax tree of the source (ast.dump, dropping comments, indentation, and blank lines), so a rewrite that does not change meaning does not change the fingerprint."""
    return _syntax_of_tree(_parse_syntax(source))


def _pyright_version(pyright: str) -> str:
    """Read pyright version directly from installed package.json when using the default 'pyright' command (~0.001s, no Node spawn); otherwise run `<pyright> --version`."""
    if pyright == "pyright":
        try:
            spec = importlib.util.find_spec("pyright")
            pkg_origin = spec.origin if spec is not None else None
            if isinstance(pkg_origin, str):
                pkg_json = Path(pkg_origin).parent / "dist" / "package.json"
                if pkg_json.is_file():
                    data: object = json.loads(pkg_json.read_text(encoding="utf-8"))
                    if isinstance(data, dict):
                        ver = data.get("version")
                        if isinstance(ver, str):
                            named = _PYRIGHT_VERSION.search(f"pyright {ver}")
                            if named is not None:
                                return named.group(0)
        except Exception:
            pass
    version = subprocess.run([pyright, "--version"], capture_output=True, text=True, check=False)
    named = _PYRIGHT_VERSION.search(version.stdout + version.stderr)
    if version.returncode != 0 or named is None:
        raise RuntimeError(
            f"cannot read the pyright version (exit {version.returncode}): {(version.stdout + version.stderr)[:400]}"
        )
    return named.group(0)


def _python_probe_key(python: str) -> str:
    """Content key for caching the `-B -I` python search-path probe across runs of the same venv."""
    py_path = Path(python)
    try:
        resolved = py_path.resolve()
        st = resolved.stat()
        exe_sig = f"{resolved}:{st.st_mtime_ns}:{st.st_size}"
    except OSError:
        exe_sig = python
    cfg_path = py_path.parent.parent / "pyvenv.cfg"
    cfg_sig = _text_of(cfg_path) if cfg_path.is_file() else ""
    return _digest(("env-probe-v1", python, exe_sig, cfg_sig))


@dataclass(frozen=True)
class _PythonProbe:
    path: list[object]
    prefix: str
    base: str
    version: str


def _probe_python_path(python: str, cache_dir: Path | None) -> _PythonProbe:
    """Run `[python, '-B', '-I', '-c', _PATH_PROBE]` or return its cached result from cache_dir (~0.001s on hit)."""
    cache_path: Path | None = None
    key = ""
    if cache_dir is not None:
        key = _python_probe_key(python)
        cache_path = cache_dir / f"env-probe-v1-{key[:24]}.json"
        try:
            cached: object = json.loads(cache_path.read_text(encoding="utf-8"))
            match cached:
                case {
                    "key": str(saved_key),
                    "path": list(listed),
                    "prefix": str(prefix),
                    "base": str(base),
                    "version": str(python_version),
                } if saved_key == key:
                    return _PythonProbe(listed, prefix, base, python_version)
        except (OSError, ValueError):
            pass
    probed = subprocess.run(
        [python, "-B", "-I", "-c", _PATH_PROBE], capture_output=True, text=True, check=False
    )
    try:
        answer: object = json.loads(probed.stdout)
    except json.JSONDecodeError as error:
        raise RuntimeError(
            f"cannot read the python search path (exit {probed.returncode}): {probed.stderr[:400]}"
        ) from error
    match answer:
        case {
            "path": list(listed),
            "prefix": str(prefix),
            "base": str(base),
            "version": str(python_version),
        }:
            if cache_path is not None:
                try:
                    cache_path.parent.mkdir(parents=True, exist_ok=True)
                    tmp = cache_path.with_name(f".{cache_path.name}.{os.getpid()}.tmp")
                    tmp.write_text(
                        json.dumps(
                            {
                                "key": key,
                                "path": listed,
                                "prefix": prefix,
                                "base": base,
                                "version": python_version,
                            },
                            ensure_ascii=False,
                        ),
                        encoding="utf-8",
                    )
                    os.replace(tmp, cache_path)
                except OSError:
                    pass
            return _PythonProbe(listed, prefix, base, python_version)
        case _:
            raise RuntimeError(f"the shape of the python search path differs: {probed.stdout[:400]}")


def probe_environment(
    settings: Mapping[str, object],
    python: str,
    pyright: str,
    semantics: str,
    places: Places,
    cache_dir: Path | None = None,
) -> Environment:
    """Build the environment fingerprint (read the pyright version and the python search path; RuntimeError if they cannot be read). The spelling of places inside the configuration, search path, and .pth
    contents is replaced by marks (places)."""
    pyright_ver = _pyright_version(pyright)
    probed = _probe_python_path(python, cache_dir)
    listed, prefix, base, python_version = probed.path, probed.prefix, probed.base, probed.version
    entries = tuple(str(e) for e in listed if isinstance(e, str) and e and Path(e).is_dir())
    fixed = tuple(Path(p).resolve() for p in (prefix, base))
    under_prefix = {
        entry: any(Path(entry).resolve().is_relative_to(f) for f in fixed) for entry in entries
    }
    prefixed = tuple(entry for entry in entries if under_prefix[entry])
    installed = [_installed(Path(entry)) for entry in prefixed]
    listings = [
        [entry, _listing(Path(entry), found.owned)]
        for entry, found in zip(prefixed, installed, strict=True)
    ]
    searched = tuple(
        dict.fromkeys(
            Path(os.path.normpath(Path(e).absolute())) for e in entries if not under_prefix[e]
        )
    )
    parts = (
        ("carry-version", str(CARRY_VERSION)),
        ("pyright", pyright_ver),
        (
            "settings",
            places.spell(json.dumps(dict(settings), sort_keys=True, ensure_ascii=False, default=str)),
        ),
        ("python", python_version),
        ("search-path", places.spell(json.dumps(listed, ensure_ascii=False, default=str))),
        ("search-path-contents", places.spell(json.dumps(listings, ensure_ascii=False))),
        ("semantics", semantics),
    )
    fingerprint = _digest(text for _, text in parts)
    return Environment(
        fingerprint,
        searched,
        places,
        _installed_modules(prefixed, installed),
        tuple((name, _digest((text,))) for name, text in parts),
    )


def changed_parts(
    before: Sequence[tuple[str, str]], after: Sequence[tuple[str, str]]
) -> tuple[str, ...]:
    """Pure: the names of the fingerprint parts that differ between two runs (a part present on one side only counts as changed; an empty `before` -- a
    carry written before the parts were kept -- names nothing, the caller says the parts are unknown)."""
    if not before:
        return ()
    old = dict(before)
    new = dict(after)
    return tuple(name for name in dict.fromkeys((*old, *new)) if old.get(name) != new.get(name))


def _listing(place: Path, owned: frozenset[str] = frozenset()) -> list[str]:
    """Make the fingerprint material that covers the type of one search path under the prefix: the names of its contents and the contents of .pth files. Items owned
    by an installed distribution (its dist-info and the top-level modules its RECORD lists: `owned`) are left out -- they are inputs of the files that reach them
    (header comment "distributions"). For the dist-info of a distribution installed as editable, use the name without the version (the contents are covered by
    the per-file digests of the search path; on 2026-10-17 merely raising the doeff version 0.5.0 -> 0.6.0 -> 0.7.0 made every .hy be checked again twice)."""
    return [
        piece
        for name in sorted(os.listdir(place))
        if name != "__pycache__" and (name.endswith(".pth") or _top_of(name) not in owned)
        for piece in _listed(place, name)
    ]


@dataclass(frozen=True)
class _Distribution:
    """One installed distribution: key = the normalized name; identity = name and version (editable: the name alone); requires = normalized names of Requires-Dist;
    tops = the top-level module names its RECORD lists; editable = installed from a source checkout."""

    key: str
    identity: str
    requires: tuple[str, ...]
    tops: tuple[str, ...]
    editable: bool


@dataclass(frozen=True)
class _Installed:
    """The distributions of one search path under the prefix and the item names they own (their dist-info and top-level modules: left out of the fingerprint)."""

    distributions: tuple[_Distribution, ...]
    owned: frozenset[str]


#: The head of a requirement (PEP 508 name) and the separators a normalized name folds (PEP 503).
_REQUIREMENT_NAME = re.compile(r"^\s*([A-Za-z0-9][A-Za-z0-9._-]*)")
_NAME_SEPARATORS = re.compile(r"[-_.]+")


def _normalized(name: str) -> str:
    """The normalized distribution name (PEP 503) -- Requires-Dist and the dist-info name spell the same distribution differently."""
    return _NAME_SEPARATORS.sub("-", name).lower()


def _top_of(name: str) -> str:
    """The top-level module an item of a search path provides (`pkg`, `mod.py`, `mod.pyi`, `_x.cpython-312-x86_64-linux-gnu.so`, `pkg-stubs` -> its own name for
    stubs), or the item name itself for anything else (dist-info, data files)."""
    if name.endswith((".dist-info", ".egg-info", ".data", ".pth")):
        return name
    head = name.split(".", 1)[0]
    return head if head else name


def _installed(place: Path) -> _Installed:
    """Read the distributions installed in one search path (dist-info METADATA for name, version, and Requires-Dist; RECORD for the top-level modules). A dist-info
    without a readable RECORD owns only itself -- its modules stay in the fingerprint (falling to the safe side)."""
    try:
        names = sorted(os.listdir(place))
    except OSError:
        return _Installed((), frozenset())
    found: list[_Distribution] = []
    owned: set[str] = set()
    for name in names:
        if not name.endswith(".dist-info"):
            continue
        info = place / name
        fields = _metadata_fields(_text_of(info / "METADATA"))
        dist_name = (fields.get("Name") or (name.split("-", 1)[0],))[0]
        version = (fields.get("Version") or (name[: -len(".dist-info")].split("-", 1)[-1],))[0]
        requires = tuple(
            sorted(
                {
                    _normalized(hit.group(1))
                    for required in fields.get("Requires-Dist", ())
                    if (hit := _REQUIREMENT_NAME.match(required)) is not None
                }
            )
        )
        editable = _editable(info)
        identity = f"editable:{_normalized(dist_name)}" if editable else f"{_normalized(dist_name)}=={version}"
        tops = _record_tops(info / "RECORD")
        found.append(_Distribution(_normalized(dist_name), identity, requires, tops, editable))
        owned.add(name)
        owned.update(tops)
    return _Installed(tuple(found), frozenset(owned))


def _metadata_fields(text: str) -> dict[str, tuple[str, ...]]:
    """The header fields of a METADATA file (RFC 822 style: the body after the first blank line is the description and is not read)."""
    pairs: list[tuple[str, str]] = []
    for line in text.splitlines():
        if not line.strip():
            break
        if ":" in line and not line[0].isspace():
            key, value = line.split(":", 1)
            pairs.append((key.strip(), value.strip()))
    return _grouped(pairs)


def _record_tops(record: Path) -> tuple[str, ...]:
    """The top-level module names a RECORD lists (the first component of each installed path, without .dist-info, .data, .pth, parent references, or __pycache__)."""
    try:
        text = record.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ()
    tops = {
        _top_of(first)
        for line in text.splitlines()
        if line and not line.startswith(("..", "/", '"'))
        for first in (line.split(",", 1)[0].split("/", 1)[0],)
        if first != "__pycache__" and not first.endswith((".dist-info", ".data", ".pth"))
    }
    return tuple(sorted(tops))


def _installed_modules(places: Sequence[str], installed: Sequence[_Installed]) -> tuple[InstalledModule, ...]:
    """Pure: return one InstalledModule per top-level module name of the distributions installed in places (installed = what each place holds, in the same order).

    The digest covers the identities of the distributions that own the name or its `-stubs` package, together with the distributions they require
    (transitively -- the types of a distribution may come from the ones it requires). A requirement that is not installed adds nothing (an extra, or a
    marker for another platform). The stubs dirs are the places where an editable distribution installed the `-stubs` package of the name."""
    by_key = {dist.key: dist for found in installed for dist in found.distributions}
    owners: dict[str, set[str]] = {}
    for dist in by_key.values():
        for top in dist.tops:
            owners.setdefault(top.removesuffix("-stubs"), set()).add(dist.key)

    def closure(keys: Iterable[str]) -> frozenset[str]:
        seen: set[str] = set()
        pending = list(keys)
        while pending:
            key = pending.pop()
            if key in seen or key not in by_key:
                continue
            seen.add(key)  # noqa: DOEFF007 - the walk keeps its own visited set
            pending.extend(by_key[key].requires)  # noqa: DOEFF007 - the walk keeps its own work list
        return frozenset(seen)

    stubs = _grouped(
        (top.removesuffix("-stubs"), Path(place))
        for place, found in zip(places, installed, strict=True)
        for dist in found.distributions
        if dist.editable
        for top in dist.tops
        if top.endswith("-stubs")
    )
    return tuple(
        InstalledModule(top, _digest(sorted(by_key[key].identity for key in closure(keys))), stubs.get(top, ()))
        for top, keys in sorted(owners.items())
    )


def _listed(place: Path, name: str) -> tuple[str, ...]:
    """Fingerprint material for one item of a search path (.pth: name and contents; editable dist-info: the name without the version; others: the name)."""
    if name.endswith(".pth"):
        return (name, _text_of(place / name))
    if name.endswith(".dist-info") and _editable(place / name):
        return (f"editable:{name.split('-', 1)[0]}",)
    return (name,)


def _editable(dist_info: Path) -> bool:
    """Whether a dist-info is an editable install (dir_info.editable in direct_url.json, PEP 610; if unreadable, treated as not editable)."""
    try:
        answer: object = json.loads((dist_info / "direct_url.json").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return False
    match answer:
        case {"dir_info": {"editable": True}}:
            return True
        case _:
            return False


def _text_of(path: Path) -> str:
    """The contents of a small file (the reason if unreadable): fingerprint material."""
    try:
        return path.read_text(encoding="utf-8", errors="replace")
    except OSError as error:
        return f"unreadable: {error}"


def _digest(parts: Iterable[str]) -> str:
    """Turn a sequence of strings into one sha256 (lengths are put first when joining, so a mix-up of delimiters never gives the same digest to different sequences)."""
    hasher = hashlib.sha256()
    for part in parts:
        encoded = part.encode("utf-8")
        hasher.update(len(encoded).to_bytes(8, "big"))
        hasher.update(encoded)
    return hasher.hexdigest()


# --- reading the contents of a module -------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Imported:
    """One destination of an import: module = the spelling of the imported module; level = relative depth; name = the from-name (None = the module itself);
    whole = the full spelling of the imported module (a.b.c) when `import a.b.c` (without as) bound the root name."""

    module: str
    level: int
    name: str | None = None
    whole: str | None = None

    @property
    def imported_module(self) -> "Imported":
        """The imported module itself (dropping the from-name; `import a.b.c` gives a.b.c), to look up whether and where it resolves."""
        return Imported(self.whole if self.whole is not None else self.module, self.level)


@dataclass(frozen=True)
class Statement:
    """The surface of one module-level statement: surface = ast.dump of the reduced statement (without positions); chains = the chains of names and attributes the surface reads; imports = name -> destination bound by imports inside the surface
    (including imports inside a function that kept its body: an index to look up the destination from a name); binds = name -> destination bound by this statement through import at module level
    (also an index)."""

    surface: str
    chains: tuple[tuple[str, ...], ...]
    imports: Mapping[str, tuple[Imported, ...]]
    binds: Mapping[str, tuple[Imported, ...]]
    #: The member names the surface may read (doeff_hy._carry_members.attribute_names): a reader that reaches this surface also reads those members.
    attrs: frozenset[str] = frozenset()


@dataclass(frozen=True)
class ClassParts:
    """A module-level class split for the carry (doeff_hy._carry_members.split_class).

    head is the class without its members (decorators, bases, keywords, the other body statements). bases are the chains of the base expressions: a reader
    of the whole class reads its bases as a whole. statements are the member statements. members map a member name to indexes into statements, and a
    method that assigns self attributes is under each of those names too. built are the members a construction reads: fields and class values, __init__
    and __new__, since a dataclass builds its constructor from the fields.
    """

    head: Statement
    bases: tuple[tuple[str, ...], ...]
    statements: tuple[Statement, ...]
    members: Mapping[str, tuple[int, ...]]
    built: frozenset[str] = frozenset()


@dataclass(frozen=True)
class Exports:
    """What a module says about __all__."""

    #: ast.dump of the statements that read or write __all__.
    header: str
    #: The names of __all__ (None when there is no __all__ or a statement not in a form pyright can read exists: the header is then put in each per-name section too).
    exported: frozenset[str] | None


@dataclass(frozen=True)
class Scope:
    """How the head of a chain resolves at module level."""

    #: Names bound by non-import statements.
    defined: frozenset[str]
    #: Name -> destination bound by module-level imports (an index).
    module_imports: Mapping[str, tuple[Imported, ...]]
    #: Targets of star imports.
    stars: tuple[Imported, ...]


@dataclass(frozen=True)
class ParsedFacts:
    """The reading of one module file that parsed."""

    #: Surfaces of the module-level statements.
    statements: tuple[Statement, ...]
    #: Name -> index of the statement that binds it (an index to look up a declaration from a name).
    bound: Mapping[str, tuple[int, ...]]
    #: Class name -> its split, for a class bound by exactly one module-level class statement that can be split (other classes are read as a whole).
    classes: Mapping[str, ClassParts]
    #: How chain heads resolve.
    scope: Scope
    #: What the module says about __all__.
    exports: Exports


@dataclass(frozen=True)
class VolatileFacts:
    """The reading of one module file that cannot be read (a syntax error, an undecodable file): it gets a different digest on every run."""


#: The reading of one module file.
Facts = ParsedFacts | VolatileFacts

_VOLATILE = VolatileFacts()


@dataclass(frozen=True)
class _AllStep:
    """One statement that writes __all__: resets = whether it assigns (discarding earlier names) or adds (+=, extend, append); names = the names in that statement."""

    resets: bool
    names: frozenset[str]


@dataclass(frozen=True)
class _Bound:
    """The names one module-level statement binds."""

    #: All of them, including imports.
    names: frozenset[str]
    #: Those bound by non-import statements.
    defined: frozenset[str]


@dataclass(frozen=True)
class _Read:
    """The reading of one module-level statement (an import statement counts as one name): the surface, the bound names, the targets of star imports, for an
    __all__ statement the ast.dump put into the header, and for a class that can be split its name and split (None for other statements)."""

    statement: Statement
    bound: _Bound
    stars: tuple[Imported, ...]
    header: str | None
    parts: tuple[str, ClassParts] | None = None


@dataclass(frozen=True)
class _Scan:
    """The reading from walking the tree once: chains = chains of names and attributes that are read (including inside string annotations); imports = name -> destination bound by imports inside the tree
    (an index); stars = targets of star imports; walrus = names bound by `:=`; mentions_all = whether it reads or writes __all__."""

    chains: tuple[tuple[str, ...], ...]
    imports: Mapping[str, tuple[Imported, ...]]
    stars: tuple[Imported, ...]
    walrus: frozenset[str]
    mentions_all: bool


def module_facts(text: str) -> Facts:
    """Pure: read the Python source of a module into a form from which the surface of each name's declaration can be looked up (volatile if unreadable)."""
    try:
        tree = ast.parse(text)
    except (SyntaxError, ValueError):
        return _VOLATILE
    body = tree.body[1:] if tree.body and _is_docstring(tree.body[0]) else tree.body
    grouped = tuple((statement, tuple(_reads_of(statement))) for statement in body)
    reads = tuple(read for _, group in grouped for read in group)
    bound = _grouped((name, index) for index, read in enumerate(reads) for name in sorted(read.bound.names))
    return ParsedFacts(
        tuple(read.statement for read in reads),
        bound,
        {
            read.parts[0]: read.parts[1]
            for index, read in enumerate(reads)
            if read.parts is not None and bound.get(read.parts[0]) == (index,)
        },
        Scope(
            frozenset(name for read in reads for name in read.bound.defined),
            _grouped(
                (name, target)
                for read in reads
                for name, targets in read.statement.binds.items()
                for target in targets
            ),
            tuple(star for read in reads for star in read.stars),
        ),
        Exports(
            "\n".join(read.header for read in reads if read.header is not None),
            _exported(
                tuple(
                    statement
                    for statement, group in grouped
                    if any(read.header is not None for read in group)
                )
            ),
        ),
    )


def _reads_of(statement: ast.stmt) -> Iterator[_Read]:
    """Read one module-level statement. A module-level import statement is split into per-name statements (adding one name to a statement that lists several does not change the digest of the
    other names' declarations). For other statements, collect the bound names by walking only statement levels (not entering expressions, so expressions in function bodies are not walked), then
    walk the tree reduced to the surface exactly once and collect the names read, imports, and `:=`."""
    if isinstance(statement, (ast.Import, ast.ImportFrom)) and all(
        a.name != "*" for a in statement.names
    ):
        for alias in statement.names:
            single: ast.Import | ast.ImportFrom = (
                ast.Import(names=[alias])
                if isinstance(statement, ast.Import)
                else ast.ImportFrom(module=statement.module, names=[alias], level=statement.level)
            )
            name, target = next(_import_targets(single))
            yield _Read(
                Statement(ast.dump(single), (), {}, {name: (target,)}),
                _Bound(frozenset({name}), frozenset()),
                (),
                None,
            )
        return
    scope = tuple(_module_scope_statements(statement))
    binds = _grouped(
        (name, target)
        for inner in scope
        if isinstance(inner, (ast.Import, ast.ImportFrom))
        for name, target in _import_targets(inner)
    )
    stars = tuple(
        Imported(inner.module or "", inner.level)
        for inner in scope
        if isinstance(inner, ast.ImportFrom) and any(alias.name == "*" for alias in inner.names)
    )
    targets = frozenset(name for inner in scope for name in _statement_targets(inner, imports=True))
    defined_targets = frozenset(
        name for inner in scope for name in _statement_targets(inner, imports=False)
    )
    declared = frozenset(_global_names(scope)) | frozenset(_except_names(scope))
    reduced = _reduce(statement, method=False)  # the tree is used only by this reading, so reduce it in place
    scan = _scan(reduced)
    surface = ast.dump(reduced)
    class_parts = (
        _class_parts(reduced)
        if isinstance(reduced, ast.ClassDef) and not scan.walrus and not declared
        else None
    )
    parts = (reduced.name, class_parts) if isinstance(reduced, ast.ClassDef) and class_parts is not None else None
    yield _Read(
        Statement(surface, scan.chains, scan.imports, binds, _surface_reads(reduced, parts is None)),
        _Bound(targets | declared | scan.walrus, defined_targets | declared | scan.walrus),
        stars,
        surface if scan.mentions_all else None,
        parts,
    )


def _surface_reads(reduced: ast.stmt, whole: bool) -> frozenset[str]:
    """The member names a module-level surface reads. A class read as a whole (a Protocol: compared structurally by member name) also reads the names of its
    own members, so the same members of the classes checked against it are followed."""
    names = attribute_names(reduced)
    if whole and isinstance(reduced, ast.ClassDef):
        names |= frozenset(
            name for inner in reduced.body if (name := member_name(inner)) is not None
        )
    return names


def _part_statement(tree: ast.AST) -> Statement:
    """The surface of one part of a split class (its head or one member statement)."""
    scan = _scan(tree)
    return Statement(ast.dump(tree), scan.chains, scan.imports, {}, attribute_names(tree))


def _class_parts(reduced: ast.ClassDef) -> ClassParts | None:
    """Split one reduced module-level class (None when it is read as a whole: doeff_hy._carry_members)."""
    split = split_class(reduced)
    if split is None:
        return None
    order = tuple(dict.fromkeys(id(statement) for _, statement in split.members))
    by_id = {id(statement): statement for _, statement in split.members}
    position = {key: index for index, key in enumerate(order)}
    return ClassParts(
        _part_statement(split.head),
        tuple(chain for base in split.bases for chain in _scan(base).chains),
        tuple(_part_statement(by_id[key]) for key in order),
        _grouped((name, position[id(statement)]) for name, statement in split.members),
        frozenset(
            name
            for name, statement in split.members
            if name in ("__init__", "__new__")
            or not isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))
        ),
    )


def _exported(statements: Sequence[ast.stmt]) -> frozenset[str] | None:
    """Read the names of __all__ from the module-level statements that read or write __all__ (in order); each per-name section gets only whether that name is in __all__
    (adding another name to __all__ does not make users of other names be checked again). None if there is no __all__ or any statement is not in a form pyright can read."""
    steps = tuple(_all_step(statement) for statement in statements)
    if not steps or any(step is None for step in steps):
        return None
    names: frozenset[str] = frozenset()
    for step in steps:
        if step is not None:
            names = step.names if step.resets else names | step.names
    return names


def _all_step(statement: ast.stmt) -> _AllStep | None:
    """The reading of one statement that writes __all__ (None unless it is in a form pyright can read: assignment of a sequence of strings, annotated assignment, +=, extend, append)."""
    match statement:
        case ast.Assign(
            targets=[ast.Name(id="__all__")],
            value=ast.List(elts=elements) | ast.Tuple(elts=elements),
        ):
            resets = True
        case ast.AnnAssign(
            target=ast.Name(id="__all__"), value=ast.List(elts=elements) | ast.Tuple(elts=elements)
        ):
            resets = True
        case ast.AugAssign(
            target=ast.Name(id="__all__"),
            op=ast.Add(),
            value=ast.List(elts=elements) | ast.Tuple(elts=elements),
        ):
            resets = False
        case ast.Expr(
            value=ast.Call(
                func=ast.Attribute(value=ast.Name(id="__all__"), attr="extend"),
                args=[ast.List(elts=elements) | ast.Tuple(elts=elements)],
                keywords=[],
            )
        ):
            resets = False
        case ast.Expr(
            value=ast.Call(
                func=ast.Attribute(value=ast.Name(id="__all__"), attr="append"),
                args=[element],
                keywords=[],
            )
        ):
            elements, resets = [element], False
        case _:
            return None
    names = tuple(
        e.value for e in elements if isinstance(e, ast.Constant) and isinstance(e.value, str)
    )
    return _AllStep(resets, frozenset(names)) if len(names) == len(elements) else None


def _is_docstring(statement: ast.stmt) -> bool:
    """Whether the statement is a docstring (an expression statement of only a string constant), to drop descriptions from the surface."""
    return (
        isinstance(statement, ast.Expr)
        and isinstance(statement.value, ast.Constant)
        and isinstance(statement.value.value, str)
    )


def _trivial(body: Sequence[ast.stmt]) -> bool:
    """Decide whether a body is empty (only `...`, `pass`, or a raise of NotImplementedError), on the body after dropping the docstring."""
    return all(_trivial_statement(statement) for statement in body)


def _trivial_statement(statement: ast.stmt) -> bool:
    """Whether it is one statement of an empty body (`...`, `pass`, or a raise of NotImplementedError)."""
    match statement:
        case ast.Pass():
            return True
        case ast.Expr(value=ast.Constant(value=value)):
            return value is Ellipsis
        case ast.Raise(
            exc=ast.Name(id="NotImplementedError")
            | ast.Call(func=ast.Name(id="NotImplementedError"))
        ):
            return True
        case _:
            return False


def _fully_annotated(function: ast.FunctionDef | ast.AsyncFunctionDef, method: bool) -> bool:
    """Whether the arguments of a function (except a method's self / cls) and the result all have type declarations, to decide whether the body may be dropped from the surface."""
    arguments = function.args
    positional = [*arguments.posonlyargs, *arguments.args]
    if method and positional and not _decorated_with(function, "staticmethod"):
        positional = positional[1:]
    starred = [a for a in (arguments.vararg, arguments.kwarg) if a is not None]
    return function.returns is not None and all(
        argument.annotation is not None
        for argument in (*positional, *arguments.kwonlyargs, *starred)
    )


def _decorated_with(function: ast.FunctionDef | ast.AsyncFunctionDef, name: str) -> bool:
    """Whether the function has a decorator named name (or whose attribute chain ends in name), so the first argument of a staticmethod is not taken as self."""
    return any(
        (isinstance(d, ast.Name) and d.id == name)
        or (isinstance(d, ast.Attribute) and d.attr == name)
        for d in function.decorator_list
    )


def _child_statements(statement: ast.stmt, into_scopes: bool) -> Iterator[ast.stmt]:
    """Statements nested directly inside a statement (bodies of if, try, for, while, with, match; with into_scopes also bodies of functions and classes). Does not enter expressions."""
    if not into_scopes and isinstance(
        statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)
    ):
        return
    for field in ("body", "orelse", "finalbody"):
        inner = getattr(statement, field, None)
        if isinstance(inner, list):
            yield from (s for s in inner if isinstance(s, ast.stmt))
    handlers = getattr(statement, "handlers", None)  # Try, TryStar
    if isinstance(handlers, list):
        yield from (s for h in handlers if isinstance(h, ast.ExceptHandler) for s in h.body)
    if isinstance(statement, ast.Match):
        yield from (s for case in statement.cases for s in case.body)


def _statements_within(body: Sequence[ast.stmt]) -> Iterator[ast.stmt]:
    """All statements inside a body (including bodies of nested functions and classes), to find global and assignments to attributes of self without walking expressions."""
    for statement in body:
        yield statement
        yield from _statements_within(tuple(_child_statements(statement, into_scopes=True)))


def _module_scope_statements(statement: ast.stmt) -> Iterator[ast.stmt]:
    """Module-level statements and all statements inside them that remain at module level (not entering function or class bodies), to find the statements that bind module names."""
    yield statement
    for inner in _child_statements(statement, into_scopes=False):
        yield from _module_scope_statements(inner)


def _global_names(scope: Iterable[ast.stmt]) -> Iterator[str]:
    """Names that a global inside module-level functions and classes (including nested ones) binds at module level."""
    for inner in scope:
        if isinstance(inner, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            yield from (
                n
                for s in _statements_within(inner.body)
                if isinstance(s, ast.Global)
                for n in s.names
            )


def _except_names(scope: Iterable[ast.stmt]) -> Iterator[str]:
    """Names bound by `except ... as name` of a module-level try."""
    for inner in scope:
        handlers = getattr(inner, "handlers", None)
        if isinstance(handlers, list):
            yield from (h.name for h in handlers if isinstance(h, ast.ExceptHandler) and h.name)


def _assigns_attribute_of(function: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    """Whether the method assigns to or deletes an attribute of its first argument (self / cls) (pyright infers the attribute type from there, so the body is part of the surface). Only the targets of assignment statements
    are looked at (the target of `:=` is only a name; a form with a self attribute as the target of a comprehension is not counted): doeff_hy._carry_members.assigned_attributes."""
    return next(assigned_attributes(function), None) is not None


def _reduce(statement: ast.stmt, method: bool) -> ast.stmt:
    """Reduce a module-level statement to the surface that affects the caller's types (header comment "surface"): walk only statement levels, reduce functions, and for a class keep the whole and reduce
    its methods. The tree is used only by this reading, so it is replaced in place. method = whether it is a statement in a class body."""
    match statement:
        case ast.FunctionDef() | ast.AsyncFunctionDef():
            return _reduce_function(statement, method)
        case ast.ClassDef():
            statement.body = [_reduce(s, True) for s in _without_docstring(statement.body)]
            return statement
        case _:
            for field in ("body", "orelse", "finalbody"):
                inner = getattr(statement, field, None)
                if isinstance(inner, list) and all(isinstance(s, ast.stmt) for s in inner):
                    setattr(statement, field, [_reduce(s, method) for s in inner])
            for handler in getattr(statement, "handlers", None) or ():
                if isinstance(handler, ast.ExceptHandler):
                    handler.body = [_reduce(s, method) for s in handler.body]
            if isinstance(statement, ast.Match):
                for case in statement.cases:
                    case.body = [_reduce(s, method) for s in case.body]
            return statement


def _reduce_function(function: ast.FunctionDef | ast.AsyncFunctionDef, method: bool) -> ast.stmt:
    """A function that declares all types, has no global, and (if a method) does not assign to attributes of self / cls gets its body replaced by an empty body or a mark. Otherwise keep the body
    and drop only the leading docstring."""
    keeps_body = (
        not _fully_annotated(function, method)
        or any(isinstance(s, ast.Global) for s in _statements_within(function.body))
        or (method and _assigns_attribute_of(function))
    )
    if keeps_body:
        function.body = _without_docstring(function.body)
        return function
    stripped = [s for s in function.body if not _is_docstring(s)]
    if not stripped:
        function.body = [ast.Expr(value=ast.Constant(value=_DOCSTRING_MARK))]
    elif not _trivial(stripped):
        function.body = [ast.Expr(value=ast.Constant(value=_BODY_MARK))]
    else:
        function.body = stripped
    return function


def _without_docstring(body: list[ast.stmt]) -> list[ast.stmt]:
    """Drop the docstring at the head of a body (if it becomes empty, use pass: a body cannot be empty)."""
    if body and _is_docstring(body[0]):
        return body[1:] or [ast.Pass()]
    return body


def _scan(node: ast.AST) -> _Scan:
    """Walk the tree exactly once and collect the names and attribute chains that are read, imports, star imports, the names of `:=`, and whether __all__ appears."""
    nodes = tuple(ast.walk(node))
    inner = {
        id(n.value) for n in nodes if isinstance(n, ast.Attribute)
    }  # intermediate parts of a chain (a.b and a in a.b.c) are read by the outer chain
    return _Scan(
        tuple(dict.fromkeys(chain for n in nodes if id(n) not in inner for chain in _chains_at(n))),
        _grouped(
            (name, target)
            for n in nodes
            if isinstance(n, (ast.Import, ast.ImportFrom))
            for name, target in _import_targets(n)
        ),
        tuple(
            Imported(n.module or "", n.level)
            for n in nodes
            if isinstance(n, ast.ImportFrom) and any(alias.name == "*" for alias in n.names)
        ),
        frozenset(
            name for n in nodes if isinstance(n, ast.NamedExpr) for name in _target_names(n.target)
        ),
        any(isinstance(n, ast.Name) and n.id == "__all__" for n in nodes),
    )


def _chains_at(node: ast.AST) -> Iterator[tuple[str, ...]]:
    """The name or attribute chain that a node reads (an attribute that is not a chain gives nothing). If a string constant can be read as an annotation expression, the names inside it too (pyright resolves a string
    annotation as an expression)."""
    match node:
        case ast.Attribute():
            chain = _chain(node)
            if chain is not None:
                yield chain
        case ast.Name(id=name):
            yield (name,)
        case ast.Constant(value=str(text)) if 0 < len(
            text
        ) <= _ANNOTATION_TEXT_LIMIT and _ANNOTATION_TEXT.fullmatch(text):
            yield from _text_chains(text)
        case _:
            pass


def _text_chains(text: str) -> Iterator[tuple[str, ...]]:
    """Names and attribute chains inside a string annotation. A string of only a name or a chain of names (most strings) is split by its spelling without being read as an expression."""
    parts = text.strip().split(".")
    if all(part.isidentifier() and not keyword.iskeyword(part) for part in parts):
        yield tuple(parts)
        return
    parsed = _expression(text)
    if parsed is not None:
        yield from chains_of(parsed)


def chains_of(node: ast.AST) -> Iterator[tuple[str, ...]]:
    """Collect the names and attribute chains read in a tree (`a.b.c` is one chain ('a', 'b', 'c'))."""
    yield from _scan(node).chains


def _expression(text: str) -> ast.AST | None:
    """Read a string as an expression (None if unreadable), to pick up names inside a string annotation."""
    try:
        return ast.parse(text.strip(), mode="eval")
    except (SyntaxError, ValueError):
        return None


def _chain(node: ast.expr) -> tuple[str, ...] | None:
    """The spelling of an attribute chain starting from a name (None for other expressions), to follow the names of imported modules."""
    match node:
        case ast.Name(id=name):
            return (name,)
        case ast.Attribute(value=value, attr=attr):
            base = _chain(value)
            return None if base is None else (*base, attr)
        case _:
            return None


def _import_targets(statement: ast.Import | ast.ImportFrom) -> Iterator[tuple[str, Imported]]:
    """The names and destinations bound by one import statement (star is not returned), to look up where a declaration is from a name."""
    match statement:
        case ast.Import(names=names):
            for alias in names:
                if alias.asname is not None:
                    yield alias.asname, Imported(alias.name, 0)
                else:
                    root = alias.name.split(".")[0]
                    yield root, Imported(root, 0, whole=alias.name)
        case ast.ImportFrom(module=module, level=level, names=names):
            for alias in names:
                if alias.name != "*":
                    yield alias.asname or alias.name, Imported(module or "", level, alias.name)


def _target_names(target: ast.AST) -> Iterator[str]:
    """The names bound by an assignment target (including inside tuple, list, and star; attributes and subscripts bind no names)."""
    match target:
        case ast.Name(id=name):
            yield name
        case ast.Tuple(elts=elements) | ast.List(elts=elements):
            for element in elements:
                yield from _target_names(element)
        case ast.Starred(value=value):
            yield from _target_names(value)
        case _:
            pass


def _statement_targets(inner: ast.stmt, imports: bool) -> Iterator[str]:
    """The names bound by the targets of one statement (names of definitions and imports, assignment targets, targets of for and with, match types, type aliases); imports = whether import names are counted too."""
    match inner:
        case ast.FunctionDef(name=name) | ast.AsyncFunctionDef(name=name) | ast.ClassDef(name=name):
            yield name
        case ast.Import() | ast.ImportFrom():
            if imports:
                yield from (name for name, _ in _import_targets(inner))
        case ast.Assign(targets=targets) | ast.Delete(targets=targets):
            yield from (n for t in targets for n in _target_names(t))
        case (
            ast.AnnAssign(target=target)
            | ast.AugAssign(target=target)
            | ast.For(target=target)
            | ast.AsyncFor(target=target)
        ):
            yield from _target_names(target)
        case ast.With(items=items) | ast.AsyncWith(items=items):
            yield from (
                n
                for item in items
                if item.optional_vars is not None
                for n in _target_names(item.optional_vars)
            )
        case ast.Match(cases=cases):
            yield from (
                n for case in cases for node in ast.walk(case.pattern) for n in _pattern_names(node)
            )
        case _:
            type_alias = getattr(ast, "TypeAlias", None)  # since 3.12
            if type_alias is not None and isinstance(inner, type_alias):
                named = vars(inner).get("name")  # the name of a type alias statement (ast.TypeAlias of 3.12)
                if isinstance(named, ast.AST):
                    yield from _target_names(named)


def _pattern_names(node: ast.AST) -> Iterator[str]:
    """The names bound by one part of a match pattern."""
    match node:
        case ast.MatchAs(name=str(name)) | ast.MatchStar(name=str(name)):
            yield name
        case ast.MatchMapping(rest=str(name)):
            yield name
        case _:
            pass


# --- digest of the inputs ---------------------------------------------------------------------------------------------------


@dataclass(frozen=True)
class _Whole:
    """The whole declaration: a base of a class the file defines or of a class read as a whole (a split class gives its head, its bases as a whole and
    every member)."""


@dataclass(frozen=True)
class _Used:
    """A name the file uses directly (a split class gives its head, its bases as used and the members a construction reads, and offers the others)."""


@dataclass(frozen=True)
class _Reference:
    """A name a surface refers to (a split class gives its head and offers every member: a member is read only when something reads its name)."""


@dataclass(frozen=True)
class _Member:
    """One member of a split class (doeff_hy._carry_members), by its name."""

    name: str


#: How much of a declaration a node reads. For anything that is not a split class, _Whole, _Used and _Reference all read the whole declaration.
_Part = _Whole | _Used | _Reference | _Member

_WHOLE = _Whole()
_USED = _Used()
_REFERENCE = _Reference()


def _part_spelling(part: _Part) -> str | None:
    """The spelling of a part in the digest material of its node."""
    match part:
        case _Whole():
            return None
        case _Used():
            return "<used>"
        case _Reference():
            return "<reference>"
        case _Member(name=name):
            return "." + name


@dataclass(frozen=True)
class _Node:
    """A dependency node: how much (part) of the declaration of one name of the module it resolves to."""

    resolution: Resolution
    #: None means all names of the module (a reference that uses the module as a value, or a star import).
    name: str | None
    part: _Part = _WHOLE


@dataclass(frozen=True)
class _Offer:
    """One member a split class offers to the walk: read when the member is an implicit dunder or a name some reached surface (or the file) reads."""

    member: str
    node: _Node


@dataclass(frozen=True)
class _Reads:
    """The member names read by the surfaces of one node (they release the offers of those names)."""

    names: frozenset[str]


@dataclass(frozen=True)
class _Expanded:
    """What expanding one node gives: the digest of its contents (local), the nodes its surface uses (successors), the members it offers and the names it reads."""

    local: str
    successors: tuple[_Node, ...]
    offers: tuple[_Offer, ...]
    reads: frozenset[str]


#: One piece of the reading of a node's contents: digest material (str), a node the surface uses, a member offered, or member names read.
_Piece = str | _Node | _Offer | _Reads

#: Suffixes of module files and package __init__, and the kind of each candidate (in search order: pyright reads .pyi first).
_SOURCE_SUFFIXES = ((".pyi", "pyi"), (".py", "py"), (".hy", "hy"))
_INIT_FILES = (("__init__.pyi", "pyi"), ("__init__.py", "py"), ("__init__.hy", "hy"))


def _under(path: str, base: str) -> bool:
    """Whether path is the directory base or under it (decided on strings: pathlib operations are slow when called hundreds of thousands of times in one run)."""
    return path == base or path.startswith(base.rstrip("/") + "/")


def _join(base: str, *parts: str) -> str:
    """The spelling of a path under the directory base."""
    return "/".join((base.rstrip("/"), *parts)) if parts else base


#: Version of the facts cache storage format (bump only when the SQLite schema or JSON row shape changes).
#: Analysis code changes are tracked automatically by _analysis_closure_digest.
_FACTS_CACHE_VERSION = 4
_FACTS_CACHE_FILE = f"carry-facts-v{_FACTS_CACHE_VERSION}.sqlite3"


def _imported_to_list(imp: Imported) -> list[object]:
    return [imp.module, imp.level, imp.name, imp.whole]


def _imported_from_list(row: object) -> Imported:
    assert isinstance(row, list) and len(row) == 4
    mod, lvl, name, whole = row
    assert isinstance(mod, str) and isinstance(lvl, int)
    assert name is None or isinstance(name, str)
    assert whole is None or isinstance(whole, str)
    return Imported(mod, lvl, name, whole)


def _statement_to_list(st: Statement) -> list[object]:
    """One statement as the JSON row the facts cache stores."""
    return [
        st.surface,
        [list(c) for c in st.chains],
        {k: [_imported_to_list(i) for i in v] for k, v in st.imports.items()},
        {k: [_imported_to_list(i) for i in v] for k, v in st.binds.items()},
        sorted(st.attrs),
    ]


def _statement_from_list(row: object) -> Statement:
    """One statement from the JSON row the facts cache stores (the inverse of _statement_to_list)."""
    assert isinstance(row, list) and len(row) == 5
    return Statement(
        str(row[0]),
        tuple(tuple(str(x) for x in chain) for chain in row[1]),
        {str(k): tuple(_imported_from_list(i) for i in v) for k, v in row[2].items()},
        {str(k): tuple(_imported_from_list(i) for i in v) for k, v in row[3].items()},
        frozenset(str(x) for x in row[4]),
    )


def _facts_to_json(facts: ParsedFacts) -> str:
    payload = {
        "s": [_statement_to_list(st) for st in facts.statements],
        "c": {
            name: [
                _statement_to_list(parts.head),
                [list(c) for c in parts.bases],
                [_statement_to_list(st) for st in parts.statements],
                {k: list(v) for k, v in parts.members.items()},
                sorted(parts.built),
            ]
            for name, parts in facts.classes.items()
        },
        "b": {k: list(v) for k, v in facts.bound.items()},
        "d": sorted(facts.scope.defined),
        "r": [_imported_to_list(i) for i in facts.scope.stars],
        "h": facts.exports.header,
        "e": sorted(facts.exports.exported) if facts.exports.exported is not None else None,
        "m": {k: [_imported_to_list(i) for i in v] for k, v in facts.scope.module_imports.items()},
        "v": False,
    }
    return json.dumps(payload, ensure_ascii=False, separators=(",", ":"))


def _facts_from_json(raw: str) -> Facts | None:
    try:
        data: object = json.loads(raw)
        if not isinstance(data, dict):
            return None
        stmts = tuple(_statement_from_list(row) for row in data["s"])
        classes = {
            str(name): ClassParts(
                _statement_from_list(row[0]),
                tuple(tuple(str(x) for x in chain) for chain in row[1]),
                tuple(_statement_from_list(st) for st in row[2]),
                {str(k): tuple(int(x) for x in v) for k, v in row[3].items()},
                frozenset(str(x) for x in row[4]),
            )
            for name, row in data["c"].items()
        }
        bound = {str(k): tuple(int(x) for x in v) for k, v in data["b"].items()}
        defined = frozenset(str(x) for x in data["d"])
        stars = tuple(_imported_from_list(i) for i in data["r"])
        header = str(data["h"])
        raw_exp = data["e"]
        exported = frozenset(str(x) for x in raw_exp) if isinstance(raw_exp, list) else None
        mod_imports = {str(k): tuple(_imported_from_list(i) for i in v) for k, v in data["m"].items()}
        if data["v"]:
            return _VOLATILE
        return ParsedFacts(stmts, bound, classes, Scope(defined, mod_imports, stars), Exports(header, exported))
    except (ValueError, KeyError, TypeError, AssertionError, IndexError):
        return None


@dataclass(frozen=True)
class FactsCacheCount:
    """What the facts cache did in one run.

    read counts the readings found in the cache. parsed counts the modules parsed because the cache had none or could not read its row. trouble says why the
    cache stopped being used (None when it was usable). It is printed as one line, so a cache that stops working is seen and not only felt as a slower run.
    """

    read: int
    parsed: int
    trouble: str | None

    def line(self) -> str:
        """The one line for people (standard error, after the inputs are built)."""
        state = "usable" if self.trouble is None else f"unusable ({self.trouble}) -- every module was parsed"
        return f"carry facts cache: {self.read} modules read from the cache, {self.parsed} parsed; cache {state}"


class _FactsCache:
    """Persistent content-addressed SQLite WAL cache for module_facts(text) (~0.0002s/module vs ~0.02s AST parse)."""

    def __init__(self, cache_dir: Path) -> None:
        self._db_path = cache_dir / _FACTS_CACHE_FILE
        self._mut_conn: sqlite3.Connection | None = None
        self._mut_pending: dict[str, str] = {}
        self._mut_count = FactsCacheCount(0, 0, None)

    def count(self) -> FactsCacheCount:
        """The counts of this run so far."""
        return self._mut_count

    def parsed(self) -> None:
        """Note one module parsed because the cache had no usable reading of it."""
        self._mut_count = replace(self._mut_count, parsed=self._mut_count.parsed + 1)

    def _disabled(self) -> bool:
        """Whether the cache stopped being used, which is when it has a trouble to tell."""
        return self._mut_count.trouble is not None

    def _disable(self, why: str) -> None:
        """Stop using the cache for the rest of the run and keep the first reason."""
        if self._mut_count.trouble is None:
            self._mut_count = replace(self._mut_count, trouble=why)

    def _open(self) -> sqlite3.Connection | None:
        if self._disabled():
            return None
        if self._mut_conn is not None:
            return self._mut_conn
        try:
            self._db_path.parent.mkdir(parents=True, exist_ok=True)
            conn = sqlite3.connect(str(self._db_path), timeout=2.0)
            conn.execute("PRAGMA journal_mode=WAL")
            conn.execute("PRAGMA synchronous=NORMAL")
            conn.execute("CREATE TABLE IF NOT EXISTS facts (k TEXT PRIMARY KEY, v TEXT NOT NULL)")
            self._mut_conn = conn
            return conn
        except (sqlite3.Error, OSError) as error:
            self._disable(f"cannot open {self._db_path}: {error}")
            return None

    def get(self, key: str) -> Facts | None:
        if (pending := self._mut_pending.get(key)) is not None:
            return _facts_from_json(pending)
        conn = self._open()
        if conn is None:
            return None
        try:
            row = conn.execute("SELECT v FROM facts WHERE k = ?", (key,)).fetchone()
        except sqlite3.Error as error:
            self._disable(f"cannot read {self._db_path}: {error}")
            return None
        found = _facts_from_json(row[0]) if row is not None and isinstance(row[0], str) else None
        if found is not None:
            self._mut_count = replace(self._mut_count, read=self._mut_count.read + 1)
        return found

    def put(self, key: str, facts: ParsedFacts) -> None:
        if not self._disabled():
            self._mut_pending[key] = _facts_to_json(facts)

    def flush(self) -> None:
        if self._mut_pending and not self._disabled():
            conn = self._open()
            if conn is not None:
                try:
                    conn.executemany(
                        "INSERT OR REPLACE INTO facts (k, v) VALUES (?, ?)",
                        list(self._mut_pending.items()),
                    )
                    conn.commit()
                except sqlite3.Error as error:
                    self._disable(f"cannot write {self._db_path}: {error}")
            self._mut_pending.clear()
        if self._mut_conn is not None:
            try:
                self._mut_conn.close()
            except sqlite3.Error:
                pass
            self._mut_conn = None


class InputGraph:
    """Build the input digest per file (header comment "inputs"). root = the repo root; roots = import roots (the root and extraPaths); stub_dir = pyright's
    stubPath; environment = the environment fingerprint and search paths; staged = .hy under the root -> expanded Python (what pyright reads as `<name>.py`); failed =
    .hy whose expansion failed (invisible to pyright). Within one run, remember directory contents, readings, resolutions, and node digests (paths are strings internally)."""

    def __init__(
        self,
        root: Path,
        roots: Sequence[Path],
        stub_dir: Path,
        environment: Environment,
        staged: Mapping[Path, str],
        failed: Iterable[Path],
        cache_dir: Path | None = None,
    ) -> None:
        self._root = str(root)
        self._environment = environment
        self._global_dirs = tuple(
            dict.fromkeys(str(d) for d in (*roots, stub_dir, *environment.searched))
        )
        self._staged_paths = {str(path): path for path in staged}
        self._staged_source = staged
        self._failed = frozenset(str(path) for path in failed)
        self._facts_cache = _FactsCache(cache_dir) if cache_dir is not None else None
        self._mut_entries: dict[str, dict[str, bool]] = {}
        self._mut_natives: dict[str, dict[str, tuple[str, ...]]] = {}
        self._mut_facts: dict[str, Facts] = {}
        self._mut_in_dir: dict[tuple[str, str, bool], Resolution] = {}
        self._mut_resolved: dict[tuple[str, str, int], Resolution] = {}
        self._mut_local_dirs: dict[str, tuple[str, ...]] = {}
        self._mut_expanded: dict[_Node, _Expanded] = {}
        self._mut_markers: dict[str, str] = {}
        self._distributions = {module.name: module for module in environment.distributions}
        self._mut_reached: dict[str, frozenset[str]] = {}

    def flush_cache(self) -> FactsCacheCount | None:
        """Persist the newly parsed module_facts entries, close the DB handle and give the counts of this run (None without a cache)."""
        if self._facts_cache is None:
            return None
        self._facts_cache.flush()
        return self._facts_cache.count()

    # resolution ------------------------------------------------------------------------------------------------------------

    def _entries(self, directory: str) -> dict[str, bool]:
        """Read the names of a directory's contents -> whether each is a directory (empty if not a directory), once per directory within one run."""
        known = self._mut_entries.get(directory)
        if known is not None:
            return known
        try:
            with os.scandir(directory) as scanned:
                listed = {entry.name: entry.is_dir() for entry in scanned}
        except OSError:
            listed = {}
        self._mut_entries[directory] = listed
        return listed

    def _natives(self, directory: str) -> dict[str, tuple[str, ...]]:
        """An index to look up native module files (`<name>.....so`, `.pyd`) in a directory by the head of the name (built once per directory within one run)."""
        known = self._mut_natives.get(directory)
        if known is None:
            entries = self._entries(directory)
            known = _grouped(
                (name.split(".", 1)[0], name)
                for name in sorted(entries)
                if entries[name] is False and name.endswith((".so", ".pyd")) and "." in name
            )
            self._mut_natives[directory] = known
        return known

    def _marker(self, path: str) -> str:
        """The digest of the contents of py.typed (look at the partial mark: it changes how a package's types are read)."""
        if path not in self._mut_markers:
            self._mut_markers[path] = _digest((_text_of(Path(path)),))
        return self._mut_markers[path]

    def _staged_text(self, path: str) -> str | None:
        staged_key = self._staged_paths.get(path)
        return self._staged_source.get(staged_key) if staged_key is not None else None

    def _hy_kind(self, path: str) -> str:
        """The kind of a .hy under the root (expanded = hy; expansion failed = hy-failed; outside the expansion scope = hy-unstaged)."""
        if path in self._staged_paths:
            return "hy"
        return "hy-failed" if path in self._failed else "hy-unstaged"

    def _sources_at(self, base: str, leaf: str, stub_package: bool) -> Iterator[Candidate]:
        """Module files in the directory base (leaf.pyi, .py, and .hy only under the root) and a native module of the same name."""
        entries = self._entries(base)
        in_root = _under(base, self._root)
        for suffix, kind in _SOURCE_SUFFIXES:
            name = leaf + suffix
            if (
                entries.get(name) is False
                and (kind == "pyi" or not stub_package)
                and (kind != "hy" or in_root)
            ):
                path = _join(base, name)
                yield Candidate(path, self._hy_kind(path) if kind == "hy" else kind)
        if not stub_package:
            yield from (
                Candidate(_join(base, name), "native") for name in self._natives(base).get(leaf, ())
            )

    def _package_files(self, here: str, stub_package: bool) -> Iterator[Candidate]:
        """The package directory here and its __init__ file (.hy too, only under the root)."""
        yield Candidate(here, "package")
        entries = self._entries(here)
        in_root = _under(here, self._root)
        for init, kind in _INIT_FILES:
            if (
                entries.get(init) is False
                and (kind == "pyi" or not stub_package)
                and (kind != "hy" or in_root)
            ):
                path = _join(here, init)
                yield Candidate(path, self._hy_kind(path) if kind == "hy" else kind)

    def _candidates(self, base: str, parts: Sequence[str], stubs: bool) -> Iterator[Candidate]:
        """Among the candidates pyright may hit for module (parts) under the directory base, the existing ones (including stub packages, py.typed, and parent package marks)."""
        entries = self._entries(base)
        for top in (f"{parts[0]}-stubs", parts[0]) if stubs else (parts[0],):
            if not (
                entries.get(top) is True
                or any(entries.get(top + suffix) is False for suffix, _ in _SOURCE_SUFFIXES)
                or top in self._natives(base)
            ):
                continue  # the directory base has no name with this head (most search paths end here)
            stub_package = top != parts[0]
            top_dir = _join(base, top)
            if self._entries(top_dir).get("py.typed") is False:
                marker = _join(top_dir, "py.typed")
                yield Candidate(marker, f"typed:{self._marker(marker)}")
            yield from (
                Candidate(_join(parent, init), "init")
                for parent in (_join(top_dir, *parts[1:i]) for i in range(1, len(parts)))
                for init, _ in _INIT_FILES
                if self._entries(parent).get(init) is False
            )
            here = _join(top_dir, *parts[1:])
            parent, leaf = here.rsplit("/", 1)
            yield from self._sources_at(parent, leaf, stub_package)
            if self._entries(parent).get(leaf) is True:
                yield from self._package_files(here, stub_package)

    def _in_dir(self, base: str, dotted: str, stubs: bool) -> Resolution:
        """Search the candidates of module (dotted) under the directory base, once within one run."""
        key = (base, dotted, stubs)
        known = self._mut_in_dir.get(key)
        if known is None:
            known = tuple(self._candidates(base, dotted.split("."), stubs))
            self._mut_in_dir[key] = known
        return known

    def _local_dirs(self, directory: str) -> tuple[str, ...]:
        """The parents from the directory of the importing file up to the search-path root (pyright also looks here for absolute imports that cannot be resolved on the search path: same idea as static_check's
        search_dirs. For a file outside the roots, up to the deepest search-path directory containing that file). Built once per directory."""
        known = self._mut_local_dirs.get(directory)
        if known is None:
            containing = [d for d in self._global_dirs if _under(directory, d)]
            stop = (
                self._root
                if _under(directory, self._root)
                else max(containing, key=len, default=directory)
            )
            known = tuple(_ancestors(directory, stop))
            self._mut_local_dirs[directory] = known
        return known

    def resolve(self, importer: str, target: Imported) -> Resolution:
        """Look up the resolution of the module of one import destination (a relative import starts from the importing file's directory). The resolution is decided only by the importing file's
        directory, the module spelling, and the depth, so search once per such combination within one run."""
        directory = os.path.dirname(importer)
        key = (directory, target.module, target.level)
        known = self._mut_resolved.get(key)
        if known is None:
            known = self._resolved(directory, target)
            self._mut_resolved[key] = known
        return known

    def _resolved(self, directory: str, target: Imported) -> Resolution:
        """The contents of resolve: search for the module's candidates in the search-path directories and in the parents from the importing file's directory."""
        if target.level > 0:
            base = directory
            for _ in range(target.level - 1):
                base = os.path.dirname(base)
            return (
                tuple(self._package_files(base, stub_package=False))
                if not target.module
                else self._in_dir(base, target.module, False)
            )
        if not target.module:
            return ()
        top = target.module.split(".", 1)[0]
        installed = (self._distributions[top],) if top in self._distributions else ()
        stubs_dirs = (str(place) for module in installed for place in module.editable_stubs)
        dirs = dict.fromkeys((*self._global_dirs, *self._local_dirs(directory), *stubs_dirs))
        found = tuple(
            dict.fromkeys(c for d in dirs for c in self._in_dir(d, target.module, stubs=True))
        )
        return (*found, *(Candidate(f"site:{top}", f"dist:{module.digest}") for module in installed))

    def _submodule(self, resolution: Resolution, name: str) -> Resolution:
        """The resolution of a module (name) under a resolved package (under the package directory and the directory with __init__): where to look when a name is not in the module."""
        packages = dict.fromkeys(
            c.path if c.kind == "package" else os.path.dirname(c.path)
            for c in resolution
            if c.kind == "package"
            or (c.kind in ("pyi", "py", "hy") and os.path.basename(c.path).startswith("__init__."))
        )
        return tuple(dict.fromkeys(c for p in packages for c in self._in_dir(p, name, stubs=False)))

    def _spelled(self, resolution: Resolution) -> str:
        """Turn a resolution into a string for the digest material (the spelling of per-run places is replaced by marks: Places)."""
        return self._environment.places.spell(_resolution_json(resolution))

    # reading -----------------------------------------------------------------------------------------------------------------

    def _facts(self, path: str, kind: str) -> Facts:
        """Read one candidate file, once within one run (an expanded .hy reads the expanded Python; .py / .pyi read the file)."""
        known = self._mut_facts.get(path)
        if known is not None:
            return known
        if kind == "hy":
            text = self._staged_text(path)
        else:
            try:
                with open(path, encoding="utf-8") as opened:
                    text = opened.read()
            except (OSError, UnicodeDecodeError):
                text = None
        if text is None:
            facts = _VOLATILE
        elif self._facts_cache is not None:
            cache_key = hashlib.sha256(
                f"v{_FACTS_CACHE_VERSION}\0{_analysis_closure_digest()}\0{text}".encode("utf-8")
            ).hexdigest()
            cached = self._facts_cache.get(cache_key)
            if cached is not None:
                facts = cached
            else:
                self._facts_cache.parsed()
                facts = module_facts(text)
                if isinstance(facts, ParsedFacts):
                    self._facts_cache.put(cache_key, facts)
        else:
            facts = module_facts(text)
        self._mut_facts[path] = facts
        return facts

    def _contents(self, resolution: Resolution) -> Iterator[tuple[str, Facts]]:
        """Among the resolution candidates, the files whose contents are read (.pyi, .py, expanded .hy) and their readings."""
        for candidate in resolution:
            if candidate.kind in ("pyi", "py", "hy"):
                yield candidate.path, self._facts(candidate.path, candidate.kind)

    # nodes -------------------------------------------------------------------------------------------------------------------

    def _imported_nodes(
        self, importer: str, targets: Sequence[Imported], chain: tuple[str, ...], part: _Part
    ) -> Iterator[_Node]:
        """The nodes used by a chain headed by the name chain[0] bound by an import (targets = all the destinations of the imports that bound that name), each
        reading the given part of its declaration."""
        prefixes = {
            ".".join(parts[:i])
            for target in targets
            if target.whole is not None
            for parts in (target.whole.split("."),)
            for i in range(1, len(parts) + 1)
        }
        for target in targets:
            if target.name is not None:  # from m import n [as x]
                yield _Node(
                    self.resolve(importer, Imported(target.module, target.level)), target.name, part
                )
            elif target.whole is not None:  # import a.b.c (binds the root name a)
                yield from self._walked_chain(importer, chain, prefixes, part)
            else:  # import a.b as x
                yield _Node(
                    self.resolve(importer, target), chain[1] if len(chain) > 1 else None, part
                )

    def _walked_chain(
        self, importer: str, chain: tuple[str, ...], prefixes: set[str], part: _Part
    ) -> Iterator[_Node]:
        """The nodes obtained by following a chain a.b.c.x from a bound by `import a.b.c` up to the spelling of the imported module (also same-name declarations of intermediate packages
        — a name in a package's __init__ hides the module below)."""
        depth = next(
            (i for i in range(1, len(chain)) if ".".join(chain[: i + 1]) not in prefixes),
            len(chain),
        )
        for i in range(1, depth):
            yield _Node(self.resolve(importer, Imported(".".join(chain[:i]), 0)), chain[i], part)
        module = self.resolve(importer, Imported(".".join(chain[:depth]), 0))
        yield _Node(module, chain[depth] if depth < len(chain) else None, part)

    def _statement_nodes(
        self,
        path: str,
        resolution: Resolution,
        facts: ParsedFacts,
        statement: Statement,
        name: str | None,
        part: _Part,
        bases: Mapping[tuple[str, ...], _Part] = MappingProxyType({}),
    ) -> Iterator[_Node]:
        """The nodes used by the surface of one module-level statement (the chains in the surface are resolved by imports inside the statement, module-level imports, module-level names, and star targets)
        and the destinations of the names that statement binds through import (name; None means all). A chain is a reference (_Reference) unless bases names
        another part for it (the bases of a class read as a whole or as used); a re-export keeps the part of the node being read (part)."""
        scope = facts.scope
        for chain in statement.chains:
            used = bases.get(chain, _REFERENCE)
            head = chain[0]
            hits = (*statement.imports.get(head, ()), *scope.module_imports.get(head, ()))
            yield from self._imported_nodes(path, hits, chain, used)
            if head in scope.defined:
                yield _Node(resolution, head, used)
            elif not hits:
                yield from (_Node(self.resolve(path, star), head, used) for star in scope.stars)
        for bound, targets in statement.binds.items():
            if name is None or bound == name:
                yield from self._imported_nodes(path, targets, (bound,), part)

    def _surface(
        self,
        path: str,
        resolution: Resolution,
        facts: ParsedFacts,
        statement: Statement,
        name: str | None,
        part: _Part,
        bases: Mapping[tuple[str, ...], _Part] = MappingProxyType({}),
    ) -> Iterator[_Piece]:
        """The pieces of one statement read by a node: its surface, the member names it reads and the nodes it uses."""
        yield statement.surface
        yield _Reads(statement.attrs)
        yield from self._statement_nodes(path, resolution, facts, statement, name, part, bases)

    def _pieces(self, node: _Node) -> Iterator[_Piece]:
        """The pieces of one node's contents: digest material, the nodes its surface uses, the members it offers and the member names it reads."""
        yield json.dumps([node.name, _part_spelling(node.part), self._spelled(node.resolution)], ensure_ascii=False)
        contents = tuple(self._contents(node.resolution))
        for path, facts in contents:
            match facts:
                case VolatileFacts():
                    yield f"volatile:{uuid.uuid4()}"
                case ParsedFacts():
                    yield from self._module_pieces(path, node, facts)
        if node.name is not None and not any(
            isinstance(facts, ParsedFacts) and node.name in facts.bound for _, facts in contents
        ):
            below = self._submodule(node.resolution, node.name)
            if below:
                yield self._spelled(below)
                yield _Node(below, None)

    def _module_pieces(self, path: str, node: _Node, facts: ParsedFacts) -> Iterator[_Piece]:
        """The pieces of one module file read by a node, by the part the node reads."""
        parts = facts.classes.get(node.name) if node.name is not None else None
        match node.part:
            case _Member(name=member):
                if parts is not None:
                    yield from self._member_pieces(path, node, facts, parts, member)
            case _Whole():
                yield self._export_line(node, facts)
                yield from (
                    self._name_pieces(path, node, facts) if parts is None else self._whole_class_pieces(path, node, facts, parts)
                )
            case _Used():
                yield self._export_line(node, facts)
                yield from (
                    self._name_pieces(path, node, facts) if parts is None else self._used_class_pieces(path, node, facts, parts)
                )
            case _Reference():
                yield self._export_line(node, facts)
                yield from (
                    self._name_pieces(path, node, facts) if parts is None else self._reference_class_pieces(path, node, facts, parts)
                )

    def _member_pieces(self, path: str, node: _Node, facts: ParsedFacts, parts: ClassParts, member: str) -> Iterator[_Piece]:
        """The pieces of one member of a split class."""
        for index in parts.members.get(member, ()):
            yield from self._surface(path, node.resolution, facts, parts.statements[index], None, _REFERENCE)

    @staticmethod
    def _export_line(node: _Node, facts: ParsedFacts) -> str:
        """What __all__ says of the name a node reads (the whole __all__ header when it reads every name or the module's __all__ cannot be read)."""
        exports = facts.exports
        if node.name is None or exports.exported is None:
            return exports.header
        return f"in __all__: {node.name in exports.exported}"

    def _whole_class_pieces(self, path: str, node: _Node, facts: ParsedFacts, parts: ClassParts) -> Iterator[_Piece]:
        """A split class read as a whole: its head, its bases as a whole and every member."""
        bases = dict.fromkeys(parts.bases, _WHOLE)
        yield from self._surface(path, node.resolution, facts, parts.head, node.name, _WHOLE, bases)
        for statement in parts.statements:
            yield from self._surface(path, node.resolution, facts, statement, None, _REFERENCE)

    def _used_class_pieces(self, path: str, node: _Node, facts: ParsedFacts, parts: ClassParts) -> Iterator[_Piece]:
        """A split class the file uses gives its head, its bases as used and its construction members (fields, class values, __init__, __new__) while offering the rest."""
        assert node.name is not None
        bases = dict.fromkeys(parts.bases, _USED)
        yield from self._surface(path, node.resolution, facts, parts.head, node.name, _USED, bases)
        for member in parts.members:
            member_node = _Node(node.resolution, node.name, _Member(member))
            yield member_node if member in parts.built else _Offer(member, member_node)

    def _reference_class_pieces(self, path: str, node: _Node, facts: ParsedFacts, parts: ClassParts) -> Iterator[_Piece]:
        """A split class a surface refers to gives its head and offers every member."""
        assert node.name is not None
        yield from self._surface(path, node.resolution, facts, parts.head, node.name, _REFERENCE)
        for member in parts.members:
            yield _Offer(member, _Node(node.resolution, node.name, _Member(member)))

    def _name_pieces(self, path: str, node: _Node, facts: ParsedFacts) -> Iterator[_Piece]:
        """The statements that bind a name that is not a split class (every statement when name is None) or, when the module does not bind it, where else to look."""
        indexes = range(len(facts.statements)) if node.name is None else facts.bound.get(node.name, ())
        for index in indexes:
            yield from self._surface(path, node.resolution, facts, facts.statements[index], node.name, node.part)
        if node.name is None:
            yield from (_Node(self.resolve(path, star), None) for star in facts.scope.stars)
        elif not indexes:
            yield "no such name"
            yield from (_Node(self.resolve(path, star), node.name, node.part) for star in facts.scope.stars)
            if "__getattr__" in facts.bound:
                yield _Node(node.resolution, "__getattr__")

    def _expand(self, node: _Node) -> _Expanded:
        """Build the digest of one node's contents, the nodes its surface uses, its offers and the member names it reads, once within one run."""
        known = self._mut_expanded.get(node)
        if known is not None:
            return known
        pieces = tuple(self._pieces(node))
        expanded = _Expanded(
            _digest(p for p in pieces if isinstance(p, str)),
            tuple(dict.fromkeys(p for p in pieces if isinstance(p, _Node))),
            tuple(dict.fromkeys(p for p in pieces if isinstance(p, _Offer))),
            frozenset(name for p in pieces if isinstance(p, _Reads) for name in p.names),
        )
        self._mut_expanded[node] = expanded
        return expanded

    def _walk(self, roots: Iterable[_Node], read: frozenset[str]) -> tuple[_Node, ...]:
        """The nodes one file reaches from its roots.

        Every node a reached surface uses is reached. A member offered by a reached class is reached when pyright reads it implicitly (operators and the
        like) or when its name is read by the file (read) or by a reached surface. The names grow as the walk reaches surfaces, so an offer waits for its name.
        """
        names = set(read)
        seen: dict[_Node, None] = {}
        waiting: dict[str, list[_Node]] = {}
        pending = list(roots)
        while pending:
            node = pending.pop()
            if node in seen:
                continue
            seen[node] = None  # noqa: DOEFF007 - the walk keeps its own visited table
            expanded = self._expand(node)
            for name in expanded.reads - names:
                names.add(name)  # noqa: DOEFF007 - the walk keeps its own name set
                pending.extend(waiting.pop(name, ()))  # noqa: DOEFF007 - the walk keeps its own work list
            pending.extend(expanded.successors)  # noqa: DOEFF007 - the walk keeps its own work list
            for offer in expanded.offers:
                if offer.member in names or implicit(offer.member):
                    pending.append(offer.node)  # noqa: DOEFF007 - the walk keeps its own work list
                else:
                    waiting.setdefault(offer.member, []).append(offer.node)  # noqa: DOEFF007 - the walk keeps its own table
        return tuple(seen)

    def inputs_of(self, source: Path, own: str) -> str:
        """Build the input digest of one .hy under the root (own = the digest of the file itself: own_digest). If the expansion cannot be read, use a different digest on every run
        (checked every time). Walk the tree only once. The modules the walk reached are also recorded for the file, and modules_reached reads that record."""
        path = str(source)
        text = self._staged_text(path)
        if text is None:
            return f"unstaged:{uuid.uuid4()}"
        try:
            tree = ast.parse(text)
        except (SyntaxError, ValueError):
            return f"volatile:{uuid.uuid4()}"
        scan = _scan(tree)
        imported = tuple(target for targets in scan.imports.values() for target in targets)
        # A name in the bases of a class the file defines is read as a whole (overrides and abstract members are checked against all of it); other names the
        # file uses are read as used (head, construction, and the members whose name the file or a reached surface reads).
        subclassed = frozenset(
            chain
            for node in ast.walk(tree)
            if isinstance(node, ast.ClassDef)
            for base in (*node.bases, *(given.value for given in node.keywords))
            for chain in _scan(base).chains
        )
        used = (
            node
            for chain in scan.chains
            if chain[0] in scan.imports
            for node in self._imported_nodes(
                path, scan.imports[chain[0]], chain, _WHOLE if chain in subclassed else _USED
            )
        )
        # All from-import names (including unused ones: whether a name exists in the module appears in that file's diagnostics) and star targets.
        named = (
            _Node(self.resolve(path, target.imported_module), target.name, _USED)
            for target in imported
            if target.name is not None
        )
        stars = (_Node(self.resolve(path, star), None) for star in scan.stars)
        # All resolutions of the modules to import (whether and where they resolve appears in that file's diagnostics).
        resolutions = sorted(
            {
                self._spelled(self.resolve(path, target.imported_module))
                for target in (*imported, *scan.stars)
            }
        )
        reached = self._walk(dict.fromkeys((*used, *named, *stars)), attribute_names(tree))
        self._mut_reached[path] = frozenset(
            self._environment.places.spell(candidate.path).removeprefix("@root/")
            for node in reached
            for candidate in node.resolution
            if candidate.kind in ("pyi", "py", "hy") or candidate.kind.startswith("dist:")
        )
        local = sorted(self._expand(node).local for node in reached)
        return _digest(("target", self._environment.fingerprint, own, *resolutions, "→", *local))

    def modules_reached(self, sources: Iterable[Path]) -> frozenset[str]:
        """The modules whose declarations pyright resolves to check the files `sources` together (the module files and installed distributions of every node
        the files' walks reached -- header comment "groups"). Files whose inputs were not built in this run reach nothing. Spelled relative to
        the root, or with the place marks outside it."""
        return frozenset(
            module for source in sources for module in self._mut_reached.get(str(source), frozenset())
        )


@dataclass(frozen=True)
class GroupReach:
    """How often one run resolves the same modules again: groups = the number of pyright processes; resolutions = the sum over groups of the modules each
    resolves; distinct = the modules resolved at least once; repeated = the most repeated modules and the number of groups resolving each."""

    groups: int
    resolutions: int
    distinct: int
    repeated: tuple[tuple[str, int], ...]

    def line(self, group_size: int) -> str:
        """The one line for people (printed to standard error before the groups are checked)."""
        shown = ", ".join(f"{module} ({count} groups)" for module, count in self.repeated) or "none"
        return (
            f"carry groups: {self.groups} groups of up to {group_size} .hy files; modules resolved {self.resolutions} times for {self.distinct}"
            f" distinct modules -- resolved again in another group: {self.resolutions - self.distinct}; most repeated: {shown}"
        )


#: The number of most repeated modules a GroupReach names.
REPEATED_SHOWN = 5


def group_reach(reached: Sequence[frozenset[str]]) -> GroupReach:
    """Pure: count the modules the groups of one run resolve (reached = the modules of each group: InputGraph.modules_reached)."""
    counts = Counter(module for modules in reached for module in modules)
    repeated = tuple(
        (module, count)
        for module, count in sorted(counts.items(), key=lambda pair: (-pair[1], pair[0]))[:REPEATED_SHOWN]
        if count > 1
    )
    return GroupReach(len(reached), sum(len(modules) for modules in reached), len(counts), repeated)


def _ancestors(directory: str, stop: str) -> Iterator[str]:
    """The parent directories from dir up to stop (inclusive), starting from dir itself (never going outside stop)."""
    current = directory
    while _under(current, stop):
        yield current
        parent = os.path.dirname(current)
        if parent == current:
            return
        current = parent


def own_digest(source_text: str, projection_text: str, spans: object) -> str:
    """Build the digest of one .hy itself: the source, the expanded Python, and the position map (a diagnostic position is mapped back to the .hy position through the expansion and the map)."""
    return _digest(("own", source_text, projection_text, repr(spans)))
