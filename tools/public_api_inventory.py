"""List the public API each subpackage under ``packages/`` shows its users, and type every name.

The one place that counts a subpackage's public API (the rule under discussion: a subpackage shows
its users effects and handlers only). Tests that check the rule read ``inventory`` from here.

What is counted, per package dir:

- the names the import root's ``__init__`` exports (the roots are the wheel's packages in
  ``pyproject.toml``: hatch's ``packages``, maturin's ``python-source`` + ``module-name``,
  setuptools' discovered packages);
- the names every submodule whose path has no part starting with ``_`` exports (a module a user
  can import);
- every such submodule itself, as one row (shown by ``(submodule)``, named by its import name, kind
  ``other``): the public names come from the import root only, so a public submodule is outside
  the rule (ADR-DOE-API-001 R5 — hide it by giving its name a leading ``_``);
- ``[project.scripts]``, ``[project.entry-points]`` and the Rust executables of a maturin ``bin``.

doeff's own parts under ``packages/`` (``DOEFF_PARTS`` — the VM ``doeff-vm``, imported only by doeff) are not
package dirs of the inventory, as the repo root package ``doeff`` is not one (ADR-DOE-API-001 R11).

The names a moved-submodule shim's old path shows (the shim's own name, and the old names of the
modules below the package it moved to) are the names its pins list: the comment lines
``# moved-submodule-shim-names <old module>: <name> ...`` below the mark, written when the submodule
was hidden. Importing the old path gives the moved module itself, so without the pins a helper added
inside the ``_`` module would also count as a public name of the old path. A shim without pins for a
module shows every name, as below.

The names a module exports: its ``__all__`` when it has one, otherwise every name not starting
with ``_`` that the package itself defines (names imported from another package or the standard
library, and module objects, are not counted). A module that makes names on demand (a module-level
``__getattr__``) exports the names its ``__dir__`` and its ``from ... import`` statements (the
``if TYPE_CHECKING:`` block) list too. A Hy module's macros not starting with ``_``
(``_hy_export_macros`` when the module exports them) are counted too.

Kinds:

- ``effect``: a subclass of ``EffectBase``, an ``EffectBase`` value, or a function that makes an
  effect (its return type is an ``EffectBase`` subclass, or every ``return`` calls one);
- ``handler``: a value or class with the handler marker (``_doeff_is_handler_fn``), a function
  that returns a handler (a factory: its return type is ``ProgramHandler``, a ``Program -> Program``
  callable or a list of handlers, or every ``return`` builds a handler), or a raw handler
  function taking ``(effect, k)``. A factory is called with the least arguments it takes — none,
  or a placeholder for each parameter without a default — with HOME, the XDG dirs and the cwd
  pointed at a scratch dir, and must return a value with the marker, or a list or tuple of them
  (ADR-DOE-API-001 R3); a factory whose call raises keeps the verdict its return type gives;
- ``other``: decided to be neither — a program function (``@do``, ``defk``) or a function whose
  return type is a program, a function read as a factory whose call returns a value without the
  marker, any other function, class, exception, type, constant, macro, console script or entry
  point. A function that returns a program is a program helper (form ``program helper``) when
  nothing its body reads — and the bodies of its own package's functions it reads, followed
  through — installs a handler (``WithHandler``, a handler value, a handler builder or factory) or
  answers an effect (``Resume``, ``Pass``, ``Transfer`` ...) (ADR-DOE-API-001 R18): a helper stays
  ``other``, and the allowed table (``tests/data/public_api_allowed.json``) allows it by name in
  the group ``Allowed — program helper``. A plain function with a value's return type is a
  conversion (form ``conversion function`` — R35) when nothing its body reads, followed the same way, makes an
  effect, a handler or a program or reads the world (a clock, the environment, a file ...), and a
  builder (form ``builder`` — R37) when such a function returns a class its own package defines (the
  row's ``returns`` names that class);
- ``unclassified``: what the machine cannot decide — a function with no return type, or one that
  says nothing (``Any``, ``object``, a bare ``Callable``, a list of them), whose ``return``
  statements do not decide it either; a class named like an effect or a handler without being
  one (and a function returning one); a name of a module that cannot be imported.

Each package is imported in its own child process, so one package's import side effects and
failures stay out of the others.

Besides the rows, each package lists its effects' value types (``value_types``, ADR-DOE-API-001 R2): the
names it shows that are a class or a named type alias written in a field annotation of an effect class
it shows (a dataclass field or an ``__init__`` parameter, type arguments included), followed through the
fields of the value types the package defines itself (a Protocol's properties count as its fields — a field a
value only has to be readable by). The allowed table's group
``Allowed — effect value type`` may hold those names only. A field typed ``object`` or a bare ``tuple`` says
nothing, so the value types it carries are not found.

It lists its effects' answer types too (``answer_types``, R2): the names it shows that are a class or a
named type alias an effect class it defines declares as its answer (the ``T`` of ``EffectBase[T]``, or
``defeffect``'s ``:answer``), followed through the fields and the subclasses of the answer classes the
package defines itself (the cases a caller matches), and a type alias whose classes are all answer types.
A wait whose answer is whichever event types its caller names has no one ``T``: the events its package
defines for the bus are the ones it declares in its own ``__doeff_bus_events__``. The allowed table's group
``Allowed — effect answer type`` may hold those names only. An effect that says its answer only in its
docstring declares none.

    uv run python tools/public_api_inventory.py --json inventory.json --markdown inventory.md
    uv run python tools/public_api_inventory.py --package doeff-time --json -
"""

from __future__ import annotations

import argparse
import ast
import builtins
import collections
import contextlib
import dataclasses
import dis
import enum
import functools
import importlib
import importlib.util
import inspect
import itertools
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import types
import typing
from collections.abc import Callable, Iterable, Iterator, Sequence
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Literal, NamedTuple, NotRequired, TypedDict, cast

import tomllib

ROOT = Path(__file__).resolve().parents[1]

Kind = Literal["effect", "handler", "other", "unclassified"]
KINDS: tuple[Kind, ...] = ("effect", "handler", "other", "unclassified")
KIND_LABELS: dict[Kind, str] = {
    "effect": "effect",
    "handler": "handler",
    "other": "other",
    "unclassified": "unclassified",
}
ModuleReadWay = Literal["__all__", "own", "pinned", "text"]
#: What shows a public submodule's row (as ``(console script)`` shows a console script's).
SUBMODULE = "(submodule)"
#: The first line of a module left at a submodule's old path when the submodule moved to ``_<name>``.
SHIM_MARK = re.compile(r"#\s*moved-submodule-shim:\s*([\w.]+)\s*->\s*([\w.]+)")
#: A comment line below a shim's mark that pins the names one old path shows; the lines that follow
#: it starting ``#`` and two or more spaces go on with the same module's names.
SHIM_NAMES_MARK = re.compile(r"#\s*moved-submodule-shim-names\s+([\w.]+):(.*)")
SHIM_PIN_LINE = re.compile(r"#\s*moved-submodule-shim-names\s+[\w.]+:.*|#\s{2,}\S.*")

_MODULE_SUFFIXES = (".py", ".hy", ".pyi")
_EXTENSION_SUFFIXES = (".so", ".pyd")
_INIT_NAMES = ("__init__.py", "__init__.hy", "__init__.pyi")
_PROGRAM_TYPE_NAMES = frozenset({"Program", "Expand", "DoExpr", "DoCtrl", "ProgramBase"})
_PROGRAM_VALUE_TYPE_NAMES = _PROGRAM_TYPE_NAMES | {"Call", "Pure", "Perform"}
_HANDLER_TYPE_NAMES = frozenset({"ProgramHandler", "_InstalledHandler", "Handler"})
#: The forms of a function read as a handler factory (ADR-DOE-API-001 R3): called to check what it returns.
FACTORY_FORMS = frozenset({"function returning a handler", "function returning a handler stack"})
#: The form of a function read as a factory whose call returns a value without the handler marker.
NOT_A_FACTORY = "function not returning a handler"
#: The form of a function that returns a program which only emits effects (ADR-DOE-API-001 R18).
PROGRAM_HELPER = "program helper"
#: The forms of a function that returns a program and whose body goes past a helper's.
HELPER_INSTALLS = "function returning a program that installs a handler"
HELPER_ANSWERS = "function returning a program that answers an effect"
#: The form of a decorator over program functions (ADR-DOE-API-001 R38): it takes a function and returns a ``@do``
#: function defined inside it whose program only emits effects; one that takes settings returns such a decorator.
PROGRAM_DECORATOR = "program decorator"
#: The forms of a decorator over program functions whose body goes past a helper's.
DECORATOR_INSTALLS = "decorator returning a program function that installs a handler"
DECORATOR_ANSWERS = "decorator returning a program function that answers an effect"
_DECORATOR_BREACH_FORMS = {HELPER_INSTALLS: DECORATOR_INSTALLS, HELPER_ANSWERS: DECORATOR_ANSWERS}
#: The form of a plain function that turns a value into a value (ADR-DOE-API-001 R35): its body makes no
#: effect, handler or program and reads no clock, environment, file, process or randomness.
CONVERSION = "conversion function"
#: The form of a plain function that builds a value of a program's shape (ADR-DOE-API-001 R37): a conversion's
#: body whose return type is a class its own package defines (the row's ``returns`` names that class).
BUILDER = "builder"
#: The form of a plain function with a value's return type whose body goes past a conversion's.
PLAIN_FUNCTION = "function"
#: The form of a public Hy macro's row (a macro module shows only these — ADR-DOE-API-001 R14, R15, R31).
MACRO_FORM = "Hy macro"
#: The form of a class that subclasses ``BaseException`` (an exception type an effect or handler raises — R2).
EXCEPTION_CLASS = "exception class"
#: The forms of a command's row: a console script and a Rust executable maturin's bin puts (R7).
CONSOLE_SCRIPT = "console script"
RUST_EXECUTABLE = "Rust executable"
#: Where a wait whose answer is the event types its caller names declares the events its package defines for the bus
#: (doeff-events' ``WaitForEventEffect`` — its answer types, R2).
BUS_EVENTS_ATTRIBUTE = "__doeff_bus_events__"
# What a helper's body must not read, by name in doeff.program (and by name when read as an attribute).
_INSTALL_NAMES = ("WithHandler", "WithHandlerType", "with_handlers")
_ANSWER_NAMES = ("Resume", "ResumeThrow", "Transfer", "TransferThrow", "Pass")
# What a conversion's body must not read, by name (a global or an attribute): a program's or an effect's
# making, a clock, the environment, a file, a process, randomness and the console (ADR-DOE-API-001 R35).
_WORLD_NAMES = frozenset(
    {
        *_INSTALL_NAMES,
        *_ANSWER_NAMES,
        "Perform",
        "now",
        "utcnow",
        "today",
        "time",
        "time_ns",
        "monotonic",
        "monotonic_ns",
        "perf_counter",
        "perf_counter_ns",
        "sleep",
        "environ",
        "getenv",
        "open",
        "read_text",
        "read_bytes",
        "write_text",
        "write_bytes",
        "system",
        "popen",
        "Popen",
        "run",
        "check_output",
        "socket",
        "urlopen",
        "random",
        "randint",
        "choice",
        "urandom",
        "uuid1",
        "uuid4",
        "print",
        "input",
    }
)
_COROUTINE_FLAGS = inspect.CO_GENERATOR | inspect.CO_COROUTINE | inspect.CO_ASYNC_GENERATOR
# What a factory call may write under: pointed at a scratch dir while a factory is called.
_HOME_VARIABLES = ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME")
# The generic collections a function may return a handler stack in.
_COLLECTION_ORIGINS = (list, tuple, frozenset, collections.abc.Sequence, collections.abc.Iterable)
_CONSTANT_TYPES: tuple[type, ...] = (
    str,
    bytes,
    int,
    float,
    complex,
    bool,
    type(None),
    tuple,
    list,
    dict,
    set,
    frozenset,
    Path,
    re.Pattern,
    enum.Enum,
)
_HY_DEFINING_FORM = re.compile(
    r"\s*\((?:setv|defn|defk|deff|defp|defclass|defmacro|defhandler|defeffect|\S*def\S*)\s+(\S+)"
)
_HY_IMPORT_FORM = re.compile(r"\(import\s+([\w.]+)\s*\[([^\]]*)\]")
_HY_TOP_DEFINITION = re.compile(
    r"^\((?:defn|defk|deff|defp|defclass|defmacro|defhandler|setv)\s+([^\s()\[\]]+)", re.MULTILINE
)
# How many wrapper layers (``__wrapped__``, doeff's marks) and re-export hops are followed.
_FOLLOW_DEPTH = 8
_DEFAULT_TIMEOUT_SECONDS = 1800
_MISSING = object()
# The alias a ``type X = ...`` statement makes; the statement and its type come with Python 3.12, so 3.11 has no alias to read.
_TYPE_ALIAS_TYPES: tuple[type, ...] = (typing.TypeAliasType,) if sys.version_info >= (3, 12) else ()


class ExportRow(TypedDict):
    """One name a module (or the package's metadata) shows, with its kind and where it is defined.

    A builder's row (form ``BUILDER``) also names the class it returns (``built_class`` — its name and place).
    """

    module: str
    name: str
    kind: Kind
    form: str
    defined_at: str
    reason: str
    returns: NotRequired[str]


class MergedRow(ExportRow):
    """An ``ExportRow`` with every module that shows the same name and definition."""

    modules: list[str]


class ModuleRead(TypedDict):
    """How one public module was read: imported (its names by ``__all__`` or ``own``) or as text."""

    name: str
    read: ModuleReadWay
    error: str | None


class ValueType(TypedDict):
    """One name a package shows that is the type of a field of an effect class it shows (an effect's value type).

    ``fields`` is where the type is written: ``<effect class>.<field>``, or ``<helper>(<parameter>)`` for a parameter of a
    program helper (ADR-DOE-API-001 R2, R19 — ``value_types``). ``helpers`` is empty when an effect's fields reach the
    type; otherwise it lists the program helpers ``[module, name]`` whose parameters reach it, and the type is an effect
    value type only while one of them is allowed (the table's test reads the allowed table).
    """

    module: str
    name: str
    fields: list[str]
    helpers: list[list[str]]


class AnswerType(TypedDict):
    """One name a package shows that a caller reads out of an effect's answer (an effect's answer type).

    ``answers`` is where the type is reached: ``<effect class>`` (the effect declares it in its answer),
    ``bus event of <effect class>`` (a wait declares it in ``__doeff_bus_events__``), ``<class>.<field>`` (a field
    of an answer class) or ``child of <class>`` (ADR-DOE-API-001 R2 — ``answer_types``).
    """

    module: str
    name: str
    answers: list[str]


class SettingType(TypedDict):
    """One name a package shows that a handler it shows is built with (a handler's setting type).

    ``parameters`` is where the type is written: ``<handler or factory>(<parameter>)`` (a parameter of a handler,
    a handler class's ``__init__`` or a factory) or ``<class>.<field>`` (a field of a setting class the package
    defines — ADR-DOE-API-001 R2 — ``setting_types``).
    """

    module: str
    name: str
    parameters: list[str]


class PackageInventory(TypedDict):
    """The public API of one package dir (the JSON the child process hands the parent)."""

    dir: str
    distribution: str | None
    import_roots: list[str]
    notes: list[str]
    modules: list[ModuleRead]
    exports: list[ExportRow]
    value_types: list[ValueType]
    answer_types: list[AnswerType]
    settings: list[SettingType]
    error: str | None


