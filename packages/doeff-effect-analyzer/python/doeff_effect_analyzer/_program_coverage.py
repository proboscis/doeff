"""The coverage of a Program read from its sources, kept with the names of the functions read for it.

``check_coverage`` answers whether an env answers a set of effects, whatever they came from (a
Program, a residual, a list of effect classes).  Only an answer for a Program has functions behind
it: a census of which functions a closure check covers asks the same (result-cached) answer the
check asks, instead of following the calls again.  This module is that Program-only answer:
``ProgramCoverage`` (the ``Coverage`` and ``read_functions``), made by ``check_program_coverage``.
"""

from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass
from typing import Any

from doeff_effect_analyzer._handler_effects import Coverage, check_coverage
from doeff_effect_analyzer._program_effects import (
    Declaration,
    HandlerEffects,
    ProgramEffects,
    _no_carrier,
)


@dataclass(frozen=True)
class ProgramCoverage:
    """The ``Coverage`` of one Program held with the names of the functions its analysis read.

    ``read_functions`` = the Program's target, every function an effect, a carried Program or an
    install was reached through, the programs of the handlers it installs and the clauses an
    effect reached (``functions_read``)."""

    coverage: Coverage
    read_functions: frozenset[str]


def check_program_coverage(
    program: ProgramEffects,
    env: Sequence[HandlerEffects],
    *,
    include: Callable[[Any], bool] = _no_carrier,
    supplied: Sequence[Declaration] = (),
) -> ProgramCoverage:
    """The ``ProgramCoverage`` of ``program`` under ``env`` (outermost first).

    The coverage is ``check_coverage``'s; the functions are named after it, since a clause's body
    is read only when an effect reaches it there."""
    coverage = check_coverage(program, env, include=include, supplied=supplied)
    return ProgramCoverage(coverage=coverage, read_functions=functions_read(program))


def functions_read(program: ProgramEffects) -> frozenset[str]:
    """The names of the functions read to answer ``program``, as a frozen set.

    That is its target and the ``via`` of its effects, carried Programs and installs, followed
    through every Program those hold, the programs of the handlers it installs and the clauses
    already read (``pass_through`` reads a clause only when an effect reaches it, so a clause
    never reached is not read here either)."""
    reached: dict[int, ProgramEffects] = {}
    frontier: tuple[ProgramEffects, ...] = (program,)
    while frontier:
        fresh = {id(held): held for held in frontier if id(held) not in reached}
        reached.update(fresh)
        frontier = tuple(inner for held in fresh.values() for inner in _programs_held(held))
    return frozenset(name for held in reached.values() for name in _names_of(held))


def _names_of(program: ProgramEffects) -> Iterator[str]:
    """The function names ``program`` itself was reached through: its target and the ``via`` of its
    effects, carried Programs and installs."""
    yield str(program.target)
    for use in program.effects:
        yield from use.via
    for carried in program.carried:
        yield from carried.via
    for handled in program.handled:
        yield from handled.via


def _programs_held(program: ProgramEffects) -> Iterator[ProgramEffects]:
    """The Programs one step inside ``program``: the ones it carries or installs handlers over, the
    programs of those handlers and the bodies of the clauses already read."""
    for carried in program.carried:
        yield carried.program
    for handled in program.handled:
        yield handled.program
        for handler in handled.handlers:
            if handler.performs is not None:
                yield handler.performs
            for clause in handler.clauses:
                emits = clause.__dict__.get("_emits")
                if isinstance(emits, ProgramEffects):
                    yield emits
