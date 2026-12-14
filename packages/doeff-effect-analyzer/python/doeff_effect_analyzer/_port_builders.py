"""The port-record builders table a repo declares in its pyproject.toml.

A composition root builds a record of ports (``HostPorts(turn_desk=partial(turn_desk, sink), …)``) and
the core calls a field of a record it was handed (``ports.turn_desk()`` / ``desk.hand(event)``).  The
record's type lives in the core and the function its field holds in the entry, so neither the type nor
the caller can name it.  The repo names it once, in its pyproject.toml::

    [tool.doeff-effect-analyzer.port-builders]
    "pkg.core.state:TurnDesk" = "pkg.entry.adopt:turn-desk"

— "this record type is built, in production, by this function".  The analysis takes the table as an
argument (``port_builders`` of ``AnalyzeProgram`` / ``CheckCoverage`` / ``analyze_program``); left out,
it is the table of the nearest pyproject.toml above the target's module that has one.  The reader of
the fields it declares is ``_field_calls``.
"""

import hashlib
import importlib
import types
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True, order=True)
class PortBuilder:
    """One row of the table: the record type ``record`` (``"module:Name"``) is built by the function
    ``builder`` (``"module:name"``; a Hy name is mangled when it is looked up)."""

    record: str
    builder: str


#: The section of pyproject.toml that holds the table.
SECTION = ("tool", "doeff-effect-analyzer", "port-builders")


def port_builders(table: Mapping[str, str]) -> tuple[PortBuilder, ...]:
    """The table as the analysis takes it: one row per record type, in the order of the names (a
    hashable value — the key of both caches)."""
    rows = []
    for record, builder in table.items():
        if not isinstance(record, str) or not isinstance(builder, str):
            raise ValueError(f"port-builders: {record!r} = {builder!r} is not a pair of names")
        for name in (record, builder):
            if name.count(":") != 1 or not all(name.split(":")):
                raise ValueError(f"port-builders: {name!r} is not 'module:name'")
        rows = [*rows, PortBuilder(record, builder)]
    return tuple(sorted(rows))


def table_digest(table: tuple[PortBuilder, ...]) -> str:
    """The digest of a table (what the caches are keyed on)."""
    text = "\n".join(f"{row.record}={row.builder}" for row in table)
    return f"port-builders={hashlib.sha256(text.encode('utf-8')).hexdigest()[:32]}"


def table_for(function: types.FunctionType) -> tuple[PortBuilder, ...]:
    """The table of the nearest pyproject.toml above ``function``'s module that has one — a
    pyproject.toml without the section (a subpackage's) is passed over.  The walk stops at the
    repo's root (the directory holding ``.git``); no table up to there is the empty table."""
    module = importlib.import_module(function.__module__)
    filename = getattr(module, "__file__", None)
    if not filename:
        return ()
    return _table_above(Path(filename).resolve().parent)


def _table_above(directory: Path) -> tuple[PortBuilder, ...]:
    """The table of the nearest pyproject.toml from ``directory`` up to the repo's root that has one."""
    for place in (directory, *directory.parents):
        candidate = place / "pyproject.toml"
        if candidate.is_file():
            found = _section_of(candidate)
            if found is not None:
                return port_builders(found)
        if (place / ".git").exists():
            return ()
    return ()


def _section_of(pyproject: Path) -> Mapping[str, str] | None:
    """The port-builders section of one pyproject.toml (None when it has none)."""
    import tomllib

    held: object = tomllib.loads(pyproject.read_text(encoding="utf-8"))
    for key in SECTION:
        if not isinstance(held, dict) or key not in held:
            return None
        held = held[key]
    if not isinstance(held, dict):
        raise ValueError(f"{pyproject}: [{'.'.join(SECTION)}] is not a table")
    return held