@dataclass(frozen=True)
class Verdict:
    """The verdict on one name: its kind, its form (what it is) and the reason (what decided it).

    ``returns`` is set for a builder only: the class it returns (``built_class``).
    """

    kind: Kind
    form: str
    reason: str
    returns: str | None = None


@dataclass(frozen=True)
class Place:
    """Where a name is defined: the module, and its source file and line when they are known."""

    module: str
    file: str | None = None
    line: int | None = None


# --- the layout of a package dir (read from files only; the parent process uses this) ---


@dataclass(frozen=True)
class DoeffPart:
    """One of doeff's own parts under ``packages/``: a package only doeff (the repo root package) imports.

    A part is not a subpackage a user imports — a user reads its names from ``doeff`` — so the inventory does
    not count it, as it does not count ``doeff`` itself (ADR-DOE-API-001 R10, R11).
    ``tests/test_public_api_known_violations.py`` checks that no file outside doeff imports its root.
    """

    dir: str
    import_root: str


DOEFF_PARTS: tuple[DoeffPart, ...] = (DoeffPart("doeff-vm", "doeff_vm"),)


@dataclass(frozen=True)
class ImportRoot:
    """A top-level import name a package installs, and the dir holding its source."""

    name: str
    path: Path


@dataclass(frozen=True)
class _Installs:
    """What a build backend's config installs: import roots, Rust executables, notes for the reader."""

    roots: tuple[ImportRoot, ...] = ()
    rust_bins: tuple[str, ...] = ()
    notes: tuple[str, ...] = ()


@dataclass(frozen=True)
class PackageLayout:
    """What a package dir installs, read from its ``pyproject.toml`` (and ``Cargo.toml``)."""

    dir: Path
    distribution: str | None
    roots: tuple[ImportRoot, ...]
    maturin: bool
    scripts: dict[str, str]
    entry_points: dict[str, dict[str, str]]
    rust_bins: tuple[str, ...]
    notes: tuple[str, ...]


@dataclass(frozen=True)
class _Walked:
    """One file the walk below an import root reaches: its import name, the file, and whether it is a module.

    A namespace dir's shim is reached but is not a module (``_files_below``).
    """

    name: str
    path: Path
    is_module: bool


def package_dirs(repo: Path = ROOT) -> list[Path]:
    """Every package the inventory covers: each dir under ``packages/`` (not a dot or underscore dir, nor one of
    doeff's own parts — ``DOEFF_PARTS``)."""
    return sorted(
        path
        for path in (repo / "packages").iterdir()
        if path.is_dir()
        and not path.name.startswith((".", "_"))
        and path.name not in {part.dir for part in DOEFF_PARTS}
    )


def _table(data: dict[str, object], *keys: str) -> dict[str, object]:
    """The nested TOML table at ``keys``, so absent config reads as an empty table."""
    current = data
    for key in keys:
        found = current.get(key)
        if not isinstance(found, dict):
            return {}
        current = cast(dict[str, object], found)  # a TOML table: string keys
    return current


def _read_toml(path: Path) -> dict[str, object]:
    """A TOML file as a table (``tomllib`` answers ``dict[str, Any]``)."""
    return dict(tomllib.loads(path.read_text(encoding="utf-8")))


def _cargo_bins(package_dir: Path) -> tuple[str, ...]:
    """The executables a Cargo crate builds: its ``[[bin]]`` names, or the crate name for ``src/main.rs``."""
    cargo = package_dir / "Cargo.toml"
    if not cargo.is_file():
        return ()
    data = _read_toml(cargo)
    bins = data.get("bin")
    if isinstance(bins, list) and bins:
        return tuple(
            str(cast(dict[str, object], entry)["name"]) for entry in bins
        )  # [[bin]] tables
    if (package_dir / "src" / "main.rs").is_file():
        return (str(_table(data, "package")["name"]),)
    return ()


def _setuptools_roots(package_dir: Path, tool: dict[str, object]) -> tuple[ImportRoot, ...]:
    """The packages setuptools discovers: ``packages.find.where``, or ``src`` (src layout) or the dir."""
    where = _table(tool, "setuptools", "packages", "find").get("where")
    if isinstance(where, list):
        bases = [package_dir / str(entry) for entry in where]
    elif (package_dir / "src").is_dir():
        bases = [package_dir / "src"]
    else:
        bases = [package_dir]
    return tuple(
        ImportRoot(child.name, child)
        for base in bases
        for child in sorted(base.iterdir())
        if child.is_dir()
        and child.name.isidentifier()
        and child.name != "tests"
        and any((child / init).is_file() for init in _INIT_NAMES)
    )


def _installs(
    package_dir: Path, distribution: str | None, backend: str, tool: dict[str, object]
) -> _Installs:
    """What the package's build config installs (maturin, hatch, setuptools, or no build at all)."""
    maturin = _table(tool, "maturin")
    hatch_packages = _table(tool, "hatch", "build", "targets", "wheel").get("packages")
    if maturin and maturin.get("bindings") == "bin":
        return _Installs(
            rust_bins=_cargo_bins(package_dir),
            notes=("A package that holds a Rust executable (no module importable from Python)",),
        )
    if maturin:
        default_module = (distribution or package_dir.name).replace("-", "_")
        top = str(maturin.get("module-name", default_module)).split(".")[0]
        return _Installs(
            roots=(ImportRoot(top, package_dir / str(maturin.get("python-source", ".")) / top),)
        )
    if isinstance(hatch_packages, list):
        paths = [package_dir / str(entry) for entry in hatch_packages]
        return _Installs(
            roots=tuple(ImportRoot(path.name, path) for path in paths if path.name.isidentifier()),
            notes=tuple(
                f"{path.relative_to(package_dir)}: a dir that is not an import name (a type stub, etc.) -- not counted"
                for path in paths
                if not path.name.isidentifier()
            ),
        )
    if backend.startswith("setuptools"):
        return _Installs(roots=_setuptools_roots(package_dir, tool))
    if not backend:
        return _Installs(
            notes=(
                "No build configuration (uv package = false) -- no module importable from Python",
            )
        )
    return _Installs(notes=(f"cannot read the import roots of build backend {backend}",))


def read_layout(package_dir: Path) -> PackageLayout:
    """The import roots, scripts, entry points and executables one package dir installs."""
    pyproject = package_dir / "pyproject.toml"
    if not pyproject.is_file():
        return PackageLayout(
            package_dir,
            None,
            (),
            False,
            {},
            {},
            _cargo_bins(package_dir),
            ("no pyproject.toml",),
        )
    data = _read_toml(pyproject)
    project = _table(data, "project")
    tool = _table(data, "tool")
    distribution = str(project["name"]) if "name" in project else None
    backend = str(_table(data, "build-system").get("build-backend", ""))
    installs = _installs(package_dir, distribution, backend, tool)
    return PackageLayout(
        dir=package_dir,
        distribution=distribution,
        roots=installs.roots,
        maturin=bool(_table(tool, "maturin")),
        scripts={name: str(target) for name, target in _table(project, "scripts").items()},
        entry_points={
            group: {
                name: str(target) for name, target in _table(project, "entry-points", group).items()
            }
            for group in _table(project, "entry-points")
        },
        rust_bins=installs.rust_bins,
        notes=installs.notes,
    )


def plugin_modules(layout: PackageLayout) -> frozenset[str]:
    """The modules the package's ``pytest11`` entry points load (pytest reads the plugin's names there)."""
    return frozenset(
        target.partition(":")[0] for target in layout.entry_points.get("pytest11", {}).values()
    )


def _called_names(line: str) -> Iterator[tuple[str, str]]:
    """The ``(module, name)`` of each ``module.name(...)`` call in one ``.pth`` line ``site`` runs."""
    for node in ast.walk(ast.parse(line)):
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute):
            owner = ast.unparse(node.func.value)
            if all(part.isidentifier() for part in owner.split(".")):
                yield owner, node.func.attr


def startup_calls(package_dir: Path) -> frozenset[tuple[str, str]]:
    """The ``(module, name)`` the ``.pth`` files a package installs call at every start of the venv's Python.

    hatch's ``force-include`` puts the ``.pth`` into site-packages; ``site`` runs each of its lines that
    starts with ``import`` (doeff-hy's ``import doeff_hy_bytecode_guard; doeff_hy_bytecode_guard.install()``).
    """
    pyproject = package_dir / "pyproject.toml"
    if not pyproject.is_file():
        return frozenset()
    included = _table(
        _read_toml(pyproject), "tool", "hatch", "build", "targets", "wheel", "force-include"
    )
    return frozenset(
        call
        for source, target in included.items()
        if str(target).endswith(".pth") and (package_dir / source).is_file()
        for line in (package_dir / source).read_text(encoding="utf-8").splitlines()
        if line.startswith(("import ", "import\t"))
        for call in _called_names(line)
    )


def _module_name(prefix: str, relative: Path) -> str:
    """The import name of a module file or package dir below the package named ``prefix``."""
    *parents, last = relative.parts
    if last.endswith(_EXTENSION_SUFFIXES):
        last = last.split(".")[0]
    elif last.endswith(_MODULE_SUFFIXES):
        last = last.rsplit(".", 1)[0]
    return ".".join([prefix, *parents, last])


def _init_of(directory: Path) -> Path | None:
    """The ``__init__`` file that makes a dir a package (``None`` for a namespace dir)."""
    return next((directory / name for name in _INIT_NAMES if (directory / name).is_file()), None)


def _root_files(root: ImportRoot) -> Iterator[_Walked]:
    """The files of one import root: the root package, then the files below it (``_files_below``)."""
    if not root.path.is_dir():
        return
    yield _Walked(root.name, _init_of(root.path) or root.path, True)
    yield from _files_below(root.path, root.name, 0)


def _files_below(base: Path, prefix: str, depth: int) -> Iterator[_Walked]:
    """The public files below the package dir ``base`` (named ``prefix``), each with whether it is a module.

    A moved-submodule shim (``SHIM_MARK``) also stands for the modules below the package it moved
    to, by their old names: they stay importable at the old path until the shim is removed. A shim
    for a namespace dir (no ``__init__`` — doeff-cluster's areas) is walked through like the dir it
    stands for, and is not a module itself; it is still a shim, whose pins name the old modules below.
    """
    for path in sorted(base.rglob("*")):
        relative = path.relative_to(base)
        if any(part.startswith(("_", ".")) for part in relative.parts):
            continue
        init = _init_of(path) if path.is_dir() else None
        if init is not None:
            yield _Walked(_module_name(prefix, relative), init, True)
        elif path.is_file() and path.name.endswith(_MODULE_SUFFIXES + _EXTENSION_SUFFIXES):
            name = _module_name(prefix, relative)
            moved_to = _shim_package(name, path)
            yield _Walked(name, path, moved_to is None or _init_of(moved_to) is not None)
            if moved_to is not None and depth < _FOLLOW_DEPTH:
                yield from _files_below(moved_to, name, depth + 1)


def _shim_target(name: str, path: Path) -> Path | None:
    """The package dir or module file a moved-submodule shim stands for (``None`` for any other module).

    A shim's first line is ``# moved-submodule-shim: <old> -> <new>``, its old name is its own and
    the new one is a sibling (the shims the rewriting tool writes).
    """
    if path.suffix != ".py":
        return None
    with path.open(encoding="utf-8", errors="replace") as source:
        found = SHIM_MARK.fullmatch(source.readline().strip())
    if found is None or found.group(1) != name:
        return None
    parent, _, last = found.group(2).rpartition(".")
    if parent != name.rpartition(".")[0]:
        return None
    moved_to = path.parent / last
    if moved_to.is_dir():  # a package, or a namespace dir walked through
        return moved_to
    return next(
        (
            path.parent / f"{last}{suffix}"
            for suffix in (".py", ".hy")
            if (path.parent / f"{last}{suffix}").is_file()
        ),
        None,
    )


def _shim_package(name: str, path: Path) -> Path | None:
    """The package dir a moved-submodule shim stands for (``None`` for any other module)."""
    moved_to = _shim_target(name, path)
    return moved_to if moved_to is not None and moved_to.is_dir() else None


def _shim_source(name: str, path: Path) -> Path:
    """The file whose text stands for the module ``name`` at ``path``: the moved module's for a shim."""
    moved_to = _shim_target(name, path)
    if moved_to is None:
        return path
    return (_init_of(moved_to) or path) if moved_to.is_dir() else moved_to


def shim_pins(name: str, path: Path) -> dict[str, tuple[str, ...]]:
    """The names a moved-submodule shim pins, per old module (empty for any other module).

    The pins are the comment lines right below the mark (``SHIM_NAMES_MARK``); a line naming a
    module the shim does not stand for (neither its own name nor one below it) is not read.
    """
    if _shim_target(name, path) is None:
        return {}
    with path.open(encoding="utf-8", errors="replace") as source:
        below_mark = source.read().split("\n")[1:]
    block = list(
        itertools.takewhile(lambda line: SHIM_PIN_LINE.fullmatch(line) is not None, below_mark)
    )
    heads = [index for index, line in enumerate(block) if SHIM_NAMES_MARK.fullmatch(line)]
    return {
        found.group(1): tuple(
            word
            for text in (found.group(2), *(line[1:] for line in block[head + 1 : end]))
            for word in text.split()
        )
        for head, end in itertools.pairwise([*heads, len(block)])
        if (found := SHIM_NAMES_MARK.fullmatch(block[head])) is not None
        and (found.group(1) == name or found.group(1).startswith(f"{name}."))
    }


def pinned_names(layout: PackageLayout) -> dict[str, tuple[str, ...]]:
    """The names every shim of the package pins, per old module (``shim_pins`` of each shim)."""
    return {
        module: names
        for name, path in shim_modules(layout)
        for module, names in shim_pins(name, path).items()
    }


def shim_modules(layout: PackageLayout) -> list[tuple[str, Path]]:
    """The package's moved-submodule shims: the old name and the shim's file.

    A namespace dir's shim is one too, though it is not a public module (``_files_below``).
    """
    return sorted(
        (walked.name, walked.path)
        for root in layout.roots
        for walked in _root_files(root)
        if _shim_target(walked.name, walked.path) is not None
    )


def unpinned_shim_modules(layout: PackageLayout) -> list[str]:
    """The old modules a shim stands for that its pins do not list (each shows every name it has)."""
    shims = [name for name, _path in shim_modules(layout)]
    pinned = pinned_names(layout)
    return [
        name
        for name, _path in public_modules(layout)
        if name not in pinned and any(name == shim or name.startswith(f"{shim}.") for shim in shims)
    ]


def public_modules(layout: PackageLayout) -> list[tuple[str, Path]]:
    """Every module a user can import from the package: the roots and their public submodules.

    A submodule is public when no part of its path below the root starts with ``_`` (``__init__``
    stands for its package). A dir is a module when it holds an ``__init__``; a dir without one is
    walked through (its modules are importable through the namespace package). A module with both
    a source file and a ``.pyi`` stub is listed once, by its source.
    """
    candidates = [
        (walked.name, walked.path)
        for root in layout.roots
        for walked in _root_files(root)
        if walked.is_module
    ]
    # Stubs sort before sources of the same name, so the source is the one the dict keeps.
    ordered = sorted(candidates, key=lambda module: (module[0], module[1].suffix != ".pyi"))
    return sorted(dict(ordered).items())


# --- typing the names of imported modules (the child process uses this) ---


_Answer = typing.TypeVar("_Answer")


@dataclass(frozen=True)
class _Read(typing.Generic[_Answer]):
    """What one value gave a read: the value (held so its id is not reused while the child runs) and the answer."""

    value: object
    answer: _Answer


# The reads made so far, by the value's id: the names of a package read the same values again.
_STATICS: dict[tuple[int, str], _Read[object]] = {}
_DEFINITIONS: dict[int, _Read[object]] = {}


def _static(obj: object, name: str) -> object:
    """An attribute read without running descriptors or ``__getattr__`` (``_MISSING`` when absent)."""
    key = (id(obj), name)
    if key not in _STATICS:
        _STATICS[key] = _Read(obj, inspect.getattr_static(obj, name, _MISSING))
    return _STATICS[key].answer


def _is_handler_marked(obj: object) -> bool:
    """Whether a value carries doeff's handler marker (what every installer has)."""
    return _static(obj, "_doeff_is_handler_fn") is True


def _unwrapped_once(obj: object) -> object:
    """The value one doeff or functools wrapper holds (``_MISSING`` when ``obj`` wraps nothing)."""
    if isinstance(obj, functools.partial):
        return obj.func
    if isinstance(obj, types.MethodType):
        return obj.__func__
    if isinstance(obj, type):
        return _MISSING
    inner = (
        _static(obj, attribute)
        for attribute in ("__doeff_handler_data__", "__doeff_generator_function__", "__wrapped__")
    )
    return next((value for value in inner if value is not _MISSING), _MISSING)


def _definition(obj: object) -> object:
    """The function or class a value comes from, through doeff's and functools' wrappers."""
    key = id(obj)
    if key not in _DEFINITIONS:
        current = obj
        for _ in range(_FOLLOW_DEPTH):
            inner = _unwrapped_once(current)
            if inner is _MISSING or inner is current:
                break
            current = inner
        _DEFINITIONS[key] = _Read(obj, current)
    return _DEFINITIONS[key].answer


def _is_program_function(obj: object) -> bool:
    """Whether calling a value builds a program (a ``@do`` / ``defk`` function)."""
    current = obj
    for _ in range(_FOLLOW_DEPTH):
        if _static(current, "__doeff_generator_function__") is not _MISSING:
            return True
        inner = _static(current, "__wrapped__")
        if inner is _MISSING:
            return type(current).__name__ in {"DoFunction", "KleisliProgram"}
        current = inner
    return False


def _doeff_hy_handler_types() -> tuple[object, ...]:
    """doeff-hy's ``Handler`` type (a ``defhandler`` handler's type), when doeff-hy is installed."""
    if importlib.util.find_spec("doeff_hy") is None:
        return ()
    static_types = importlib.import_module("doeff_hy._static_types")
    return (static_types.__dict__["Handler"],) if "Handler" in static_types.__dict__ else ()


class _Classifier:
    """Types the values a package exports (holds doeff's types, imported once per child)."""

    def __init__(self) -> None:
        from doeff import EffectBase, do

        self.effect_base: type = EffectBase
        # What makes a ``def`` inside a decorator a program function (ADR-DOE-API-001 R38).
        self.do: object = do
        program_module = importlib.import_module("doeff.program")
        self.handler_builders: tuple[object, ...] = tuple(
            program_module.__dict__[name]
            for name in ("handler", "stacked_handlers", "_named_handler", "_rust_handler_installer")
            if name in program_module.__dict__
        )
        self.handler_types: tuple[object, ...] = (
            *(
                program_module.__dict__[name]
                for name in ("ProgramHandler", "_InstalledHandler")
                if name in program_module.__dict__
            ),
            *_doeff_hy_handler_types(),
        )
        # What makes a program function's body go past a helper's: a value of doeff.program, and the form it gives.
        self.helper_breaches: tuple[tuple[object, str], ...] = tuple(
            (program_module.__dict__[name], form)
            for names, form in ((_INSTALL_NAMES, HELPER_INSTALLS), (_ANSWER_NAMES, HELPER_ANSWERS))
            for name in names
            if name in program_module.__dict__
        )
        # The calls made so far, by the factory's id (a definition shown by several modules is called once).
        self._factory_calls: dict[int, _FactoryCall] = {}
        # The program helper's reads (ADR-DOE-API-001 R18), each made once per child: the functions of its
        # package a body reads, the bodies reached from a function, a body's first breach, a name's form.
        self._read_functions: dict[tuple[int, str], _Read[tuple[types.FunctionType, ...]]] = {}
        self._reached_bodies: dict[int, _Read[tuple[types.FunctionType, ...]]] = {}
        self._body_breaches: dict[int, _Read[_Breach | None]] = {}
        self._breach_forms: dict[tuple[str, int], _Read[str | None]] = {}
        # A body's first read past a conversion's (ADR-DOE-API-001 R35), made once per child.
        self._conversion_breaches: dict[int, _Read[_Breach | None]] = {}

    def is_effect_class(self, obj: object) -> bool:
        """Whether a value is an effect type (a subclass of ``EffectBase``)."""
        return isinstance(obj, type) and issubclass(obj, self.effect_base)

    def classify(self, obj: object, name: str) -> Verdict:
        """The inventory's verdict on one exported value: its kind, form and reason."""
        if isinstance(obj, type):
            return self._classify_class(obj, name)
        if callable(obj) and _is_function_like(obj) and not _is_handler_marked(obj):
            return self._classify_function(obj)
        value_type = type(obj)
        type_name = value_type.__name__
        from_doeff = value_type.__module__.startswith(("doeff_vm", "doeff."))
        rules: list[tuple[bool, Verdict]] = [
            (
                isinstance(obj, self.effect_base),
                Verdict("effect", "effect value", f"a {type_name} value (a subclass of EffectBase)"),
            ),
            (
                _is_handler_marked(obj),
                Verdict("handler", "handler", "has the handler mark (_doeff_is_handler_fn)"),
            ),
            (isinstance(obj, types.ModuleType), Verdict("other", "module", "module")),
            (
                from_doeff and type_name.endswith("Handler"),
                Verdict("handler", "VM handler value", f"a {type_name} value"),
            ),
            (_is_type_like(obj), Verdict("other", "type", f"type ({type_name})")),
            (isinstance(obj, _CONSTANT_TYPES), Verdict("other", "constant", f"constant ({type_name})")),
            (
                from_doeff and type_name in _PROGRAM_VALUE_TYPE_NAMES,
                Verdict("other", "program value", f"a {type_name} value"),
            ),
            (callable(obj), Verdict("other", "callable value", f"a {type_name} value (callable)")),
        ]
        fallback = Verdict("other", "value", f"a {type_name} value")
        return next((verdict for matched, verdict in rules if matched), fallback)

    def _classify_class(self, cls: type, name: str) -> Verdict:
        """The verdict on a class: an effect type, a handler class, or by what it is named."""
        names = (name, cls.__name__)
        rules: list[tuple[bool, Verdict]] = [
            (
                issubclass(cls, self.effect_base),
                Verdict("effect", "effect class", "a class that subclasses EffectBase"),
            ),
            (
                _is_handler_marked(cls),
                Verdict(
                    "handler", "handler class", "a class with the handler mark (_doeff_is_handler_fn)"
                ),
            ),
            (
                issubclass(cls, BaseException),
                Verdict("other", EXCEPTION_CLASS, "a subclass of BaseException"),
            ),
            (
                any(each.endswith("Effect") for each in names),
                Verdict("unclassified", "class", "the name ends in Effect but it is not a subclass of EffectBase"),
            ),
            (
                any(each.endswith("Handler") for each in names),
                Verdict("unclassified", "class", "the name ends in Handler but it has no handler mark"),
            ),
            (issubclass(cls, enum.Enum), Verdict("other", "Enum", "a subclass of Enum")),
            (_static(cls, "_is_protocol") is True, Verdict("other", "Protocol", "typing.Protocol")),
        ]
        return next(
            (verdict for matched, verdict in rules if matched), Verdict("other", "class", "class")
        )

    def _classify_function(self, obj: object) -> Verdict:
        """The verdict on a function: its parameters, then a program function, its return type, returns.

        A return type that says nothing about the value (``Any``, ``object``, a bare ``Callable``,
        a list of them) leaves the verdict to the ``return`` statements, and to unclassified when
        they do not decide it either.
        """
        verdict = self._read_function(obj)
        return self._called_factory(obj, verdict) if verdict.form in FACTORY_FORMS else verdict

    def _read_function(self, obj: object) -> Verdict:
        """The verdict read from a function's parameters, marks, return type and ``return`` statements."""
        function = _definition(obj)
        if _takes_effect_and_k(function):
            return Verdict(
                "handler", "bare handler function", "takes (effect, k) as arguments (no handler mark)"
            )
        if _is_program_function(obj):
            return self._program_verdict(
                function,
                Verdict("other", "program function", "a @do / defk function (calling it builds a program)"),
            )
        annotation = _return_annotation(function)
        decided = self._annotation_kind(annotation) if annotation is not _MISSING else None
        if decided is not None and decided.form == "function returning a program":
            return self._program_verdict(function, decided)
        if decided is not None:
            return decided
        if annotation is _MISSING or self._is_vague(annotation):
            unknown = (
                "no return type, and the shape of return does not decide it either"
                if annotation is _MISSING
                else f"return type {_annotation_text(annotation)} does not decide it, and the shape of return does not either"
            )
            return (
                self._returns_kind(function)
                or self._decorator_verdict(function)
                or Verdict("unclassified", "function", unknown)
            )
        return self._conversion_verdict(
            function,
            Verdict("other", PLAIN_FUNCTION, f"return type {_annotation_text(annotation)}"),
            annotation,
        )

    def _called_factory(self, obj: object, read: Verdict) -> Verdict:
        """The verdict on a function read as a factory, checked by calling it (ADR-DOE-API-001 R3).

        Called with the least arguments it takes: none when every parameter has a default, else a
        placeholder for each parameter without one (a factory that only keeps its arguments for the
        handler builds the handler; one that reads them when called fails). A call that fails keeps the
        verdict the return type or the returns gave (the failure may come from the placeholder or the
        machine — a missing executable — not from the factory's shape). One definition shown by
        several modules is called once.
        """
        needed = _required_parameters(obj)
        if needed is None or not callable(obj):
            return Verdict(read.kind, read.form, f"{read.reason}; its arguments cannot be read, so it was not called")
        how = (
            f"with placeholders for the required arguments {', '.join(parameter.name for parameter in needed)},"
            if needed
            else "with no arguments,"
        )
        key = id(obj)
        if key not in self._factory_calls:
            self._factory_calls[key] = _FactoryCall(obj, _call_factory(obj, needed))
        outcome = self._factory_calls[key].outcome
        if isinstance(outcome, _CallFailure):
            return Verdict(read.kind, read.form, f"{read.reason}; {how} calling it raises {outcome.error}")
        if _returns_handlers(outcome, many=read.form == "function returning a handler stack"):
            return Verdict(read.kind, read.form, f"{read.reason}; {how} calling it returns a handler")
        return Verdict(
            "other",
            NOT_A_FACTORY,
            f"{read.reason}, but {how} calling it returns a {type(outcome).__name__}"
            " (it lacks the handler mark _doeff_is_handler_fn)",
        )

    def _program_verdict(self, function: object, read: Verdict) -> Verdict:
        """The verdict on a function that returns a program: a program helper or not (ADR-DOE-API-001 R18).

        A helper's program only emits effects: nothing its body reads — and the bodies of the
        functions of its own package it reads, followed through — installs a handler or answers an
        effect. A body that cannot be read (not a Python function) keeps the verdict ``read`` gave.
        Each body is judged once per child, however many program functions read it.
        """
        if not isinstance(function, types.FunctionType):
            return Verdict(
                read.kind, read.form, f"{read.reason}; its body cannot be read, so it is not confirmed as a helper"
            )
        breaches = (
            found
            for current in self._package_bodies(function)
            if (found := self._body_breach(current)) is not None
        )
        breach = next(breaches, None)
        if breach is None:
            return Verdict(
                "other", PROGRAM_HELPER, f"{read.reason}; it installs no handler inside and answers no effect"
            )
        return Verdict(
            "other", breach.form, f"{read.reason}; {breach.where} reads {breach.name}"
        )

    def _decorator_verdict(self, function: object) -> Verdict | None:
        """The verdict on a decorator over program functions (ADR-DOE-API-001 R38); ``None`` when it is not one.

        Read from its source and never called. The program the decorated function builds is held to a
        helper's body (R18): nothing the decorator reads — the code defined inside it and the functions
        of its own package it reads, followed through — installs a handler or answers an effect.
        """
        node = _function_node(function)
        if node is None or not isinstance(function, types.FunctionType):
            return None
        shape = self._decorator_shape(node, function.__globals__)
        if shape is None:
            return None
        breaches = (
            found
            for current in self._package_bodies(function)
            if (found := self._body_breach(current)) is not None
        )
        breach = next(breaches, None)
        if breach is None:
            return Verdict(
                "other", PROGRAM_DECORATOR, f"{shape}; it installs no handler inside and answers no effect"
            )
        return Verdict(
            "other", _DECORATOR_BREACH_FORMS[breach.form], f"{shape}; {breach.where} reads {breach.name}"
        )

    def _decorator_shape(
        self, node: ast.FunctionDef | ast.AsyncFunctionDef, namespace: dict[str, object]
    ) -> str | None:
        """How a ``def`` reads as a decorator over program functions, for the row's reason (``None`` when it does not).

        A decorator takes the function it decorates as its one required argument, and every ``return``
        of it names a ``@do`` function defined inside it. A ``def`` that takes settings returns such a
        decorator defined inside it (``cache(ttl=60)``).
        """
        inner = _returned_def(node)
        if inner is None:
            return None
        if _takes_one_argument(node) and self._is_do_def(inner, namespace):
            return f"takes a function and returns the @do function {inner.name} defined inside it"
        made = _returned_def(inner)
        if made is not None and _takes_one_argument(inner) and self._is_do_def(made, namespace):
            return (
                f"returns the decorator {inner.name}, which takes a function and returns"
                f" the @do function {made.name} defined inside it"
            )
        return None

    def _is_do_def(self, node: ast.FunctionDef, namespace: dict[str, object]) -> bool:
        """Whether a ``def`` read from source carries doeff's ``@do`` (calling it builds a program)."""
        return any(_resolve(decorator, namespace) is self.do for decorator in node.decorator_list)

    def _conversion_verdict(self, function: object, read: Verdict, annotation: object) -> Verdict:
        """The verdict on a plain function with a value's return type: a conversion, a builder or neither
        (ADR-DOE-API-001 R35, R37).

        A conversion turns a value into a value: it is no generator or coroutine, and nothing its body
        reads — and the bodies of the functions of its own package it reads, followed through — makes
        an effect, a handler or a program, or reads a clock, the environment, a file, a process,
        randomness or the console by name. A builder is such a function whose return type
        (``annotation``) is a class its own package defines — it builds a value of a program's shape,
        as doeff-stream's ``subscribe`` builds a ``Source``; its row names the class
        (``built_class``), so the table's test can check that the package shows it. A body that cannot
        be read (not a Python function) keeps the verdict ``read`` gave.
        """
        if not isinstance(function, types.FunctionType):
            return read
        breaches = (
            found
            for current in self._package_bodies(function)
            if (found := self._conversion_breach(current)) is not None
        )
        breach = next(breaches, None)
        if breach is not None:
            return Verdict(
                read.kind, read.form, f"{read.reason}; {breach.where} reads {breach.name}"
            )
        clean = (
            "it makes no effect, handler or program inside, and reads no clock, environment, file, process or randomness"
        )
        built = _own_class(function, annotation)
        if built is None:
            return Verdict("other", CONVERSION, f"{read.reason}; {clean}")
        return Verdict(
            "other", BUILDER, f"{read.reason}; a class {built} of the same package; {clean}", built
        )

    def _conversion_breach(self, function: types.FunctionType) -> _Breach | None:
        """The first name (in name order) one body reads that takes it past a conversion's (judged once per body)."""
        key = id(function)
        if key not in self._conversion_breaches:
            if function.__code__.co_flags & _COROUTINE_FLAGS:
                found = _Breach(PLAIN_FUNCTION, function.__qualname__, "yield")
            else:
                found = next(
                    (
                        _Breach(PLAIN_FUNCTION, function.__qualname__, name)
                        for name, value in _read_values(function)
                        if self._goes_past_a_conversion(name, value)
                    ),
                    None,
                )
            self._conversion_breaches[key] = _Read(function, found)
        return self._conversion_breaches[key].answer

    def _goes_past_a_conversion(self, name: str, value: object) -> bool:
        """Whether one name a body reads takes it past a conversion's: a name of the world, or a value that makes an effect, a handler or a program."""
        if name in _WORLD_NAMES:
            return True
        if value is _MISSING:
            return False
        return self._called_kind(value) is not None or _is_program_function(value)

    def _package_bodies(self, function: types.FunctionType) -> tuple[types.FunctionType, ...]:
        """A function and the functions of its own package its body reads, followed through (each once).

        In the order reached: the function, then each step's newly read functions in the order read.
        """
        key = id(function)
        if key not in self._reached_bodies:
            package = (function.__module__ or "").split(".")[0]
            reached = {key: function}
            frontier: tuple[types.FunctionType, ...] = (function,)
            while frontier:
                step: dict[int, types.FunctionType] = {}
                for current in frontier:
                    for each in self._package_reads(current, package):
                        if id(each) not in reached:
                            step.setdefault(id(each), each)
                reached.update(step)
                frontier = tuple(step.values())
            self._reached_bodies[key] = _Read(function, tuple(reached.values()))
        return self._reached_bodies[key].answer

    def _package_reads(
        self, function: types.FunctionType, package: str
    ) -> tuple[types.FunctionType, ...]:
        """The functions of ``package`` a function's body reads by a global name (read once per body)."""
        key = (id(function), package)
        if key not in self._read_functions:
            self._read_functions[key] = _Read(function, tuple(_read_functions(function, package)))
        return self._read_functions[key].answer

    def _body_breach(self, function: types.FunctionType) -> _Breach | None:
        """The first name (in name order) one body reads that takes it past a helper's (judged once per body)."""
        key = id(function)
        if key not in self._body_breaches:
            breaches = (
                _Breach(form, function.__qualname__, name)
                for name, value in _read_values(function)
                if (form := self._breach_form(name, value)) is not None
            )
            self._body_breaches[key] = _Read(function, next(breaches, None))
        return self._body_breaches[key].answer

    def _breach_form(self, name: str, value: object) -> str | None:
        """The form one name a body reads gives past a helper's (``None`` when a helper may read it).

        A global is read by its value — doeff's ``WithHandler`` and handler control (``Resume``,
        ``Pass`` ...), a handler value, builder or factory; an attribute (``doeff.Resume``) by its name.
        Each name and value is judged once per child.
        """
        key = (name, id(value))
        if key not in self._breach_forms:
            self._breach_forms[key] = _Read(value, self._judged_breach_form(name, value))
        return self._breach_forms[key].answer

    def _judged_breach_form(self, name: str, value: object) -> str | None:
        """The form ``_breach_form`` gives, judged from the name and value."""
        if value is _MISSING:
            if name in _INSTALL_NAMES:
                return HELPER_INSTALLS
            return HELPER_ANSWERS if name in _ANSWER_NAMES else None
        listed = (form for target, form in self.helper_breaches if value is target)
        found = next(listed, None)
        if found is not None:
            return found
        return HELPER_INSTALLS if self._called_kind(value) == "handler" else None

    def _is_vague(self, annotation: object) -> bool:
        """Whether a return type says nothing about effect or handler (``Any``, a ``Callable``, a list of them)."""
        if (
            annotation in (typing.Any, object, list, tuple)
            or annotation is collections.abc.Callable
        ):
            return True
        origin = typing.get_origin(annotation)
        if origin is collections.abc.Callable:
            return True
        if origin in _COLLECTION_ORIGINS:
            return any(
                self._is_vague(arg) for arg in typing.get_args(annotation) if arg is not Ellipsis
            )
        return False

    def _annotation_kind(self, annotation: object) -> Verdict | None:
        """The verdict a return type gives (``None`` when it says neither effect, handler nor program)."""
        if isinstance(annotation, str):
            return _named_annotation_kind(annotation)
        text = _annotation_text(annotation)
        origin = typing.get_origin(annotation)
        base = origin if origin is not None else annotation
        rules: list[tuple[bool, Verdict]] = [
            (
                self._is_effect_type(annotation),
                Verdict("effect", "function making an effect", f"return type {text} (a subclass of EffectBase)"),
            ),
            (
                self._is_handler_type(annotation),
                Verdict("handler", "function returning a handler", f"return type {text}"),
            ),
            (
                self._is_handler_collection(annotation),
                Verdict("handler", "function returning a handler stack", f"return type {text}"),
            ),
            (
                isinstance(base, type) and base.__name__.endswith("Handler"),
                Verdict(
                    "unclassified",
                    "function",
                    f"the name of return type {text} ends in Handler but it has no handler mark",
                ),
            ),
            (
                _is_program_type(annotation),
                Verdict("other", "function returning a program", f"return type {text}"),
            ),
        ]
        return next((verdict for matched, verdict in rules if matched), None)

    def _is_handler_type(self, annotation: object) -> bool:
        """Whether a return type is a handler: doeff's handler types, a marked class, or ``Program -> Program``."""
        if any(annotation is handler_type for handler_type in self.handler_types):
            return True
        if isinstance(annotation, type) and _is_handler_marked(annotation):
            return True
        if typing.get_origin(annotation) is not collections.abc.Callable:
            return False
        parameters, result = typing.get_args(annotation)
        return (
            isinstance(parameters, list)
            and len(parameters) == 1
            and _is_program_type(parameters[0])
            and _is_program_type(result)
        )

    def _is_handler_collection(self, annotation: object) -> bool:
        """Whether a return type is a list or tuple of handlers (a stack to install)."""
        if typing.get_origin(annotation) not in _COLLECTION_ORIGINS:
            return False
        members = [arg for arg in typing.get_args(annotation) if arg is not Ellipsis]
        return bool(members) and all(self._is_handler_type(arg) for arg in members)

    def _is_effect_type(self, annotation: object) -> bool:
        """Whether a return type is an effect type: the class, a generic of it, or a union of them."""
        if self.is_effect_class(annotation):
            return True
        origin = typing.get_origin(annotation)
        if origin in (typing.Union, types.UnionType):
            members = [arg for arg in typing.get_args(annotation) if arg is not type(None)]
            return bool(members) and all(self._is_effect_type(arg) for arg in members)
        return origin is not None and self.is_effect_class(origin)

    def _returns_kind(self, function: object) -> Verdict | None:
        """The verdict every ``return`` of a Python function agrees on (``None`` when they do not)."""
        node = _function_node(function)
        if node is None or not isinstance(function, types.FunctionType):
            return None
        returned = [statement.value for statement in _own_returns(node)]
        if all(value is None for value in returned):
            return Verdict("other", "function", "returns no value")
        nested = {
            child.name: child
            for child in ast.walk(node)
            if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)) and child is not node
        }
        kinds = {
            self._returned_kind(value, function.__globals__, nested)
            for value in returned
            if value is not None
        }
        if kinds == {"effect"}:
            return Verdict("effect", "function making an effect", "return calls an effect class")
        if kinds == {"handler"}:
            return Verdict("handler", "function returning a handler", "return builds a handler")
        return None

    def _returned_kind(
        self,
        value: ast.expr,
        namespace: dict[str, object],
        nested: dict[str, ast.FunctionDef | ast.AsyncFunctionDef],
    ) -> Kind | None:
        """Whether one returned expression is an effect or a handler, read with the module's globals."""
        if isinstance(value, ast.Call):
            return self._called_kind(_resolve(value.func, namespace))
        if isinstance(value, ast.Name) and value.id in nested:
            definition = nested[value.id]
            marked = any(_decorator_name(item) == "handler" for item in definition.decorator_list)
            return "handler" if marked or _def_takes_effect_and_k(definition) else None
        target = _resolve(value, namespace)
        if _is_handler_marked(target):
            return "handler"
        return "effect" if isinstance(target, self.effect_base) else None

    def _called_kind(self, target: object) -> Kind | None:
        """Whether calling ``target`` makes an effect or a handler (an effect class, a handler builder)."""
        if self.is_effect_class(target):
            return "effect"
        if any(target is builder for builder in self.handler_builders) or _is_handler_marked(
            target
        ):
            return "handler"
        if target is _MISSING or not callable(target) or isinstance(target, type):
            return None
        annotation = _return_annotation(_definition(target))
        decided = self._annotation_kind(annotation) if annotation is not _MISSING else None
        return (
            decided.kind if decided is not None and decided.kind in ("effect", "handler") else None
        )


def _is_program_type(annotation: object) -> bool:
    """Whether a type is doeff's program type (``Program``, ``DoExpr`` ...), a generic of it or a union of them."""
    origin = typing.get_origin(annotation)
    if origin in (typing.Union, types.UnionType):
        return all(_is_program_type(arg) for arg in typing.get_args(annotation))
    base = origin if origin is not None else annotation
    return isinstance(base, type) and base.__name__ in _PROGRAM_TYPE_NAMES


def _named_annotation_kind(annotation: str) -> Verdict:
    """The verdict of a return type left as text (one the module's globals cannot evaluate)."""
    head = annotation.split("[", 1)[0].strip().rsplit(".", 1)[-1]
    if head in _HANDLER_TYPE_NAMES:
        return Verdict("handler", "function returning a handler", f"return type {annotation}")
    if head in _PROGRAM_TYPE_NAMES:
        return Verdict("other", "function returning a program", f"return type {annotation}")
    return Verdict("unclassified", "function", f"cannot resolve return type {annotation}")


def _is_function_like(obj: object) -> bool:
    """Whether a callable value is a function (so its return type and body can be read)."""
    if isinstance(obj, functools.partial):
        return True
    return isinstance(
        _definition(obj), (types.FunctionType, types.BuiltinFunctionType, types.MethodType)
    )


def _is_type_like(obj: object) -> bool:
    """Whether a value is a typing construct (``TypeVar``, alias, union, special form)."""
    typing_kinds = (
        typing.TypeVar,
        typing.ParamSpec,
        *_TYPE_ALIAS_TYPES,
        types.UnionType,
        types.GenericAlias,
    )
    return isinstance(obj, typing_kinds) or type(obj).__module__ == "typing"


def _return_annotation(function: object) -> object:
    """A function's return type, evaluated when it can be (its text when not; ``_MISSING`` when absent)."""
    if not callable(function):
        return _MISSING
    try:
        signature = inspect.signature(function)
    except (TypeError, ValueError, NameError):
        return _MISSING
    annotation = signature.return_annotation
    if annotation is inspect.Signature.empty:
        return _MISSING
    if isinstance(annotation, str) and isinstance(function, types.FunctionType):
        try:
            return eval(annotation, function.__globals__)  # the module's own annotation text
        except (NameError, AttributeError, SyntaxError, TypeError):
            return annotation
    return annotation


def built_class(name: str, place: str) -> str:
    """How a builder's row names the class it returns (``returns``), and how a class row is matched to it:
    the class's name at its place (the place alone is the module's name outside the repo, so the name tells
    two classes of one module apart)."""
    return f"{name}({place})"


def _own_class(function: types.FunctionType, annotation: object) -> str | None:
    """The class a return type names (``built_class``) when it is a class of the function's own package
    (the top-level import name) — ``None`` for any other type."""
    if not isinstance(annotation, type) or issubclass(annotation, BaseException):
        return None
    if annotation.__module__.split(".")[0] != (function.__module__ or "").split(".")[0]:
        return None
    place = _code_place(annotation)
    return None if place is None else built_class(annotation.__name__, _place_text(place))


def _annotation_text(annotation: object) -> str:
    """A return type as a reader writes it, for the row's reason."""
    if isinstance(annotation, str):
        return annotation
    if isinstance(annotation, type):
        return annotation.__qualname__
    return repr(annotation).replace("typing.", "")


def _takes_effect_and_k(function: object) -> bool:
    """Whether a function is a raw handler: two required positional parameters, the second ``k``."""
    if not isinstance(function, types.FunctionType):
        return False
    required = [
        parameter
        for parameter in inspect.signature(function).parameters.values()
        if parameter.kind in (parameter.POSITIONAL_ONLY, parameter.POSITIONAL_OR_KEYWORD)
        and parameter.default is parameter.empty
    ]
    return len(required) == 2 and required[1].name == "k"


@dataclass(frozen=True)
class _Breach:
    """What takes a function's body past a helper's or a conversion's: the form it gives, who reads it, the name read."""

    form: str
    where: str
    name: str


_GLOBAL_READS = frozenset({"LOAD_GLOBAL", "LOAD_NAME"})


@dataclass(frozen=True)
class _CodeReads:
    """The names a code object reads, told apart by how they are read.

    ``variables`` are the names read as a global variable (``state``): judged by the value the module
    holds under the name. ``attributes`` are every other name the code gives (``seen.state``, a stored
    attribute, an imported module or member): an attribute is no global of the module, so it is judged
    by its name alone and never by the global value of the same name.
    """

    variables: frozenset[str]
    attributes: frozenset[str]

    def judged(self) -> Iterator[tuple[str, bool]]:
        """Each ``(name, is_variable)`` read, in name order, a name read both ways first as a variable."""
        both = [(name, True) for name in self.variables] + [(name, False) for name in self.attributes]
        yield from sorted(both, key=lambda read: (read[0], not read[1]))


def _code_reads(code: types.CodeType) -> _CodeReads:
    """The global-variable and the attribute names a code object reads, with those of the code defined inside it."""
    variables: set[str] = set()
    attributes: set[str] = set()
    for instruction in dis.get_instructions(code):
        if instruction.opcode in dis.hasname:
            (variables if instruction.opname in _GLOBAL_READS else attributes).add(
                str(instruction.argval)
            )
    for constant in code.co_consts:
        if isinstance(constant, types.CodeType):
            inner = _code_reads(constant)
            variables |= inner.variables
            attributes |= inner.attributes
    return _CodeReads(frozenset(variables), frozenset(attributes))


def _read_values(function: types.FunctionType) -> Iterator[tuple[str, object]]:
    """Each name a body reads with what it is judged by: a global variable by its value, an attribute (``_MISSING``) by its name."""
    for name, is_variable in _code_reads(function.__code__).judged():
        yield name, function.__globals__.get(name, _MISSING) if is_variable else _MISSING


def _read_functions(function: types.FunctionType, package: str) -> Iterator[types.FunctionType]:
    """The functions of ``package`` (the top-level import name) a function's body reads by a global name."""
    for name in sorted(_code_reads(function.__code__).variables):
        value = function.__globals__.get(name, _MISSING)
        inner = _definition(value) if value is not _MISSING else _MISSING
        if (
            isinstance(inner, types.FunctionType)
            and (inner.__module__ or "").split(".")[0] == package
        ):
            yield inner


@dataclass(frozen=True)
class _CallFailure:
    """A factory call that raised: the error, for the row's reason."""

    error: str


@dataclass(frozen=True)
class _FactoryCall:
    """One factory call: the factory (held so its id is not reused) and what the call gave."""

    factory: object
    outcome: object


class _Placeholder:
    """What a factory call passes for a parameter without a default: no value, only a stand-in."""

    def __repr__(self) -> str:
        return "<placeholder argument of public_api_inventory>"


def _required_parameters(function: object) -> list[inspect.Parameter] | None:
    """The parameters a call must pass (no default, not ``*args`` / ``**kwargs``); ``None`` when unreadable."""
    try:
        parameters = inspect.signature(function).parameters.values()
    except (TypeError, ValueError, NameError):
        return None
    variadic = (inspect.Parameter.VAR_POSITIONAL, inspect.Parameter.VAR_KEYWORD)
    return [
        parameter
        for parameter in parameters
        if parameter.default is parameter.empty and parameter.kind not in variadic
    ]


@contextlib.contextmanager
def _scratch_home() -> Iterator[None]:
    """HOME, the XDG dirs and the cwd pointed at a scratch dir, for one factory call.

    A factory may make its state dir when called (an index or a
    workspace dir); it makes it in the scratch dir, not in the home of whoever lists the API. A path
    a module computed when imported is not moved — the call keeps writing there.
    """
    environment = os.environ  # the one place that reads and writes this process's environment
    saved = {name: environment.get(name) for name in _HOME_VARIABLES}
    cwd = os.getcwd()
    with tempfile.TemporaryDirectory(
        prefix="public-api-call-", ignore_cleanup_errors=True
    ) as scratch:
        environment["HOME"] = scratch
        for name in _HOME_VARIABLES[1:]:
            environment.pop(name, None)
        os.chdir(scratch)
        try:
            yield
        finally:
            os.chdir(cwd)
            for name, value in saved.items():
                if value is None:
                    environment.pop(name, None)
                else:
                    environment[name] = value


def _call_factory(factory: Callable[..., object], needed: list[inspect.Parameter]) -> object:
    """What calling a factory with a placeholder for each needed parameter gives (``_CallFailure`` when it raises)."""
    positional = [
        _Placeholder() for parameter in needed if parameter.kind is parameter.POSITIONAL_ONLY
    ]
    keywords = {
        parameter.name: _Placeholder()
        for parameter in needed
        if parameter.kind is not parameter.POSITIONAL_ONLY
    }
    try:
        with _scratch_home(), contextlib.redirect_stdout(sys.stderr):
            return factory(*positional, **keywords)
    except (Exception, SystemExit) as error:  # the failure is written into the row, not dropped
        return _CallFailure(f"{type(error).__name__}: {error}".splitlines()[0][:300])


def _returns_handlers(value: object, *, many: bool) -> bool:
    """Whether a factory's value is a handler (``many``: a list or tuple of handlers, empty or not)."""
    if not many:
        return _is_handler_marked(value)
    if not isinstance(value, (list, tuple)):
        return False
    members: Sequence[object] = value
    return all(_is_handler_marked(member) for member in members)


def _def_takes_effect_and_k(node: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    """``_takes_effect_and_k`` for a ``def`` read from source (a handler body defined inside a factory)."""
    positional = [*node.args.posonlyargs, *node.args.args]
    required = positional[: len(positional) - len(node.args.defaults)]
    return len(required) == 2 and required[1].arg == "k"


def _function_node(function: object) -> ast.FunctionDef | ast.AsyncFunctionDef | None:
    """The ``def`` of a Python function, parsed from its source (``None`` for Hy and native code)."""
    if not isinstance(function, types.FunctionType) or not function.__code__.co_filename.endswith(
        ".py"
    ):
        return None
    try:
        tree = ast.parse(textwrap.dedent(inspect.getsource(function)))
    except (OSError, TypeError, SyntaxError):
        return None
    first = tree.body[0] if tree.body else None
    return first if isinstance(first, (ast.FunctionDef, ast.AsyncFunctionDef)) else None


def _own_returns(node: ast.AST) -> Iterator[ast.Return]:
    """The ``return`` statements of a function, not those of the functions and classes inside it."""
    for child in ast.iter_child_nodes(node):
        if isinstance(child, ast.Return):
            yield child
        elif not isinstance(
            child, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)
        ):
            yield from _own_returns(child)


def _own_defs(node: ast.AST) -> Iterator[ast.FunctionDef]:
    """The ``def`` statements of a function, not those of the functions and classes inside it."""
    for child in ast.iter_child_nodes(node):
        if isinstance(child, ast.FunctionDef):
            yield child
        elif not isinstance(child, (ast.AsyncFunctionDef, ast.Lambda, ast.ClassDef)):
            yield from _own_defs(child)


def _returned_def(node: ast.FunctionDef | ast.AsyncFunctionDef) -> ast.FunctionDef | None:
    """The one ``def`` inside a function that every ``return`` of it names (``None`` when a return gives anything else)."""
    names = {
        statement.value.id if isinstance(statement.value, ast.Name) else None
        for statement in _own_returns(node)
    }
    if len(names) != 1 or None in names:
        return None
    found = [each for each in _own_defs(node) if each.name in names]
    return found[0] if len(found) == 1 else None


def _takes_one_argument(node: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
    """Whether a ``def`` read from source must be passed exactly one argument (the function a decorator takes)."""
    positional = [*node.args.posonlyargs, *node.args.args]
    required = positional[: len(positional) - len(node.args.defaults)]
    keyword_only = [
        argument
        for argument, default in zip(node.args.kwonlyargs, node.args.kw_defaults, strict=True)
        if default is None
    ]
    return len(required) == 1 and not keyword_only


def _decorator_name(decorator: ast.expr) -> str | None:
    """The last name of a decorator (``@handler``, ``@doeff.handler``, ``@handler(...)``)."""
    if isinstance(decorator, ast.Call):
        return _decorator_name(decorator.func)
    if isinstance(decorator, ast.Name):
        return decorator.id
    if isinstance(decorator, ast.Attribute):
        return decorator.attr
    return None


def _resolve(expression: ast.expr, namespace: dict[str, object]) -> object:
    """The value a name or dotted attribute refers to in a module's globals (``_MISSING`` otherwise)."""
    if isinstance(expression, ast.Name):
        if expression.id in namespace:
            return namespace[expression.id]
        builtins = namespace.get("__builtins__")
        if isinstance(builtins, dict) and expression.id in builtins:
            return cast(dict[str, object], builtins)[expression.id]  # the module's builtins table
        return _MISSING
    if isinstance(expression, ast.Attribute):
        owner = _resolve(expression.value, namespace)
        return _MISSING if owner is _MISSING else _static(owner, expression.attr)
    return _MISSING


# --- where a name is defined ---


@functools.cache
def _source_text(file: str) -> str | None:
    """A source file's text, read once per child (``None`` when it cannot be read)."""
    try:
        return Path(file).read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None


@dataclass(frozen=True)
class _HyImport:
    """One Hy ``(import x [a b])`` form: the module and the names it brings in."""

    source: str
    names: frozenset[str]


@dataclass(frozen=True)
class _HyForms:
    """A Hy module's defining and ``import`` forms, read from its text once per child."""

    defined: dict[str, int]  # each defined name's first line (looked up by name for every export)
    imports: tuple[_HyImport, ...]


@functools.cache
def _hy_forms(file: str) -> _HyForms | None:
    """The defining and ``import`` forms of a Hy source (``None`` when it cannot be read)."""
    text = _source_text(file)
    if text is None:
        return None
    defined: dict[str, int] = {}
    for number, line in enumerate(text.splitlines(), start=1):
        match = _HY_DEFINING_FORM.match(line)
        if match:
            defined.setdefault(match.group(1).rstrip(")"), number)
    imports = tuple(
        _HyImport(match.group(1), frozenset(match.group(2).split()))
        for match in _HY_IMPORT_FORM.finditer(text)
    )
    return _HyForms(defined, imports)


@functools.cache
def _source_tree(file: str) -> ast.Module | None:
    """A Python file's syntax tree, parsed once per child (``None`` when it does not parse)."""
    text = _source_text(file)
    try:
        return ast.parse(text) if text is not None else None
    except SyntaxError:
        return None


def _module_file(module_name: str) -> str | None:
    """The source file of an imported module (``None`` for one not imported or without a file)."""
    module = sys.modules.get(module_name)
    file = module.__dict__.get("__file__") if module is not None else None
    return file if isinstance(file, str) else None


@dataclass(frozen=True)
class _Sources:
    """Finds where a plain value is bound, and tells the package's own modules from the others."""

    roots: tuple[str, ...]

    def origin(self, module_name: str, name: str, depth: int = 0) -> Place:
        """Where a plain value is bound, following ``from x import name`` to the module that binds it.

        A name the module neither binds nor imports by name is followed through its
        ``from x import *`` statements (a module that only re-shows another's names, as the old path
        of a submodule renamed to ``_<name>`` does), so both paths read the same definition place.
        A root that reads the name on first use is followed through its ``_LAZY_EXPORTS`` table.
        """
        file = _module_file(module_name)
        if file is None or depth > _FOLLOW_DEPTH:
            return Place(module_name, file)
        if file.endswith(".hy"):
            return self._hy_origin(module_name, file, name, depth)
        tree = _source_tree(file) if file.endswith(".py") else None
        statements = list(_top_statements(tree.body)) if tree is not None else []
        here = Place(module_name, file)
        found = (self._statement_origin(statement, here, name, depth) for statement in statements)
        starred = (self._star_origin(statement, here, name, depth) for statement in statements)
        place = next((place for place in itertools.chain(found, starred) if place is not None), None)
        return place or self._lazy_origin(module_name, name, depth) or here

    def _lazy_origin(self, module_name: str, name: str, depth: int) -> Place | None:
        """``origin`` through the root's table of names read on first use (``_LAZY_EXPORTS``: name -> module).

        The ``if TYPE_CHECKING:`` imports name only the modules type checkers can read (a ``.py`` or a
        ``.pyi`` — the former move tool), so a value of a Hy module without a stub is named by the
        table alone. ``None`` when the module has no table or the table does not have ``name``.
        """
        module = sys.modules.get(module_name)
        table = module.__dict__.get("_LAZY_EXPORTS") if module is not None else None
        source = table.get(name) if isinstance(table, dict) else None
        if not isinstance(source, str):
            return None
        return self.origin(source, name, depth + 1) if source in sys.modules else Place(source)

    def _statement_origin(
        self, statement: ast.stmt, module: Place, name: str, depth: int
    ) -> Place | None:
        """``origin`` when one module-level statement binds ``name`` (``None`` when it does not)."""
        if _binds(statement, name):
            return Place(module.module, module.file, statement.lineno)
        if not isinstance(statement, ast.ImportFrom) or module.file is None:
            return None
        for alias in statement.names:
            if (alias.asname or alias.name) == name and alias.name != "*":
                source = _absolute_module(module.module, module.file, statement)
                return (
                    self.origin(source, alias.name, depth + 1)
                    if source in sys.modules
                    else Place(source)
                )
        return None

    def _star_origin(
        self, statement: ast.stmt, module: Place, name: str, depth: int
    ) -> Place | None:
        """``origin`` through a ``from x import *`` whose module has ``name`` (``None`` otherwise)."""
        if not isinstance(statement, ast.ImportFrom) or module.file is None:
            return None
        if [alias.name for alias in statement.names] != ["*"]:
            return None
        source = _absolute_module(module.module, module.file, statement)
        source_module = sys.modules.get(source)
        if source_module is None or name not in source_module.__dict__:
            return None
        return self.origin(source, name, depth + 1)

    def _hy_origin(self, module_name: str, file: str, name: str, depth: int) -> Place:
        """``origin`` for a Hy module, read from its text (its defining forms and ``import`` forms)."""
        forms = _hy_forms(file)
        if forms is None:
            return Place(module_name, file)
        hy_names = {name, name.replace("_", "-")}
        lines = [forms.defined[each] for each in hy_names if each in forms.defined]
        if lines:
            return Place(module_name, file, min(lines))
        for imported in forms.imports:
            if hy_names & imported.names:
                source = imported.source
                return (
                    self.origin(source, name, depth + 1) if source in sys.modules else Place(source)
                )
        return Place(module_name, file)

    def is_own_module(self, module_name: str) -> bool:
        """Whether a module belongs to the package being read (one of its import roots)."""
        return module_name.split(".")[0] in self.roots


def _top_statements(body: list[ast.stmt]) -> Iterator[ast.stmt]:
    """Module-level statements, including those under ``if`` / ``try`` / ``with``."""
    for statement in body:
        if isinstance(statement, ast.If):
            yield from _top_statements(statement.body)
            yield from _top_statements(statement.orelse)
        elif isinstance(statement, ast.Try):
            yield from _top_statements(statement.body)
            for handler in statement.handlers:
                yield from _top_statements(handler.body)
            yield from _top_statements(statement.orelse)
            yield from _top_statements(statement.finalbody)
        elif isinstance(statement, ast.With):
            yield from _top_statements(statement.body)
        else:
            yield statement


def _statement_names(statement: ast.stmt) -> tuple[str, ...]:
    """The names a module-level statement binds (def, class, assignment, type alias)."""
    if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        return (statement.name,)
    if isinstance(statement, ast.Assign):
        return tuple(name for target in statement.targets for name in _target_names(target))
    if isinstance(statement, (ast.AnnAssign, ast.AugAssign)):
        return _target_names(statement.target)
    # ``type X = ...`` (ast.TypeAlias) comes with Python 3.12; 3.11 has no such statement to read.
    if (
        sys.version_info >= (3, 12)
        and isinstance(statement, ast.TypeAlias)
        and isinstance(statement.name, ast.Name)
    ):
        return (statement.name.id,)
    return ()


def _target_names(target: ast.expr) -> tuple[str, ...]:
    """The names an assignment target binds (a name, or a tuple or list of them)."""
    if isinstance(target, ast.Name):
        return (target.id,)
    if isinstance(target, (ast.Tuple, ast.List)):
        return tuple(name for element in target.elts for name in _target_names(element))
    return ()


def _binds(statement: ast.stmt, name: str) -> bool:
    """Whether a module-level statement binds ``name``."""
    return name in _statement_names(statement)


def _absolute_module(module_name: str, file: str, statement: ast.ImportFrom) -> str:
    """The module a (possibly relative) ``from ... import`` reads from."""
    if statement.level == 0:
        return statement.module or ""
    package_parts = module_name.split(".")
    if not Path(file).name.startswith("__init__."):
        package_parts = package_parts[:-1]
    base = package_parts[: len(package_parts) - (statement.level - 1)]
    return ".".join([*base, statement.module] if statement.module else base)


def _place_text(place: Place) -> str:
    """A repo-relative ``path:line`` for the table, or the module name for code outside the repo."""
    if place.file is None:
        return place.module
    path = _resolved(place.file)
    if path.suffix in _EXTENSION_SUFFIXES:
        return f"{place.module}(native)"
    if path.is_relative_to(ROOT) and not path.is_relative_to(ROOT / ".venv"):
        relative = path.relative_to(ROOT).as_posix()
        return f"{relative}:{place.line}" if place.line is not None else relative
    return place.module


@functools.cache
def _resolved(file: str) -> Path:
    """A source file's resolved path, resolved once per child (the names of one module share its file)."""
    return Path(file).resolve()


def _code_place(target: object) -> Place | None:
    """Where a function or class is defined (``None`` for a value that is neither)."""
    if isinstance(target, types.FunctionType):
        return Place(target.__module__, target.__code__.co_filename, target.__code__.co_firstlineno)
    if isinstance(target, type):
        line = _static(target, "__firstlineno__")
        return Place(
            target.__module__,
            _module_file(target.__module__),
            line if isinstance(line, int) else _class_line(target),
        )
    return None


def _class_line(cls: type) -> int | None:
    """Where a class's definition starts, read from its module's source.

    ``__firstlineno__`` comes with Python 3.13; before it, ``inspect`` finds the ``class`` statement by
    its qualified name in the source (``None`` when there is no source, as for a native class).
    """
    try:
        return inspect.getsourcelines(cls)[1]
    except (OSError, TypeError):
        return None


# --- one package, in the child process ---


def _install_hy() -> None:
    """Let ``.hy`` modules be imported (Hy's import hook)."""
    if importlib.util.find_spec("hy") is not None:
        importlib.import_module("hy")


def _put_roots_on_path(layout: PackageLayout) -> None:
    """Import a package from its source in the checkout, the code the inventory lists.

    A built copy installed in the venv (a non-editable install, as in CI's fresh venv) would put the
    venv's copy in the rows' ``defined_at`` and list the installed version instead of the checkout.
    A maturin package needs its built native module, so its source dir is never put first: it goes
    last, where an installed build wins and a pure-Python front end that loads its native module
    only on use (doeff-effect-analyzer — not installed in the dev env) is read from the checkout
    instead of its text (read as text, its effects and handler were
    unclassified).
    """
    places = [str(root.path.parent) for root in layout.roots]
    if layout.maturin:
        sys.path.extend(place for place in places if place not in sys.path)
        return
    sys.path[:0] = places


@dataclass(frozen=True)
class _LazyFailure:
    """A name a module-level ``__getattr__`` could not make: the error, to report in the row."""

    error: str


def _module_value(module: types.ModuleType, name: str) -> object:
    """A module's value for a name, made on demand when the module has a ``__getattr__``.

    ``_MISSING`` when the module has neither the name nor a ``__getattr__``; a ``_LazyFailure`` when
    its ``__getattr__`` fails for the name.
    """
    if name in module.__dict__:
        return module.__dict__[name]
    if "__getattr__" not in module.__dict__:
        return _MISSING
    try:
        with contextlib.redirect_stdout(sys.stderr):
            return getattr(module, name)
    except Exception as error:  # the failure is written into the row, not dropped
        return _LazyFailure(f"{type(error).__name__}: {error}".splitlines()[0][:300])


def _lazy_names(module: types.ModuleType) -> list[str]:
    """The names a module with a module-level ``__getattr__`` makes on demand.

    Read from its ``__dir__`` and from the ``from ... import`` statements of its source (the
    ``if TYPE_CHECKING:`` block that shows type checkers the lazy names included).
    """
    if "__getattr__" not in module.__dict__:
        return []
    listed = dir(module)  # runs the module's own __dir__ when it has one
    file = _module_file(module.__name__)
    tree = _source_tree(file) if file is not None and file.endswith(".py") else None
    imported = [
        alias.asname or alias.name
        for statement in (_top_statements(tree.body) if tree is not None else ())
        if isinstance(statement, ast.ImportFrom)
        for alias in statement.names
        if alias.name != "*"
    ]
    return sorted({*listed, *imported} - set(module.__dict__))


class _ExportedNames(NamedTuple):
    """The names a module exports, and how they were read."""

    names: list[str]
    read: ModuleReadWay


def _exported_names(module: types.ModuleType, sources: _Sources) -> _ExportedNames:
    """The names a module exports, and how they were read (``__all__`` or the package's own names)."""
    declared = module.__dict__.get("__all__")
    if isinstance(declared, (list, tuple)):
        return _ExportedNames([str(name) for name in cast(Sequence[object], declared)], "__all__")
    candidates = [*module.__dict__, *_lazy_names(module)]
    names = sorted(
        name
        for name in candidates
        if not name.startswith("_") and _is_own_name(module, name, sources)
    )
    return _ExportedNames(names, "own")


def _is_own_name(module: types.ModuleType, name: str, sources: _Sources) -> bool:
    """Whether a module name counts as the package's own export (a failed lazy name counts, to be reported)."""
    value = _module_value(module, name)
    if isinstance(value, _LazyFailure):
        return True
    if value is _MISSING or isinstance(value, types.ModuleType):
        return False
    return _defined_in_package(value, module.__name__, name, sources)


def _defined_in_package(value: object, module_name: str, name: str, sources: _Sources) -> bool:
    """Whether a module's name is the package's own (not imported from another package)."""
    target = _definition(value)
    if isinstance(target, (type, types.FunctionType)):
        return sources.is_own_module(target.__module__)
    if isinstance(value, (typing.TypeVar, *_TYPE_ALIAS_TYPES)):
        return sources.is_own_module(value.__module__)
    return sources.is_own_module(sources.origin(module_name, name).module)


def _location(value: object, module_name: str, name: str, sources: _Sources) -> str:
    """Where an exported value is defined, for the table's column."""
    place = _code_place(_definition(value))
    if place is None:
        return _place_text(sources.origin(module_name, name))
    if place.module == "builtins":
        # A native class that names no module (pyo3 without ``module=``): the module showing it.
        return f"{module_name}(native)"
    return _place_text(place)


def _macro_exports(
    module: types.ModuleType, sources: _Sources
) -> list[tuple[str, Callable[..., object]]]:
    """A Hy module's public macros: ``_hy_export_macros`` when it exports them, else its own macros.

    The names of Hy's tables come from ``doeff_hy_bytecode_guard._records``, their one home.
    """
    if importlib.util.find_spec("doeff_hy_bytecode_guard") is None:
        return []
    records = importlib.import_module("doeff_hy_bytecode_guard._records")
    macros = module.__dict__.get(records.MACRO_TABLE)
    if not isinstance(macros, dict):
        return []
    table = cast(
        dict[str, Callable[..., object]], macros
    )  # Hy's macro table: mangled name -> macro
    exported = module.__dict__.get(records.EXPORT_NAMES)
    if isinstance(exported, (list, tuple, set, frozenset)):
        names = [str(name) for name in cast(Sequence[object], exported)]
        return [(name, table[name]) for name in names if name in table]
    return [
        (name, macro)
        for name, macro in sorted(table.items())
        if not name.startswith("_")
        and isinstance(macro, types.FunctionType)
        and macro.__module__ == module.__name__
        and sources.is_own_module(macro.__module__)
    ]


def _display_name(name: str) -> str:
    """A Hy-mangled name as written in Hy (``hyx_XlessHthan_signX_`` -> ``<-``)."""
    if not name.startswith("hyx_") or importlib.util.find_spec("hy") is None:
        return name
    return str(importlib.import_module("hy").unmangle(name))


def _fallback_names(path: Path) -> list[str]:
    """The names a module that cannot be imported seems to define, read from its text."""
    text = _source_text(str(path))
    if text is None:
        return []
    if path.suffix == ".hy":
        return sorted(
            {name for name in _HY_TOP_DEFINITION.findall(text) if not name.startswith("_")}
        )
    tree = _source_tree(str(path)) if path.suffix in (".py", ".pyi") else None
    if tree is None:
        return []
    names = {
        name for statement in _top_statements(tree.body) for name in _statement_names(statement)
    }
    return sorted(name for name in names if not name.startswith("_"))


def _entry_location(target: str) -> str:
    """Where a ``module:attr`` console script or entry point target is defined."""
    module_name, _, attribute = target.partition(":")
    try:
        module = importlib.import_module(module_name)
    except Exception as error:  # the failure is written into the row, not dropped
        return f"{module_name} (cannot import: {type(error).__name__})"
    if not attribute:
        return _place_text(Place(module_name, _module_file(module_name)))
    value = functools.reduce(_static, attribute.split("."), cast(object, module))
    return _place_text(_code_place(_definition(value)) or Place(module_name))


def _name_row(
    module: types.ModuleType, door: str, name: str, classifier: _Classifier, sources: _Sources
) -> ExportRow:
    """The row of one name a module exports: its verdict and where it is defined.

    ``door`` is the import name the user reads the module by, which shows the name. It is the
    module's own ``__name__`` unless the module puts another in ``sys.modules`` under its name.
    """
    value = _module_value(module, name)
    if value is _MISSING:
        verdict = Verdict(
            "unclassified", "name only", "listed in __all__ or in the moved-submodule shim's names but absent from the module"
        )
        defined_at = module.__name__
    elif isinstance(value, _LazyFailure):
        verdict = Verdict("unclassified", "name only", f"__getattr__ cannot build the name: {value.error}")
        defined_at = module.__name__
    else:
        try:
            verdict = classifier.classify(value, name)
            defined_at = _location(value, module.__name__, name, sources)
        except Exception as error:  # the failure is written into the row, not dropped
            verdict = Verdict(
                "unclassified", "value", f"{type(error).__name__} while deciding the kind: {error}"
            )
            defined_at = module.__name__
    row = ExportRow(
        module=door,
        name=name,
        kind=verdict.kind,
        form=verdict.form,
        defined_at=defined_at,
        reason=verdict.reason,
    )
    if verdict.returns is not None:
        row["returns"] = verdict.returns
    return row


def _macro_row(
    module: types.ModuleType, door: str, name: str, macro: Callable[..., object]
) -> ExportRow:
    """The row of one public Hy macro (``door`` as in ``_name_row``)."""
    return ExportRow(
        module=door,
        name=_display_name(name),
        kind="other",
        form=MACRO_FORM,
        defined_at=_place_text(_code_place(macro) or Place(module.__name__)),
        reason="a Hy macro (a writing aid)",
    )


@dataclass(frozen=True)
class _ModuleResult:
    """One public module as read: how it was read, and the rows of its names."""

    read: ModuleRead
    rows: tuple[ExportRow, ...]


def _read_module(
    module_name: str,
    path: Path,
    classifier: _Classifier,
    sources: _Sources,
    pinned: tuple[str, ...] | None = None,
) -> _ModuleResult:
    """Import one public module and type its names; a module that cannot be imported is read as text.

    A moved-submodule shim that cannot be imported (the module it moved to fails) is read from the
    moved module's text: the shim's own text defines nothing. ``pinned`` is the names a shim pins for
    the module (``shim_pins``): the module shows those names only, like an ``__all__``.
    """
    try:
        with contextlib.redirect_stdout(sys.stderr):
            module = importlib.import_module(module_name)
    except (
        Exception,
        SystemExit,
    ) as error:  # the failure is written into the inventory, not dropped
        message = f"{type(error).__name__}: {error}".splitlines()[0][:300]
        path = _shim_source(module_name, path)
        location = _place_text(Place(module_name, str(path)))
        return _ModuleResult(
            ModuleRead(name=module_name, read="text", error=message),
            tuple(
                ExportRow(
                    module=module_name,
                    name=name,
                    kind="unclassified",
                    form="name of a module that cannot be imported",
                    defined_at=location,
                    reason=message,
                )
                for name in (_fallback_names(path) if pinned is None else pinned)
            ),
        )
    names, read = _exported_names(module, sources)
    macros = _macro_exports(module, sources)
    if pinned is not None:
        shown = set(pinned)
        macros = [(name, macro) for name, macro in macros if _display_name(name) in shown]
        names = [name for name in pinned if name not in {_display_name(n) for n, _m in macros}]
        read = "pinned"
    return _ModuleResult(
        ModuleRead(name=module_name, read=read, error=None),
        (
            *(_name_row(module, module_name, name, classifier, sources) for name in names),
            *(_macro_row(module, module_name, name, macro) for name, macro in macros),
        ),
    )


def _metadata_rows(layout: PackageLayout) -> list[ExportRow]:
    """The rows of what ``pyproject.toml`` installs besides modules: scripts, entry points, executables."""
    cargo = _place_text(Place(layout.dir.name, str(layout.dir / "Cargo.toml")))
    return [
        *(
            ExportRow(
                module="(console script)",
                name=script,
                kind="other",
                form=CONSOLE_SCRIPT,
                defined_at=_entry_location(target),
                reason=f"command entry point {target}",
            )
            for script, target in sorted(layout.scripts.items())
        ),
        *(
            ExportRow(
                module="(entry point)",
                name=f"{group}:{entry}",
                kind="other",
                form=f"entry point({group})",
                defined_at=_entry_location(target),
                reason=f"entry point {target}",
            )
            for group, entries in sorted(layout.entry_points.items())
            for entry, target in sorted(entries.items())
        ),
        *(
            ExportRow(
                module="(executable file)",
                name=binary,
                kind="other",
                form=RUST_EXECUTABLE,
                defined_at=cargo,
                reason="an executable placed by the maturin bin",
            )
            for binary in layout.rust_bins
        ),
    ]


def submodule_rows(layout: PackageLayout) -> list[ExportRow]:
    """One row per public submodule (a public module that is not an import root — R5's outliers).

    Read from the files only: a submodule that cannot be imported is still a module a user reaches.
    """
    roots = {root.name for root in layout.roots}
    return [
        ExportRow(
            module=SUBMODULE,
            name=name,
            kind="other",
            form="public submodule",
            defined_at=_place_text(Place(name, str(path))),
            reason="a submodule with no part of its path starting with _ (names are shown from the import root, and submodules are hidden with _)",
        )
        for name, path in public_modules(layout)
        if name not in roots
    ]


def _own_annotations(obj: object) -> dict[str, object]:
    """The annotations a class or function writes itself, without evaluating them (a name not bound stays a reference).

    Python 3.14 keeps them in ``__annotate__`` (``annotationlib``); before, in ``__annotations__``.
    """
    try:
        import annotationlib
    except ImportError:
        return dict(cast(dict[str, object], vars(obj).get("__annotations__", {})))
    try:
        return dict(annotationlib.get_annotations(obj, format=annotationlib.Format.FORWARDREF))
    except Exception:  # an annotation whose names fail to resolve is read as no annotation
        return {}


def _class_fields(cls: type) -> list[tuple[str, object]]:
    """A class's fields and their types as written: a dataclass's fields, otherwise its annotations and the
    parameters of the ``__init__`` it defines in Python (bases first — an effect class written with ``__init__``).
    A Protocol's properties are fields too, typed by their return annotation (a field a value only has to be
    readable by — a frozen dataclass's field meets it).

    ``ClassVar`` annotations (``__doeff_answer__`` — the effect's answer type) are not fields.
    """
    if dataclasses.is_dataclass(cls):
        fields = [(field.name, field.type) for field in dataclasses.fields(cls)]
        written_init = vars(cls).get("__init__")
        if getattr(cls, "__dataclass_params__", None) is None or cls.__dataclass_params__.init:
            return fields
        # A dataclass(init=False) builds its fields from the parameters of the __init__ it writes (doeff-validation's
        # Check takes Perform marks as arguments): those parameters are read too.
        named = {name for name, _ in fields}
        return fields + [
            (name, annotation)
            for name, annotation in (
                _own_annotations(written_init).items()
                if isinstance(written_init, types.FunctionType)
                else ()
            )
            if name != "return" and name not in named
        ]
    written = {
        name: annotation
        for base in reversed(cls.__mro__)
        for source in (base, base.__dict__.get("__init__"))
        if isinstance(source, (type, types.FunctionType))
        for name, annotation in _own_annotations(source).items()
        if name != "return"
    } | {
        name: returned
        for base in reversed(cls.__mro__)
        if getattr(base, "_is_protocol", False)
        for name, member in vars(base).items()
        if isinstance(member, property)
        and isinstance(member.fget, types.FunctionType)
        and (returned := _function_annotations(member.fget).get("return", _MISSING)) is not _MISSING
    }
    return [
        (name, annotation)
        for name, annotation in written.items()
        if not (
            typing.get_origin(annotation) is typing.ClassVar
            or (isinstance(annotation, str) and re.match(r"(typing\.)?ClassVar\b", annotation))
        )
    ]


def _resolved_name(expression: ast.expr, namespace: dict[str, object]) -> object:
    """The value a dotted name in an annotation text names in the namespace (``_MISSING`` when it names none)."""
    if isinstance(expression, ast.Name):
        if expression.id in namespace:
            return namespace[expression.id]
        return getattr(builtins, expression.id, _MISSING)
    if isinstance(expression, ast.Attribute):
        owner = _resolved_name(expression.value, namespace)
        return _MISSING if owner is _MISSING else getattr(owner, expression.attr, _MISSING)
    return _MISSING


def _expression_types(node: ast.expr, namespace: dict[str, object]) -> Iterator[object]:
    """The values the names in one node of an annotation text name (a forward reference inside it is read too)."""
    named = _resolved_name(node, namespace)
    if named is not _MISSING:
        yield from _annotation_types(named, namespace)
    elif isinstance(node, ast.Constant) and isinstance(node.value, str):
        yield from _text_types(node.value, namespace)
    elif not (
        isinstance(node, ast.Subscript) and _resolved_name(node.value, namespace) is typing.Literal
    ):
        for child in ast.iter_child_nodes(node):  # Literal's arguments are values, not types
            if isinstance(child, ast.expr):
                yield from _expression_types(child, namespace)


def _text_types(text: str, namespace: dict[str, object]) -> Iterator[object]:
    """The values the names in an annotation text name (one the module's globals cannot evaluate as a whole)."""
    try:
        tree = ast.parse(text.strip(), mode="eval")
    except SyntaxError:
        return
    yield from _expression_types(tree.body, namespace)


def _annotation_types(annotation: object, namespace: dict[str, object]) -> Iterator[object]:
    """The classes and named type aliases an annotation is made of, its type arguments included."""
    if isinstance(annotation, str):
        yield from _text_types(annotation, namespace)
    elif isinstance(annotation, typing.ForwardRef):
        yield from _text_types(annotation.__forward_arg__, namespace)
    elif isinstance(annotation, type) and typing.get_origin(annotation) is None:
        yield annotation
    elif isinstance(annotation, _TYPE_ALIAS_TYPES):
        yield annotation
        yield from _annotation_types(cast(typing.TypeAliasType, annotation).__value__, namespace)
    elif isinstance(annotation, list):
        # The parameters of Callable[[A, B], R]: read them as the text form of the annotation reads them.
        for parameter in annotation:
            yield from _annotation_types(parameter, namespace)
    elif _is_type_like(annotation):
        yield annotation  # a module-level alias (Mode = Literal[...]) is shown by its value
        origin = typing.get_origin(annotation)
        if origin is not typing.Literal:
            if origin is not None:
                yield from _annotation_types(origin, namespace)
            for argument in typing.get_args(annotation):
                yield from _annotation_types(argument, namespace)


@dataclass(frozen=True)
class _FieldType:
    """One type a field is written with, and where: ``<class>.<field>``."""

    found: object
    place: str


def _field_types(cls: type, label: str) -> Iterator[_FieldType]:
    """Each type a class's fields are written with (``label`` names the class in the places)."""
    owner = sys.modules.get(cls.__module__)
    namespace = {**(owner.__dict__ if owner is not None else {}), **vars(cls)}
    for field, annotation in _class_fields(cls):
        for found in _annotation_types(annotation, namespace):
            yield _FieldType(found, f"{label}.{field}")


def _reached_field_types(
    classes: Sequence[tuple[type, str]], roots: tuple[str, ...], seen: frozenset[int]
) -> tuple[_FieldType, ...]:
    """The field types of the classes, followed through the fields of the classes the package defines (each once)."""
    if not classes:
        return ()
    found = tuple(field_type for cls, label in classes for field_type in _field_types(cls, label))
    own = {
        id(each.found): (cast(type, each.found), cast(type, each.found).__name__)
        for each in found
        if isinstance(each.found, type)
        and each.found.__module__.split(".", 1)[0] in roots
        and id(each.found) not in seen
    }
    return found + _reached_field_types(list(own.values()), roots, seen | own.keys())


def _helper_parameter_types(helper: object, label: str) -> Iterator[_FieldType]:
    """Each type a program helper's parameters are written with, at ``<helper>(<parameter>)`` (ADR-DOE-API-001 R19).

    The function read is the one the helper wraps (``@do`` keeps it at ``__wrapped__`` or ``func``).
    """
    function = helper
    while not isinstance(function, types.FunctionType):
        inner = getattr(function, "__wrapped__", None) or getattr(function, "func", None)
        if inner is None or inner is function:
            return
        function = inner
    owner = sys.modules.get(function.__module__)
    namespace = dict(owner.__dict__) if owner is not None else {}
    for parameter, annotation in _function_annotations(function).items():
        if parameter != "return":
            for found in _annotation_types(annotation, namespace):
                yield _FieldType(found, f"{label}({parameter})")


def value_types(exports: Sequence[ExportRow], roots: tuple[str, ...]) -> list[ValueType]:
    """The names a package shows that its effect classes' fields are typed with (ADR-DOE-API-001 R2 — effect value types).

    The types are read from the field annotations of every effect class the package shows, type arguments
    included (``list[Message]``, ``Mode | None``), and followed through the fields of the value types the
    package defines itself (an ``AgentConfig`` field typed ``AgentMode`` makes ``AgentMode`` a value type too).
    The parameters of the package's program helpers are read the same way (R19 — doeff-validation's ``validate``
    takes ``Check`` items): a type only they reach lists those helpers in ``helpers``.
    A name the package shows is a value type when its value is one of those types (the same object).
    Run in the child process, after the package's modules are imported.
    """
    values = {
        (row["module"], row["name"]): _module_value(sys.modules[row["module"]], row["name"])
        for row in exports
        if row["module"] in sys.modules
    }
    effects = {
        id(value): (value, row["name"])
        for row in exports
        if row["kind"] == "effect"
        and isinstance(value := values.get((row["module"], row["name"]), _MISSING), type)
    }
    reached = _reached_field_types(
        sorted(effects.values(), key=lambda pair: pair[1]), roots, frozenset(effects)
    )
    by_effects = {id(each.found) for each in reached}
    by_helper: dict[int, set[tuple[str, str]]] = collections.defaultdict(set)
    for row in exports:
        helper = values.get((row["module"], row["name"]), _MISSING)
        if row["form"] != PROGRAM_HELPER or helper is _MISSING:
            continue
        taken = tuple(_helper_parameter_types(helper, row["name"]))
        own = _own_classes(taken, roots)
        found = taken + _reached_field_types(
            sorted(((cls, cls.__name__) for cls in own.values()), key=lambda pair: pair[1]),
            roots,
            frozenset(own),
        )
        reached += found
        for each in found:
            by_helper[id(each.found)].add((row["module"], row["name"]))
    places = {
        key: sorted({each.place for each in group})
        for key, group in itertools.groupby(
            sorted(reached, key=lambda each: id(each.found)), key=lambda each: id(each.found)
        )
    }
    return [
        ValueType(
            module=row["module"],
            name=row["name"],
            fields=places[key],
            helpers=[] if key in by_effects else [list(pair) for pair in sorted(by_helper[key])],
        )
        for row in exports
        if row["kind"] in ("other", "unclassified")
        and (key := id(values.get((row["module"], row["name"]), _MISSING))) in places
    ]


def _subclasses(cls: type) -> Iterator[type]:
    """Every class made so far that inherits ``cls``: the effect classes a package defines, the cases of an answer class."""
    for sub in type.__subclasses__(cls):
        yield sub
        yield from _subclasses(sub)


def _is_own_class(found: object, roots: tuple[str, ...]) -> bool:
    """Whether a type read from an annotation is a class the package defines (one whose fields are followed)."""
    return isinstance(found, type) and found.__module__.split(".", 1)[0] in roots


def _own_classes(
    found: Iterable[_FieldType], roots: tuple[str, ...], seen: frozenset[int] = frozenset()
) -> dict[int, type]:
    """The classes the package defines among the types read, not seen yet (by id, each once) — the next to follow."""
    return {
        id(cls): cls
        for each in found
        if isinstance(cls := each.found, type) and _is_own_class(cls, roots) and id(cls) not in seen
    }


def _declared_answer(effect: type) -> Iterator[_FieldType]:
    """The types an effect class declares its answer with, so the answer types can be told from other classes.

    The answer is the ``T`` of ``EffectBase[T]`` (followed through generic parents) or ``defeffect``'s ``:answer``
    (``__doeff_answer__``). An effect that declares neither (its answer only in its docstring) yields none.

    A wait whose answer is whichever event types its caller names (doeff-events' ``WaitForEvent``) has no one ``T``:
    it declares the events its package defines for the bus in its own ``__doeff_bus_events__`` (not inherited), read
    as its answers at ``bus event of <effect>`` (ADR-DOE-API-001 R2).
    """
    from doeff_vm._effect_types import effect_result_type

    owner = sys.modules.get(effect.__module__)
    namespace = {**(owner.__dict__ if owner is not None else {}), **vars(effect)}
    declared = (effect_result_type(effect), getattr(effect, "__doeff_answer__", typing.Any))
    for annotation in declared:
        if annotation is not typing.Any:
            yield from (
                _FieldType(found, effect.__name__)
                for found in _annotation_types(annotation, namespace)
            )
    for event in vars(effect).get(BUS_EVENTS_ATTRIBUTE, ()):
        yield from (
            _FieldType(found, f"bus event of {effect.__name__}")
            for found in _annotation_types(event, namespace)
        )


def _read_out_of_answers(
    classes: Sequence[type], roots: tuple[str, ...], seen: frozenset[int]
) -> tuple[_FieldType, ...]:
    """The types a caller reads out of the answer classes: their fields and the package's subclasses of them
    (the cases a caller matches), followed through the classes the package defines (each once)."""
    if not classes:
        return ()
    found = (
        *(field_type for cls in classes for field_type in _field_types(cls, cls.__name__)),
        *(
            _FieldType(sub, f"child of {cls.__name__}")
            for cls in classes
            for sub in _subclasses(cls)
            if _is_own_class(sub, roots)
        ),
    )
    own = _own_classes(found, roots, seen)
    return found + _read_out_of_answers(list(own.values()), roots, seen | own.keys())


def _alias_classes(value: object) -> list[type]:
    """The classes a type alias names (``Row | Missing`` → Row, Missing); none for a value that is not a type alias."""
    if isinstance(value, type) or not _is_type_like(value):
        return []
    return [
        found
        for found in _annotation_types(value, {})
        if isinstance(found, type) and typing.get_origin(found) is None
    ]


def answer_types(
    exports: Sequence[ExportRow], roots: tuple[str, ...], effect_base: type
) -> list[AnswerType]:
    """The names a package shows that a caller reads out of its effects' answers (ADR-DOE-API-001 R2 — effect answer types).

    The types are read from the declared answer of every effect class the package defines (shown, or made by
    a function it shows), and followed through the fields and the subclasses of the answer classes the
    package defines itself. A name the package shows is an answer type when its value is one of those types
    (the same object), or a type alias whose classes are all answer types (``ReadRowAnswer = Row | Missing``
    when the effect writes the union out). Run in the child process, after the package's modules are imported.
    """
    effects = [cls for cls in dict.fromkeys(_subclasses(effect_base)) if _is_own_class(cls, roots)]
    declared = tuple(each for effect in effects for each in _declared_answer(effect))
    answers = _own_classes(declared, roots)
    reached = declared + _read_out_of_answers(list(answers.values()), roots, frozenset(answers))
    places = {
        key: sorted({each.place for each in group})
        for key, group in itertools.groupby(
            sorted(reached, key=lambda each: id(each.found)), key=lambda each: id(each.found)
        )
    }
    values = {
        (row["module"], row["name"]): _module_value(sys.modules[row["module"]], row["name"])
        for row in exports
        if row["module"] in sys.modules and row["kind"] in ("other", "unclassified")
    }
    aliased = {
        key: sorted({place for found in named for place in places[id(found)]})
        for key, value in values.items()
        if id(value) not in places
        and (named := _alias_classes(value))
        and all(id(found) in places for found in named)
    }
    return [
        AnswerType(
            module=module, name=name, answers=places.get(id(value)) or aliased[(module, name)]
        )
        for (module, name), value in values.items()
        if id(value) in places or (module, name) in aliased
    ]


def _function_annotations(function: types.FunctionType) -> dict[str, object]:
    """A function's annotations as written (its parameters' and ``return``), without evaluating them.

    Python 3.14 keeps them in ``__annotate__`` (``_own_annotations``); before, the function's ``__annotations__``
    holds them as written (text under ``from __future__ import annotations``).
    """
    return (
        _own_annotations(function)
        if sys.version_info >= (3, 14)
        else dict(function.__annotations__)
    )


def _parameter_annotations(function: types.FunctionType) -> dict[str, object]:
    """A function's parameter annotations as written, so a handler's settings can be read without calling it."""
    return {
        name: annotation
        for name, annotation in _function_annotations(function).items()
        if name != "return"
    }


def _parameter_types(value: object, label: str) -> Iterator[_FieldType]:
    """Each type a handler's or factory's parameters are written with (a handler class: its ``__init__``'s), so the
    types a handler is built with can be told from other classes (``label`` names the handler in the places)."""
    target = _definition(value)
    if isinstance(target, type):
        target = _static(target, "__init__")
    if not isinstance(target, types.FunctionType):
        return
    for parameter, annotation in _parameter_annotations(target).items():
        for found in _annotation_types(annotation, target.__globals__):
            yield _FieldType(found, f"{label}({parameter})")


def setting_types(exports: Sequence[ExportRow], roots: tuple[str, ...]) -> list[SettingType]:
    """The names a package shows that its handlers are built with (ADR-DOE-API-001 R2 — handler setting types).

    The types are read from the parameter annotations of every handler, handler class and factory the package
    shows (the rows of kind handler), type arguments included (``Sequence[ScriptedCommand]``, ``Mode | None``),
    and followed through the fields of the setting classes the package defines itself (a ``PingSettings``
    parameter whose field is typed ``PingLevel`` makes ``PingLevel`` a setting type too). A name the package
    shows is a setting type when its value is one of those types (the same object). Run in the child process,
    after the package's modules are imported.
    """
    values = {
        (row["module"], row["name"]): _module_value(sys.modules[row["module"]], row["name"])
        for row in exports
        if row["module"] in sys.modules
    }
    taken = tuple(
        found
        for row in exports
        if row["kind"] == "handler"
        for found in _parameter_types(
            values.get((row["module"], row["name"]), _MISSING), row["name"]
        )
    )
    own = _own_classes(taken, roots)
    reached = taken + _reached_field_types(
        sorted(((cls, cls.__name__) for cls in own.values()), key=lambda pair: pair[1]),
        roots,
        frozenset(own),
    )
    places = {
        key: sorted({each.place for each in group})
        for key, group in itertools.groupby(
            sorted(reached, key=lambda each: id(each.found)), key=lambda each: id(each.found)
        )
    }
    return [
        SettingType(module=row["module"], name=row["name"], parameters=places[id(value)])
        for row in exports
        if row["kind"] in ("other", "unclassified")
        and id(value := values.get((row["module"], row["name"]), _MISSING)) in places
    ]


def probe_package(package_dir: Path) -> PackageInventory:
    """Import one package's public modules and type every exported name (run in a child process)."""
    layout = read_layout(package_dir)
    _put_roots_on_path(layout)
    _install_hy()
    classifier = _Classifier()
    sources = _Sources(tuple(root.name for root in layout.roots))
    pins = pinned_names(layout)
    results = [
        _read_module(name, path, classifier, sources, pins.get(name))
        for name, path in public_modules(layout)
    ]
    rows = [row for result in results for row in result.rows]
    roots = tuple(root.name for root in layout.roots)
    return PackageInventory(
        dir=package_dir.name,
        distribution=layout.distribution,
        import_roots=[root.name for root in layout.roots],
        notes=list(layout.notes),
        modules=[result.read for result in results],
        exports=[*rows, *submodule_rows(layout), *_metadata_rows(layout)],
        value_types=value_types(rows, roots),
        answer_types=answer_types(rows, roots, classifier.effect_base),
        settings=setting_types(rows, roots),
        error=None,
    )


# --- the whole repo (parent process) ---


def _run_probe(package_dir: Path, timeout: float) -> PackageInventory:
    """Probe one package in a child process (its own imports, its own failures)."""
    with tempfile.TemporaryDirectory(prefix="public-api-") as scratch:
        out = Path(scratch) / "probe.json"
        command = [
            sys.executable,
            "-P",
            str(Path(__file__).resolve()),
            "--probe",
            str(package_dir),
            "--probe-out",
            str(out),
        ]
        try:
            finished = subprocess.run(
                command, capture_output=True, text=True, timeout=timeout, check=False
            )
        except subprocess.TimeoutExpired:
            return _failed(package_dir, f"did not finish reading within {timeout:.0f} seconds")
        if finished.returncode != 0 or not out.is_file():
            tail = " / ".join(finished.stderr.strip().splitlines()[-5:])
            return _failed(
                package_dir, f"the reading child exited with code {finished.returncode}: {tail}"
            )
        return cast(
            PackageInventory, json.loads(out.read_text(encoding="utf-8"))
        )  # written by probe_package


def _failed(package_dir: Path, message: str) -> PackageInventory:
    """The entry of a package whose child process failed: its layout, no names, and the failure."""
    layout = read_layout(package_dir)
    return PackageInventory(
        dir=package_dir.name,
        distribution=layout.distribution,
        import_roots=[root.name for root in layout.roots],
        notes=list(layout.notes),
        modules=[],
        exports=[],
        value_types=[],
        answer_types=[],
        settings=[],
        error=message,
    )


def inventory(
    repo: Path = ROOT,
    packages: Sequence[str] | None = None,
    jobs: int = 4,
    timeout: float = _DEFAULT_TIMEOUT_SECONDS,
) -> list[PackageInventory]:
    """The public API of every package dir (or of the named ones), one entry per dir, sorted by name."""
    dirs = package_dirs(repo)
    if packages is not None:
        unknown = set(packages) - {path.name for path in dirs}
        if unknown:
            raise SystemExit(
                f"not a package of the inventory (absent under packages/ or a part inside doeff): {', '.join(sorted(unknown))}"
            )
        dirs = [path for path in dirs if path.name in packages]
    with ThreadPoolExecutor(max_workers=max(1, jobs)) as pool:
        return list(pool.map(lambda path: _run_probe(path, timeout), dirs))


class _MergeKey(NamedTuple):
    """What makes two rows the same name (ordered as a tuple, to sort rows by it)."""

    name: str
    defined_at: str
    kind: Kind


def _merge_key(row: ExportRow) -> _MergeKey:
    """What makes two rows the same name: its name, its definition and its kind."""
    return _MergeKey(row["name"], row["defined_at"], row["kind"])


def merged_exports(package: PackageInventory) -> list[MergedRow]:
    """A package's names, one row per name and definition (in first-shown order), with every module showing it."""
    indexed = sorted(enumerate(package["exports"]), key=lambda item: (_merge_key(item[1]), item[0]))
    groups = [
        list(group)
        for _key, group in itertools.groupby(indexed, key=lambda item: _merge_key(item[1]))
    ]
    return [
        MergedRow(**group[0][1], modules=[row["module"] for _index, row in group])
        for group in sorted(groups, key=lambda group: group[0][0])
    ]


def counts(package: PackageInventory) -> dict[Kind, int]:
    """How many distinct names of each kind a package shows (a name re-exported twice counts once)."""
    found = collections.Counter(row["kind"] for row in merged_exports(package))
    return {kind: found[kind] for kind in KINDS}


# --- the markdown page (discussion-page skill, scene "page") ---


def _cell(text: str) -> str:
    """Text made safe for one markdown table cell."""
    return text.replace("|", "\\|").replace("\n", " ")


def _counts_text(found: dict[Kind, int]) -> str:
    """A package's counts in one phrase, for the page and the run's log."""
    return (
        f"{sum(found.values())} public names (effect {found['effect']}, handler {found['handler']}, "
        f"other {found['other']}, unclassified {found['unclassified']})"
    )


def _package_notes(package: PackageInventory) -> list[str]:
    """What the reader should know about a package before its table (layout notes, failures)."""
    failure = [f"could not be read: {package['error']}"] if package["error"] is not None else []
    modules = [
        f"cannot import `{module['name']}`: {module['error']}"
        for module in package["modules"]
        if module["error"] is not None
    ]
    return [*package["notes"], *failure, *modules]


def _package_section(package: PackageInventory, found: dict[Kind, int]) -> list[str]:
    """One package's section of the page: a summary line, its notes and its table of names."""
    roots = ", ".join(f"`{root}`" for root in package["import_roots"]) or "none"
    notes = _package_notes(package)
    rows = merged_exports(package)
    head = [
        "",
        f"## {package['dir']}",
        "",
        f"import roots: {roots}; {_counts_text(found)}.",
        *([""] if notes else []),
        *(f"- {_cell(note)}" for note in notes),
    ]
    if not rows:
        return [*head, "", "Note: there are no public names."]
    table = [
        f"| `{_cell(row['name'])}` | {KIND_LABELS[row['kind']]} | {_cell(row['form'])} | "
        f"`{_cell(_short_place(row['defined_at'], package['dir']))}` | "
        f"{_cell(_short_modules(row['modules'], package['import_roots']))} | "
        f"{_cell(row['reason']) if row['kind'] != 'other' else ''} |"
        for row in rows
    ]
    return [
        *head,
        "",
        "| name | kind | form | defined at | shown from | reason |",
        "|---|---|---|---|---|---|",
        *table,
    ]


def _short_place(place: str, package_dir: str) -> str:
    """A definition place without the package's own ``packages/<dir>/`` (and ``src/`` / ``python/``) prefix."""
    own = place.removeprefix(f"packages/{package_dir}/")
    return own.removeprefix("src/").removeprefix("python/") if own != place else place


def _short_modules(modules: list[str], roots: list[str]) -> str:
    """The modules showing a name, relative to the package's root (``root`` for the root), at most two named."""
    relative = [
        next(
            (
                "root" if module == root else module.removeprefix(f"{root}.")
                for root in roots
                if module == root or module.startswith(f"{root}.")
            ),
            module,
        )
        for module in modules
    ]
    rest = f" and {len(relative) - 2} more" if len(relative) > 2 else ""
    return ", ".join(relative[:2]) + rest


_METHOD_NOTES = (
    "Modules counted: the import roots are taken from the wheel packages in pyproject (hatch), python-source and module-name (maturin), and the packages found by"
    " setuptools; the roots and every submodule with no part of its path starting with `_` are counted.",
    "Names a module shows: all of `__all__` if there is one. Otherwise, the names not starting with `_` that are defined inside that package"
    " (names and modules merely imported from other packages and the standard library are not counted). Names a module shows lazily through"
    " `__getattr__` also include the names listed by `__dir__` and by import statements (including the `if TYPE_CHECKING:` section).",
    "Hy modules also count macros not starting with `_`. The console scripts and entry points of pyproject, and the Rust executables of the maturin bin,"
    " are counted too.",
    "A submodule with no part of its path starting with `_` is itself counted as one row (shown from `(submodule)`, name = the module's import name,"
    " form 'public submodule', kind other) -- public names are shown only from the import root (ADR-DOE-API-001 R5)."
    " A moved-submodule module whose first line is `# moved-submodule-shim: <old name> -> <new name>` also counts the modules under the package it was moved to"
    " by their old names (the old path stays importable until the moved-submodule module is deleted). The names the old path shows are only the names on the line"
    " `# moved-submodule-shim-names <old name>: <name> ...` under the mark (a fixed list of names written when it was hidden) -- the old path returns"
    " the moved-to `_` module itself, so without the list a helper added to the `_` module would also join the old path's public names.",
    "effect: a class that subclasses EffectBase, a value of EffectBase, a function that makes an effect (its return type subclasses EffectBase, or return"
    " calls an effect class).",
    "handler: a value or class with the handler mark (`_doeff_is_handler_fn`), a function that returns a handler (its return type is ProgramHandler,"
    " a callable that takes a program and returns a program, or a set of handlers; or return builds a handler), and a bare"
    " handler function whose arguments are (effect, k).",
    "other: program functions (@do, defk) and functions whose return type is a program, other functions, classes, exceptions, types, constants, macros,"
    " console scripts and entry points. A function that returns a program gets the form 'program helper' when, inside it (and inside the"
    " same-package functions it reads), it neither installs a handler (does not read WithHandler, handler values, builders or factories) nor answers an effect (does not read Resume,"
    " Pass, Transfer and the like) -- the allowed-names table allows these name by name in the group 'Allowed — program helper' (ADR-DOE-API-001 R18)."
    " A function whose return type does not decide it gets the form 'program decorator' when its source shows a decorator over program functions (it takes a"
    " function and every return names a @do function defined inside it, or it takes settings and returns such a decorator defined inside it) and nothing it"
    " reads installs a handler or answers an effect -- the allowed-names table allows these name by name in the group 'Allowed — program decorator' (R38).",
    "unclassified: functions with no return type or a type that says nothing about the contents (Any, object, Callable, a list of them) that the shape of return does not decide either,"
    " classes whose name ends in Effect or Handler but have no mark (and functions that return them), and names of modules that cannot be imported.",
    "When both the root and a submodule show the same name, they are merged into one row, and the column \"shown from\" lists the modules showing it relative to the import root,"
    " at most two (the root is \"root\"; from the third on, a count). The `packages/<package>/` prefix (and the following `src/` or `python/`) of the definition place"
    " is omitted. The column \"reason\" is the reason the kind was decided; for \"other\" rows the column \"form\" doubles as the reason, so it is left empty. All modules and reasons"
    " are in the `--json` inventory.",
    "Tool: `tools/public_api_inventory.py` (`uv run python tools/public_api_inventory.py --json <file> "
    "--markdown <file>`).",
)


def render_markdown(packages: list[PackageInventory], commit: str) -> str:
    """The inventory as a page for people: the totals table, then one table per package."""
    per_package = [(package, counts(package)) for package in packages]
    total: dict[Kind, int] = {
        kind: sum(found[kind] for _package, found in per_package) for kind in KINDS
    }
    header = [
        "# Inventory of the public API of doeff subpackages",
        "",
        (
            f"The {len(packages)} subpackages under packages/ show {sum(total.values())} public names to users:"
            f" {total['effect']} effect, {total['handler']} handler, {total['other']} other, "
            f"and {total['unclassified']} unclassified."
        ),
        "",
        "## Totals",
        "",
        "| package | public names | effect | handler | other | unclassified | public modules | modules that cannot be imported |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    totals = [
        f"| {package['dir']} | {sum(found.values())} | {found['effect']} | {found['handler']} | "
        f"{found['other']} | {found['unclassified']} | {len(package['modules'])} | "
        f"{sum(1 for module in package['modules'] if module['error'] is not None)} |"
        for package, found in per_package
    ]
    sections = [line for package, found in per_package for line in _package_section(package, found)]
    appendix = ["", "## Appendix: how names are counted", "", *(f"- {note}" for note in _METHOD_NOTES)]
    note = f"Note: the tree at doeff commit {commit} was counted. How kinds are decided is in the appendix."
    return "\n".join([*header, *totals, "", note, *sections, *appendix]) + "\n"


def _git_head(repo: Path) -> str:
    """The commit the inventory was taken at, for the page's note."""
    finished = subprocess.run(
        ["git", "-C", str(repo), "rev-parse", "--short=12", "HEAD"],
        capture_output=True,
        text=True,
        check=False,
    )
    return finished.stdout.strip() or "(unknown)"


def main(argv: Sequence[str] | None = None) -> int:
    """Write the inventory as JSON and markdown, or probe one package (the child process's entry)."""
    parser = argparse.ArgumentParser(description="Build the inventory of the public API of subpackages")
    parser.add_argument(
        "--package", action="append", help="Name of a dir under packages/ (may be repeated; default: all)"
    )
    parser.add_argument("--json", help="File to write the inventory JSON to (- for standard output)")
    parser.add_argument("--markdown", help="File to write the inventory table markdown to")
    parser.add_argument("--jobs", type=int, default=4, help="Number of packages to read at the same time")
    parser.add_argument(
        "--timeout", type=float, default=_DEFAULT_TIMEOUT_SECONDS, help="Upper limit in seconds for reading one package"
    )
    parser.add_argument("--probe", help=argparse.SUPPRESS)
    parser.add_argument("--probe-out", help=argparse.SUPPRESS)
    arguments = parser.parse_args(argv)
    if arguments.probe is not None:
        result = probe_package(Path(arguments.probe).resolve())
        Path(arguments.probe_out).write_text(
            json.dumps(result, ensure_ascii=False), encoding="utf-8"
        )
        return 0
    packages = inventory(ROOT, arguments.package, arguments.jobs, arguments.timeout)
    commit = _git_head(ROOT)
    document = (
        json.dumps({"commit": commit, "packages": packages}, ensure_ascii=False, indent=1) + "\n"
    )
    if arguments.json == "-":
        sys.stdout.write(document)
    elif arguments.json is not None:
        Path(arguments.json).write_text(document, encoding="utf-8")
    if arguments.markdown is not None:
        Path(arguments.markdown).write_text(render_markdown(packages, commit), encoding="utf-8")
    log = "\n".join(
        f"{package['dir']}: {_counts_text(counts(package))}"
        + (f" -- could not be read: {package['error']}" if package["error"] else "")
        for package in packages
    )
    print(log, file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
