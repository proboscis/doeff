"""The effects a doeff Program can perform, read from its source without running it.

Why this module exists (and not the name-matching Rust core for this job):

- An effect is any class that subclasses ``doeff.EffectBase``, including the
  ones a project defines itself.  Whether a name denotes such a class is decided
  by importing the module that defines the Program and looking the name up —
  aliases, re-exports and ``Effect = EffectBase`` style assignments are then
  exact.  Nothing is run: no Program is executed, no handler is installed.
- Hy modules are read the way Hy reads them: forms are macro-expanded with Hy's
  own compiler (``defk``, ``<-`` and project macros that wrap them, such as a
  ``defservice`` that expands to ``defk``) into a Python AST.  The Hy analyzer in
  the Rust core has its own reader and cannot expand user macros.

What counts, starting from a Program function (``@do`` / ``defk`` / a plain
generator function):

- ``yield E(...)`` / ``yield from E(...)`` with ``E`` an ``EffectBase`` subclass →
  the effect ``E``.
- ``yield f(...)`` / ``yield from f(...)`` with ``f`` another Program function →
  ``f``'s effects, recorded with ``via`` = the call chain.  The arguments the
  caller passes are bound to ``f``'s parameters when they are known (a
  module-level value, a value bound further up, or a Program call) — so a
  Program that takes its foundation as a parameter is read with the
  foundation its caller passes (``bindings=`` gives the root's parameters).
- a function that is not a generator but ``return``s such a call (a Program
  factory) is followed the same way.
- a Program run under handlers the Program installs itself —
  ``with_handlers([h …], body)``, ``WithHandler(h, body)`` (what ``handle``
  expands to), ``h(body)`` for a handler value (what ``with-handler`` expands
  to) — is a *handled* Program: its effects go through those handlers (a handled
  effect is replaced by what the clause performs) and only the residual leaves.
  ``effect_types`` is the residual; ``handled`` keeps each scope.
- ``E(..., f(...), ...)`` where ``E`` is an effect and ``f`` a Program function →
  a *carried* Program (``Spawn``, ``Try``, ``RemoteJob`` …).  Whether a carrier
  runs its Program under the same handlers (``Spawn``) or elsewhere
  (``RemoteJob``) is the carrier's semantics, so carried Programs are reported
  separately with their own effect sets; callers choose which to fold in.
- ``E(..., fn, ...)`` where ``fn`` is a function filling a field ``E`` declares in
  ``__doeff_runs_carried__`` (``Traverse(f, items)`` — its handler calls ``f`` for each
  item) → a carried Program: ``fn``'s body, read where it was written.  The handler's
  ``effect.f(item)`` then adds nothing where the handler is read.  A field ``E`` declares
  there holding a value made at run time (``Spawn(program)`` with ``program`` taken out of
  data) is a place the reader cannot follow, carried by ``E``.
- ``f(..., step, ...)`` where ``f`` declares ``__doeff_runs_built__ = {"step": E}``
  (doeff-stream's ``fold`` — ``{"step": Spawn}``) → each value ``step`` builds, in its
  body or the functions it calls, whose class is not an effect and declares a field in
  ``__doeff_runs_carried__`` (``Run(key, program)``) → a Program carried by ``E``: that
  field, read where the value is built.  Inside ``f`` the field a ``case Run(program=p)``
  takes out then adds nothing (``BuiltField``); a ``step`` the reader cannot read is a
  place it cannot follow.
- ``f(xs)`` where ``xs`` is a tuple / list literal of Program calls, or a generator
  expression / list comprehension whose element is a Program call
  (``sequence(read(v) for v in values)``) → what ``f`` takes out of ``xs`` and yields
  is read as an element, where the caller wrote it.
- doeff-vm control values (``Resume``, ``Transfer``, ``Pass`` …) are not effects.

Anything the reader cannot follow (a yielded local variable, a call whose target
is not importable) is reported in ``unresolved`` instead of being dropped, and a
handler whose clauses cannot be read is named in ``residual.unknown_handlers`` (it is
treated as handling nothing, so what it might absorb is still reported).  A caller who
knows what such a handler answers and performs can say so (``supplied_declarations``):
the handler is then read from that declaration where it is placed, and what it performs
goes to the handlers outside it.
"""

import ast
import collections
import contextlib
import contextvars
import dataclasses
import datetime
import functools
import importlib
import inspect
import itertools
import sys
import threading
import types
import typing
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass, field, replace
from enum import Enum
from pathlib import Path
from typing import TYPE_CHECKING, Any, Generic, TypeGuard, TypeVar

from doeff_effect_analyzer import _derived_cache as derived_cache
from doeff_effect_analyzer._body_walk import _BODY_NODES, _body_nodes
from doeff_effect_analyzer._chunk_build import (
    _BODY_FACTS,
    _Assignment,
    _assignments,
    _body_facts,
    _Captured,
    _Chunk,
    _definition_lines,
    _definition_params,
    _derive_chunk,
    _direct_definitions,
    _reads_itself,
    _Unpacked,
    adopt_dispatch,
)
from doeff_effect_analyzer._hy_expansion import _expansion
from doeff_effect_analyzer._port_builders import table_for

if TYPE_CHECKING:
    from doeff_effect_analyzer._port_builders import PortBuilder
    from doeff_hy_bytecode_guard._definition_split import Definitions


@dataclass(frozen=True)
class Location:
    file: str
    line: int

    def __str__(self) -> str:
        return f"{self.file}:{self.line}"


@dataclass(frozen=True)
class EffectUse:
    """One place an effect is performed.  ``via`` = Program functions from the target down.

    ``forwarded`` = the place passes on the effect a handler clause received (``yield
    effect``): what leaves is the effect that arrived, not a new effect of ``effect`` (the
    class the clause was read for) — ``pass_through`` sends it on as the arriving class.
    ``optional`` = performed only when an outer handler answers it (declared in
    ``__doeff_optional_effects__``): triggers a specific outer handler when present, and is
    not reported as a gap when absent.
    """

    effect: type
    location: Location
    via: tuple[str, ...] = ()
    forwarded: bool = False
    optional: bool = False

    @property
    def name(self) -> str:
        return qualified_name(self.effect)


@dataclass(frozen=True)
class CarriedProgram:
    """A Program handed to an effect or to another Program function.

    ``Spawn(child(...))`` / ``RemoteJob(task(...))``: ``carrier`` is the effect class.
    ``remote_job(task(...))`` (a helper Program that performs the carrier effect):
    ``carrier`` is that helper function.
    """

    carrier: Any
    program: "ProgramEffects"
    location: Location
    via: tuple[str, ...] = ()


@dataclass(frozen=True)
class Unresolved:
    """Something yielded or called that the reader could not follow."""

    reason: str
    text: str
    location: Location
    via: tuple[str, ...] = ()


class Basis(str, Enum):
    """How a handler's clauses were decided (kept in every answer)."""

    CLAUSES = "clauses"  # read from its isinstance / match branches
    DECLARED = "declared"  # from the marks __doeff_handles__ / __doeff_effects__
    SUPPLIED = "supplied"  # from a declaration the caller supplied (``supplied_declarations``)
    UNREAD = "unread"  # neither — the handler may handle anything; coverage is unknown


class _ClauseEmits:
    """``Clause.emits``: given as the ``ProgramEffects``, or as a function that reads it — called
    the first time ``emits`` is asked for, and its answer kept.

    A handler is read wherever it is installed, but ``pass_through`` asks only the clauses an
    effect reaches what they emit: reading every clause's body when the handler was read built
    the emits of 452 clauses for the 118 the delivery job's closure asked for.
    A clause read later counts the sources it reads in the ``reading_sources`` around the place
    that asks — an analysis that keeps an answer asks for what the answer needs inside it. Two
    threads asking at once may both call the function: it answers the same value to both (the
    analyzer's own reads once, holding its reader — ``handler_effects._emits_read_later``)."""

    def __set_name__(self, owner: type, name: str) -> None:
        self._held = f"_{name}"

    def __get__(self, clause: "Clause | None", owner: type | None = None) -> "ProgramEffects":
        if clause is None:
            raise AttributeError(self._held)  # no default: the dataclass requires ``emits``
        held = clause.__dict__[self._held]
        if not isinstance(held, ProgramEffects):
            held = held()
            clause.__dict__[self._held] = held
        return held

    def __set__(
        self, clause: "Clause", value: "ProgramEffects | Callable[[], ProgramEffects]"
    ) -> None:
        clause.__dict__[self._held] = value

    def read_already(self, clause: "Clause") -> "ProgramEffects | None":
        """The emits of ``clause`` when an effect has reached it already, None while none has
        (this does not read them; ``__get__`` does)."""
        held = clause.__dict__[self._held]
        return held if isinstance(held, ProgramEffects) else None


@dataclass(frozen=True)
class ClassTest:
    """``isinstance(effect, X)``: ``classes`` are the classes ``X`` names; ``complete`` is False when
    ``X`` names a class the reader could not find (the test then never decides against an effect)."""

    classes: tuple[type, ...]
    complete: bool = True

    def holds_for(self, arrived: type) -> bool | None:
        if any(issubclass(arrived, cls) for cls in self.classes):
            return True
        # An effect of a class above a named one may be an instance of the named one.
        if not self.complete or any(issubclass(cls, arrived) for cls in self.classes):
            return None
        return False


@dataclass(frozen=True)
class NotTest:
    part: "PassTest"

    def holds_for(self, arrived: type) -> bool | None:
        held = self.part.holds_for(arrived)
        return None if held is None else not held


@dataclass(frozen=True)
class AllTest:
    """``a and b …``: false when any part is false, true when all are, otherwise not known."""

    parts: tuple["PassTest", ...]

    def holds_for(self, arrived: type) -> bool | None:
        verdicts = [part.holds_for(arrived) for part in self.parts]
        if False in verdicts:
            return False
        return None if None in verdicts else True


@dataclass(frozen=True)
class AnyTest:
    """``a or b …``: true when any part is true, false when all are false, otherwise not known."""

    parts: tuple["PassTest", ...]

    def holds_for(self, arrived: type) -> bool | None:
        verdicts = [part.holds_for(arrived) for part in self.parts]
        if True in verdicts:
            return True
        return None if None in verdicts else False


@dataclass(frozen=True)
class UnknownTest:
    """A test that is not about the class of the effect (a field, a call): decided only at run time."""

    def holds_for(self, arrived: type) -> bool | None:
        return None


PassTest = ClassTest | NotTest | AllTest | AnyTest | UnknownTest


@dataclass(frozen=True)
class Clause:
    """One effect class a handler answers (``handles``), and what the clause performs when it
    answers (``emits`` — see ``_ClauseEmits``).

    ``passes`` = the test, from the clause's guard (``:when``), under which the clause sends the
    effect on to the handlers outside instead of answering it (doeff-hy writes ``if not guard:
    yield Pass(effect, k)``); None for a clause without a guard.  It is asked per arriving class
    (``passes_on``).  What the clause performs *before* it sends an effect on — the session values
    its guard reads are taken first, with their ``Get`` / ``Put`` and initialisation — is
    ``before_guard`` (``performed_before_guard``); an effect sent on leaves, and so do those.
    """

    handles: type
    emits: _ClauseEmits = _ClauseEmits()
    location: Location
    passes: PassTest | None = None
    before_guard: "ProgramEffects | Callable[[], ProgramEffects] | None" = None

    def passes_on(self, arrived: type) -> bool:
        """Whether an effect of class ``arrived`` that reached this clause goes on outward instead
        of being answered — when the guard sends every such effect on.  A guard that tests more
        than the class (a field, a call) may let the effect in: the clause is then taken to answer
        it, as it is for a clause without a guard."""
        return self.passes is not None and self.passes.holds_for(arrived) is True

    def emits_read(self) -> "ProgramEffects | None":
        """What the clause performs when an effect has reached it already, None while none has (a
        census of what an analysis read reads this; asking ``emits`` would read the body)."""
        emits: _ClauseEmits = vars(Clause)["emits"]
        return emits.read_already(self)

    def performed_before_guard(self) -> "ProgramEffects":
        """What the clause performs before its guard, read the first time it is asked for and kept
        (like ``emits``); nothing for a clause without a guard or with nothing ahead of it."""
        held = self.before_guard
        if held is None:
            return ProgramEffects(target="before the guard")
        if not isinstance(held, ProgramEffects):
            held = held()
            self.__dict__["before_guard"] = held
        return held

    def __getstate__(self) -> dict[str, Any]:
        """A pickled clause holds its emits read (the function that reads them does not pickle)."""
        return {
            "handles": self.handles,
            "_emits": self.emits,
            "location": self.location,
            "passes": self.passes,
            "before_guard": self.performed_before_guard() if self.passes is not None else None,
        }


@dataclass(frozen=True)
class HandlerEffects:
    """What a handler handles (one clause per effect class) and how that was decided.

    ``performs`` = what the handler performs itself around the body it is placed over, not
    in answer to an effect — a body wrapper that answers nothing (declared with
    ``__doeff_handles__ = ()`` and ``__doeff_effects__``: e.g. it reads a start position,
    starts tasks and then runs the body).  Those effects go to the handlers outside it.
    ``optional_effects`` = effect classes declared in ``__doeff_optional_effects__``: effects
    the handler performs only after checking that an outer handler answers them.
    """

    name: str
    clauses: tuple[Clause, ...] = ()
    unresolved: tuple[Unresolved, ...] = ()
    basis: Basis = Basis.UNREAD
    performs: "ProgramEffects | None" = None
    optional_effects: tuple[type, ...] = ()

    @property
    def handled(self) -> frozenset[type]:
        return frozenset(clause.handles for clause in self.clauses)

    @property
    def known(self) -> bool:
        """False when neither clauses nor declarations could be read (coverage is unknown)."""
        return self.basis is not Basis.UNREAD

    def to_dict(self) -> dict[str, Any]:
        return {
            "handler": self.name,
            "basis": self.basis.value,
            "clauses": [
                {
                    "handles": qualified_name(clause.handles),
                    "at": str(clause.location),
                    "emits": list(clause.emits.effect_names),
                }
                for clause in self.clauses
            ],
            "performs": list(self.performs.effect_names) if self.performs is not None else [],
            "unresolved": [
                {"reason": item.reason, "text": item.text, "at": str(item.location)}
                for item in self.unresolved
            ],
        }


@dataclass(frozen=True)
class Escape:
    """An effect that leaves a Program (or a handler stack) unhandled.

    ``by`` = the handler whose clause performed it; ``""`` = the Program itself.
    """

    effect: type
    use: EffectUse
    by: str = ""


@dataclass(frozen=True)
class Residual:
    """What is left of a Program's effects: the escapes, the handlers that could not be
    read on the way (each may have absorbed something — or nothing), and the places in
    the Program the reader could not follow (each may perform something unseen)."""

    escapes: tuple[Escape, ...] = ()
    unknown_handlers: tuple[str, ...] = ()
    unresolved: tuple[Unresolved, ...] = ()
    #: What carriers declaring ``__doeff_runs_carried_by_answerer__`` (``RunOutside``) carry, each
    #: waiting for the handler that answers its carrier: it leaves toward the handlers outside that
    #: handler (``pass_through``), and is a gap when no handler answers it (``check_coverage``).
    pending_carried: tuple["PendingCarried", ...] = ()

    @property
    def effect_types(self) -> frozenset[type]:
        """The effect classes that escape."""
        return frozenset(escape.effect for escape in self.escapes)

    @property
    def effect_names(self) -> list[str]:
        """Qualified names of ``effect_types``, sorted (for reports)."""
        return sorted({qualified_name(effect) for effect in self.effect_types})

    @property
    def empty(self) -> bool:
        """Nothing leaves: no escape, no unread handler, no unfollowed place, nothing carried
        waiting for its answerer."""
        return (
            not self.escapes
            and not self.unknown_handlers
            and not self.unresolved
            and not self.pending_carried
        )


def unanswered(residual: Residual) -> Residual:
    """``residual`` with what each pending carrier carries let out where it stands — no handler
    answered the carrier, so nothing ran it past any handler: its escapes, unread handlers and
    unfollowed places join the residual's own (``check_coverage``)."""
    flat = [residual, *(unanswered(pending.residual) for pending in residual.pending_carried)]
    return Residual(
        escapes=tuple(escape for part in flat for escape in part.escapes),
        unknown_handlers=tuple(dict.fromkeys(name for part in flat for name in part.unknown_handlers)),
        unresolved=tuple(dict.fromkeys(item for part in flat for item in part.unresolved)),
    )


@dataclass(frozen=True)
class PendingCarried:
    """What a carrier declaring ``__doeff_runs_carried_by_answerer__`` carries (``residual`` — read
    with the same fold), waiting for a handler that answers ``carrier``."""

    carrier: type
    residual: Residual


def _no_carrier(_carrier: Any) -> bool:
    """The default fold: carried Programs run elsewhere unless the caller says otherwise."""
    return False


def runs_where_answered(carrier: Any) -> bool:
    """Whether ``carrier`` is an effect class whose answering handler runs the Program it carries
    outside itself (``__doeff_runs_carried_by_answerer__``: ``RunOutside``).  What it carries is
    counted against the handlers outside that handler, whatever the fold (``Residual.pending_carried``)."""
    if not _is_effect_class(carrier):
        return False
    effects = importlib.import_module("doeff_core_effects._effects")
    return bool(effects.runs_carried_by_answerer_of(carrier))


def runs_where_performed(carrier: Any) -> bool:
    """Whether ``carrier`` is an effect class whose handler runs the Program it carries where
    the effect was performed — under the handlers around the performing site
    (``__doeff_runs_carried__``: ``Try`` / ``Local`` / ``Listen`` / ``Spawn`` /
    ``SqlTransaction``).  A closure check folds those carried Programs in (agora-redesign
    #1456); a carrier that declares nothing (a remote job) runs its Program elsewhere."""
    if not _is_effect_class(carrier):
        return False
    effects = importlib.import_module("doeff_core_effects._effects")
    return bool(effects.runs_carried_of(carrier))


@dataclass(frozen=True)
class HandledProgram:
    """A Program the Program runs under handlers it installs itself.

    ``handlers`` are outermost first (``with_handlers`` order).  ``program`` is
    what runs inside; ``residual_with`` is what leaves the scope.
    """

    handlers: tuple[HandlerEffects, ...]
    program: "ProgramEffects"
    location: Location
    via: tuple[str, ...] = ()

    def residual_with(self, include: Callable[[Any], bool]) -> Residual:
        """What leaves the scope: the inner Program's residual through ``handlers``."""
        return pass_through(self.program.residual_with(include), self.handlers, include)

    @property
    def residual(self) -> Residual:
        """What leaves the scope, carried Programs not folded in."""
        return self.residual_with(_no_carrier)


@dataclass(frozen=True)
class ProgramEffects:
    """A Program's effects.

    ``effects`` = the uses it performs directly (and through the Program
    functions it calls), outside any handler it installs; ``handled`` = the
    Programs it runs under its own handlers; ``carried`` = Programs handed to a
    carrier.  ``effect_types`` is what reaches the caller: the direct effects
    plus the residual of every handled scope (carried Programs are folded in
    only through ``effect_types_with``).
    """

    target: str
    effects: tuple[EffectUse, ...] = ()
    carried: tuple[CarriedProgram, ...] = ()
    unresolved: tuple[Unresolved, ...] = ()
    handled: tuple[HandledProgram, ...] = ()

    def residual_with(self, include: Callable[[Any], bool]) -> Residual:
        """What leaves this Program, folding in carried Programs whose carrier ``include`` accepts.
        A Program a carrier declaring ``__doeff_runs_carried_by_answerer__`` carries is not folded
        in here whatever ``include`` says: it waits for that carrier's answerer
        (``Residual.pending_carried``)."""
        by_answerer = tuple(c for c in self.carried if runs_where_answered(c.carrier))
        inner = [
            *(
                c.program.residual_with(include)
                for c in self.carried
                if include(c.carrier) and not runs_where_answered(c.carrier)
            ),
            *(scope.residual_with(include) for scope in self.handled),
        ]
        return Residual(
            escapes=(
                *(Escape(use.effect, use) for use in self.effects),
                *(escape for part in inner for escape in part.escapes),
            ),
            unknown_handlers=tuple(
                dict.fromkeys(name for part in inner for name in part.unknown_handlers)
            ),
            unresolved=(*self.unresolved, *(item for part in inner for item in part.unresolved)),
            pending_carried=(
                *(PendingCarried(c.carrier, c.program.residual_with(include)) for c in by_answerer),
                *(pending for part in inner for pending in part.pending_carried),
            ),
        )

    @property
    def residual(self) -> Residual:
        """What reaches the caller, carried Programs not folded in."""
        return self.residual_with(_no_carrier)

    @property
    def effect_types(self) -> frozenset[type]:
        """The effect classes that reach the caller (the residual)."""
        return self.residual.effect_types

    @property
    def effect_names(self) -> list[str]:
        """Qualified names of ``effect_types``, sorted (for reports)."""
        return self.residual.effect_names

    def effect_types_with(self, include: Callable[[Any], bool]) -> frozenset[type]:
        """What leaves, plus the effects of carried Programs whose carrier ``include`` accepts."""
        return self.residual_with(include).effect_types

    def to_dict(self) -> dict[str, Any]:
        return {
            "target": self.target,
            "effects": sorted(self.effect_names),
            "uses": [
                {"effect": use.name, "at": str(use.location), "via": list(use.via)}
                for use in self.effects
            ],
            "handled": [
                {
                    "handlers": [handler.name for handler in scope.handlers],
                    "at": str(scope.location),
                    "via": list(scope.via),
                    "residual": scope.residual.effect_names,
                    "program": scope.program.to_dict(),
                }
                for scope in self.handled
            ],
            "carried": [
                {
                    "carrier": qualified_name(carried.carrier),
                    "at": str(carried.location),
                    "via": list(carried.via),
                    "program": carried.program.to_dict(),
                }
                for carried in self.carried
            ],
            "unresolved": [
                {
                    "reason": item.reason,
                    "text": item.text,
                    "at": str(item.location),
                    "via": list(item.via),
                }
                for item in self.unresolved
            ],
            "unknownHandlers": list(self.residual.unknown_handlers),
        }


def pass_through(
    inner: Residual,
    handlers: Sequence[HandlerEffects],
    include: Callable[[Any], bool] = _no_carrier,
) -> Residual:
    """Run ``inner`` through ``handlers`` (outermost first) from the innermost handler out.

    A handled effect is replaced by the effects its clause performs (they go to
    the handlers outside it); a clause keyed on a parent class also handles its
    subclasses (``isinstance`` semantics).  A clause whose guard (``:when``) sends the
    effect on (``Clause.passes``) does not answer it: the effect leaves as it arrived, together
    with what the clause performs before its guard (``Clause.before_guard``).  What a
    handler performs itself around the
    body (``HandlerEffects.performs``) leaves it the same way, toward the handlers
    outside it.  A handler that could not be read is read from the declaration the caller
    supplied for it (``supplied_declarations``); one with none
    handles nothing here and is named in ``unknown_handlers``.  The result has one
    escape per effect class (the first place it was seen).  ``inner``'s unresolved
    places are kept, and so are the places a clause that answers here cannot follow
    (its ``via`` starts with the handler's name) — what such a place performs goes to
    the handlers outside, unseen.  A handler that answers every effect and performs
    nothing (``_seals``) ends all of that: whatever an unread handler or an unfollowed
    place inside it performs reaches it and leaves nothing, so only the handlers outside
    it are left to name.
    """
    handlers = tuple(_supplied_for(handler) for handler in handlers)
    base = _effect_base()
    pending: dict[type, Escape] = {}
    for escape in inner.escapes:
        pending[escape.effect] = _preferred_escape(pending.get(escape.effect), escape)
    unknown = [*inner.unknown_handlers, *(h.name for h in handlers if not h.known)]
    unresolved = list(inner.unresolved)
    carried = list(inner.pending_carried)
    for depth, handler in reversed(list(enumerate(handlers))):
        if _seals(handler, include):
            # A sealing handler answers every carrier too: what they carry runs outside it.
            released, carried = carried, []
            pending.clear()
            unknown = [h.name for h in handlers[:depth] if not h.known]
            unresolved = []
            for each in released:
                for escape in each.residual.escapes:
                    pending[escape.effect] = _preferred_escape(pending.get(escape.effect), escape)
                unknown.extend(each.residual.unknown_handlers)
                unresolved.extend(each.residual.unresolved)
                carried.extend(each.residual.pending_carried)
            continue
        emitted: dict[type, Escape] = {}
        # What a carrier this handler answers carries runs outside it (``RunOutside`` answered by
        # ``run-apart-scheduled``): it skips this handler and the ones inside it, as an emit does.
        waiting: list[PendingCarried] = []
        for each in carried:
            if not _answers(handler, each.carrier):
                waiting.append(each)
                continue
            unknown.extend(each.residual.unknown_handlers)
            unresolved.extend(each.residual.unresolved)
            waiting.extend(each.residual.pending_carried)
            for escape in each.residual.escapes:
                emitted[escape.effect] = _preferred_escape(emitted.get(escape.effect), escape)
        carried = waiting
        for effect, arriving in list(pending.items()):
            clause = next(
                (
                    c
                    for c in handler.clauses
                    if issubclass(effect, c.handles)
                    and not (arriving.use.optional and c.handles is base)
                ),
                None,
            )
            if clause is None:
                continue
            sent_on = clause.passes_on(effect)
            if not sent_on:
                del pending[effect]
            # An effect the guard sends on leaves as it arrived; what the clause did before
            # sending it on (taking the session values its guard reads) leaves with it.
            performed = _left_from(
                clause.performed_before_guard() if sent_on else clause.emits, include
            )
            unknown.extend(performed.unknown_handlers)
            unresolved.extend(
                replace(item, via=(handler.name, *item.via)) for item in performed.unresolved
            )
            carried.extend(performed.pending_carried)
            for escape in performed.escapes:
                sent = _forwarded_as(escape, arriving)
                if not sent.use.forwarded:
                    sent = _as_optional(sent, handler.optional_effects)
                named = replace(sent, by=escape.by or handler.name)
                emitted[named.effect] = _preferred_escape(emitted.get(named.effect), named)
        if handler.performs is not None:
            own = _left_from(handler.performs, include)
            unknown.extend(own.unknown_handlers)
            unresolved.extend(replace(item, via=(handler.name, *item.via)) for item in own.unresolved)
            carried.extend(own.pending_carried)
            for escape in own.escapes:
                sent = _as_optional(escape, handler.optional_effects)
                named = replace(sent, by=escape.by or handler.name)
                emitted[named.effect] = _preferred_escape(emitted.get(named.effect), named)
        for effect, escape in emitted.items():
            pending[effect] = _preferred_escape(pending.get(effect), escape)
    return Residual(
        tuple(pending.values()),
        tuple(dict.fromkeys(unknown)),
        tuple(dict.fromkeys(unresolved)),
        tuple(carried),
    )


def _answers(handler: HandlerEffects, carrier: type) -> bool:
    """Whether ``handler`` answers an effect of class ``carrier`` (a clause keyed on it or on a
    parent class whose guard does not send it on)."""
    return any(
        issubclass(carrier, clause.handles) and not clause.passes_on(carrier)
        for clause in handler.clauses
    )


def _preferred_escape(existing: Escape | None, candidate: Escape) -> Escape:
    """Keep the first escape seen, except a required escape supersedes an optional one."""
    if existing is None or (existing.use.optional and not candidate.use.optional):
        return candidate
    return existing


def _as_optional(escape: Escape, optional: tuple[type, ...]) -> Escape:
    """Mark ``escape`` optional when its effect is among a handler's ``optional`` classes."""
    if escape.use.optional or not optional:
        return escape
    if any(issubclass(escape.effect, cls) for cls in optional):
        return replace(escape, use=replace(escape.use, optional=True))
    return escape


def _seals(handler: HandlerEffects, include: Callable[[Any], bool]) -> bool:
    """Whether every effect that reaches ``handler`` ends there: a clause without a guard keyed on
    ``EffectBase`` (the class of every effect) from which nothing leaves, and nothing the handler
    performs around the body.  doeff-stream's step runs its Program under such a handler (declared
    ``__doeff_handles__ = (EffectBase,)``, ``__doeff_effects__ = ()``): the Program is a value
    made at run time the reader cannot follow, and what it would perform is answered there."""
    if not handler.known:
        return False
    if handler.performs is not None and not _left_from(handler.performs, include).empty:
        return False
    base = _effect_base()
    return any(
        clause.handles is base
        and clause.passes is None
        and _left_from(clause.emits, include).empty
        for clause in handler.clauses
    )


# What a handler performs (a clause's emits, what it performs before its guard or around the
# body) while what leaves it is being worked out further up, each with what is taken to leave it
# so far (``_left_from``).
_LEAVING: contextvars.ContextVar[Mapping[int, Callable[[], Residual]]] = contextvars.ContextVar(
    "doeff_effect_analyzer_leaving", default=types.MappingProxyType({})
)


def _left_from(performed: "ProgramEffects", include: Callable[[Any], bool]) -> Residual:
    """What leaves ``performed`` — what a handler performs (``pass_through``).

    A clause can install its own handler again (``handler_effects._installed_again``: the same
    handler), so an effect can reach the same clause again inside what it performs.  There what
    leaves the clause is taken to be what is known to leave it so far (nothing at first), and the
    clause is worked out again with that until nothing more leaves: the least answer that holds
    at every turn of the recursion.  Taking the inner turn to leave nothing, without working it
    out again, would lose what a handler between the inner turn and the clause makes of what the
    turn performs.  Each turn leaves at least what the one before
    did, out of a finite set of effects, handler names and places, so the turns end.
    """
    leaving = _LEAVING.get()
    known = leaving.get(id(performed))
    if known is not None:
        return known()
    so_far = Residual()
    asked = False

    def taken() -> Residual:
        nonlocal asked
        asked = True
        return so_far

    while True:
        token = _LEAVING.set({**leaving, id(performed): taken})
        try:
            left = performed.residual_with(include)
        finally:
            _LEAVING.reset(token)
        if not asked or _holds_no_more(left, so_far):
            return left
        so_far, asked = left, False


def _holds_no_more(left: Residual, so_far: Residual) -> bool:
    """Whether ``left`` names no effect, unread handler or unfollowed place ``so_far`` does not."""
    return (
        left.effect_types <= so_far.effect_types
        and _required_effects(left) <= _required_effects(so_far)
        and set(left.unknown_handlers) <= set(so_far.unknown_handlers)
        and set(left.unresolved) <= set(so_far.unresolved)
        and _holds_no_more_carried(left, so_far)
    )


def _holds_no_more_carried(left: Residual, so_far: Residual) -> bool:
    """Whether what ``left`` carries waiting for an answerer names nothing ``so_far``'s does not
    (by carrier, with what each carrier's residuals hold together)."""
    carriers = {pending.carrier for pending in left.pending_carried}
    for carrier in carriers:
        mine = Residual(pending_carried=tuple(p for p in left.pending_carried if p.carrier is carrier))
        theirs = Residual(
            pending_carried=tuple(p for p in so_far.pending_carried if p.carrier is carrier)
        )
        if not theirs.pending_carried or not _holds_no_more(unanswered(mine), unanswered(theirs)):
            return False
    return True


def _required_effects(residual: Residual) -> frozenset[type]:
    """The non-optional effect classes in ``residual``."""
    return frozenset(escape.effect for escape in residual.escapes if not escape.use.optional)


def _forwarded_as(escape: Escape, arriving: Escape) -> Escape:
    """``escape`` as it leaves a clause that answered ``arriving``.

    The clause passing on the effect it received (``use.forwarded``, performed by the
    clause itself — ``by`` empty) sends on the effect that arrived: a clause keyed on a
    parent class (``EffectBase`` narrowed by ``:when``) forwards the concrete ``arriving``
    class and keeps its optionality, answered further out as that class.  Any other escape
    leaves as it is.
    """
    if not escape.use.forwarded or escape.by or not issubclass(arriving.effect, escape.effect):
        return escape
    return Escape(
        arriving.effect,
        replace(escape.use, effect=arriving.effect, optional=arriving.use.optional),
        escape.by,
    )


@dataclass(frozen=True)
class SuppliedDeclaration:
    """What a caller knows about handlers the reader cannot read (no clause and no
    ``__doeff_handles__`` mark — e.g. a wrapper built by a factory whose answers depend on
    its arguments): the handlers whose name contains ``part`` answer ``handles`` and perform
    ``effects`` when they answer — the same meaning as the marks ``__doeff_handles__`` /
    ``__doeff_effects__``, empty ``handles`` = a body wrapper that answers nothing and
    performs ``effects`` around the body.

    Read where the handler is placed, what it performs goes to the handlers outside it —
    answered there, or a gap named after the handler (``Escape.by``)."""

    part: str
    handles: tuple[type, ...]
    effects: tuple[type, ...]


@dataclass(frozen=True)
class ExactDeclaration:
    """The same declaration as ``SuppliedDeclaration`` for the one handler whose name *is*
    ``name`` (the whole name, not a part of it): a handler whose name only contains ``name``
    — a longer expression that happens to mention it — is not declared and stays unread
    (unknown).  ``SuppliedDeclaration.part`` keeps meaning "a part of the name"; this is a
    separate type so the two matches are never read from one field."""

    name: str
    handles: tuple[type, ...]
    effects: tuple[type, ...]


Declaration = SuppliedDeclaration | ExactDeclaration


def declaration_key(declaration: Declaration) -> str:
    """The name a declaration matches by, with the kind of match (``part`` = contained in the
    handler's name, ``name`` = equal to it): two declarations with the same text but a
    different kind are different declarations."""
    if isinstance(declaration, ExactDeclaration):
        return f"name={declaration.name}"
    return f"part={declaration.part}"


def _declares(declaration: Declaration, handler: HandlerEffects) -> bool:
    """Whether ``declaration`` is the one for ``handler`` (equal name / contained part)."""
    if isinstance(declaration, ExactDeclaration):
        return declaration.name == handler.name
    return declaration.part in handler.name


_SUPPLIED: contextvars.ContextVar[tuple[Declaration, ...]] = contextvars.ContextVar(
    "doeff_effect_analyzer_supplied", default=()
)


@contextlib.contextmanager
def supplied_declarations(declarations: Sequence[Declaration]) -> Iterator[None]:
    """Read the handlers that could not be read from ``declarations`` while the block runs
    (the first declaration for the handler: a ``SuppliedDeclaration`` whose ``part`` is in its
    name, an ``ExactDeclaration`` whose ``name`` is its name)."""
    token = _SUPPLIED.set(tuple(declarations))
    try:
        yield
    finally:
        _SUPPLIED.reset(token)


def _supplied_for(handler: HandlerEffects) -> HandlerEffects:
    """``handler`` read from the declaration supplied for it, when it could not be read."""
    if handler.known:
        return handler
    declaration = next((d for d in _SUPPLIED.get() if _declares(d, handler)), None)
    if declaration is None:
        return handler
    location = Location(f"<supplied for {declaration_key(declaration)}>", 0)
    emits = ProgramEffects(
        target=f"{handler.name} (supplied)",
        effects=tuple(EffectUse(effect, location) for effect in declaration.effects),
    )
    if not declaration.handles:
        return HandlerEffects(handler.name, (), (), Basis.SUPPLIED, performs=emits)
    clauses = tuple(Clause(cls, emits, location) for cls in declaration.handles)
    return HandlerEffects(handler.name, clauses, (), Basis.SUPPLIED)


def qualified_name(obj: Any) -> str:
    return f"{obj.__module__}.{obj.__qualname__}"


# --------------------------------------------------------------------------- source


@dataclass(frozen=True)
class _WholeTree:
    """A module tree held whole: a Python module, or a Hy module expanded in this process."""

    tree: ast.Module

    def find(self, function: types.FunctionType) -> "FunctionNode | None":
        """The def of ``function`` (see ``_find_function``)."""
        return _find_function(self.tree, function)

    def place_of(self, node: ast.AST, module: str) -> "_Place | None":
        """Where ``node`` is in the tree (see ``_ChunkedTree.place_of``): chunk 0 = the whole module."""
        cached = _WHOLE_PLACES.get(id(self.tree))
        if cached is None or cached.tree is not self.tree:
            cached = _WholePlaces(self.tree, {id(each): at for at, each in enumerate(ast.walk(self.tree))})
            _WHOLE_PLACES[id(self.tree)] = cached
        at = cached.places.get(id(node))
        return None if at is None else _Place(module, 0, at)


def _holds_line(definition: ast.AST, line: int) -> bool:
    """Whether ``line`` is among the lines of ``definition`` (its decorators' included); a
    definition without lines may hold any."""
    start = getattr(definition, "lineno", None)
    end = getattr(definition, "end_lineno", None)
    if start is None or end is None:
        return True
    decorators = [d.lineno for d in getattr(definition, "decorator_list", ()) if getattr(d, "lineno", None) is not None]
    return min([start, *decorators]) <= line <= end


@dataclass(frozen=True)
class _WholePlaces:
    """The index of each node of a whole tree in its walk (by the node's id — the tree keeps the nodes)."""

    tree: ast.Module
    places: dict[int, int]


# The places of the nodes of each whole tree a written value was named in (``_WholeTree.place_of``).
_WHOLE_PLACES: dict[int, _WholePlaces] = {}


@dataclass(frozen=True)
class _ModuleSource:
    module: types.ModuleType
    definitions: "_WholeTree | _ChunkedTree"
    filename: str


_MODULE_CACHE: dict[str, _ModuleSource] = {}


def module_ast(module: types.ModuleType) -> ast.Module:
    """The module's AST; Hy modules are macro-expanded with Hy's compiler first."""
    return _module_source(module).definitions.tree


# The names of the modules whose source was read inside ``reading_sources`` (None outside it).
_SOURCES_READ: contextvars.ContextVar[frozenset[str] | None] = contextvars.ContextVar(
    "doeff_effect_analyzer_sources_read", default=None
)

_Answer = TypeVar("_Answer")


@dataclass(frozen=True)
class SourcesRead(Generic[_Answer]):
    """An analysis' answer and the modules whose source it read — what the result cache keys the
    answer on."""

    value: _Answer
    read: frozenset[str]


def reading_sources(compute: Callable[[], _Answer]) -> SourcesRead[_Answer]:
    """``compute()`` and the names of the modules whose source it read — from the disk, the
    expanded-tree cache or this process's cache alike (the result cache keys an answer on them).
    A ``reading_sources`` around this one sees these names too."""
    token = _SOURCES_READ.set(frozenset())
    try:
        value = compute()
        read = _SOURCES_READ.get() or frozenset()
    finally:
        _SOURCES_READ.reset(token)
    outer = _SOURCES_READ.get()
    if outer is not None:
        _SOURCES_READ.set(outer | read)
    return SourcesRead(value=value, read=read)


def _note_source_read(name: str) -> None:
    """Count the module ``name`` among the sources the enclosing ``reading_sources`` read."""
    read = _SOURCES_READ.get()
    if read is not None:
        _SOURCES_READ.set(read | {name})


def _module_source(module: types.ModuleType) -> _ModuleSource:
    _note_source_read(module.__name__)
    cached = _MODULE_CACHE.get(module.__name__)
    if cached is not None and cached.module is module:
        return cached
    filename = getattr(module, "__file__", None)
    if not filename:
        raise ValueError(f"module {module.__name__} has no source file")
    source = Path(filename).read_text(encoding="utf-8")
    definitions: _WholeTree | _ChunkedTree
    if filename.endswith(".hy"):
        definitions = _compile_hy(source, filename, module.__name__)
    else:
        definitions = _WholeTree(ast.parse(source, filename=filename))
    loaded = _ModuleSource(module=module, definitions=definitions, filename=filename)
    _MODULE_CACHE[module.__name__] = loaded
    return loaded


def _compile_hy(source: str, filename: str, module_name: str) -> "_WholeTree | derived_cache._ChunkedTree":
    """The macro-expanded tree of a Hy module: from this reader's entry when it read the same inputs
    before; else the tree another reader's expansion stored, with an entry started for this reader; else
    expanded here. What is derived from a definition is built when the reader first asks for it
    (``derived_cache._ChunkedTree``), not here."""
    place = derived_cache._hy_cache_place(source, module_name)

    def definitions() -> "Definitions":
        """The tree's top-level definitions, read (or expanded) again — for a chunk to build or the whole tree."""
        return _expansion(source, filename, module_name, derived_cache._hy_cache_dir()).definitions

    if place is not None:
        cached = derived_cache._find_cached_tree(place, _TREE_READING, definitions)
        if cached is not None:
            return cached
    # The whole miss is observed: the expansion (or reading the tree it stored) and writing the entry's index.
    # All of it is paid once per changed source or reader, so none of it is a test's weight; so is building a
    # chunk later (_TreeReading.observed).
    with _TREE_READING.observed():
        expanded = _expansion(source, filename, module_name, derived_cache._hy_cache_dir())
        if place is None:
            return _WholeTree(expanded.tree)
        return derived_cache._start_entry(place, expanded, _TREE_READING, definitions)


# Who wants to know when an expansion missed the cache (the expansion and writing the
# cache entry). A test-time budget subtracts that time the way it subtracts bytecode
# compilation (a cold cache is not the test's weight); the analyzer itself does not know
# who observes.
ExpansionObserver = Callable[[], contextlib.AbstractContextManager[None]]
_EXPANSION_OBSERVERS: list[ExpansionObserver] = []


def observe_expansions(observer: ExpansionObserver) -> Callable[[], None]:
    """Run every uncached Hy expansion inside ``observer()``; returns the function that stops it."""
    _EXPANSION_OBSERVERS.append(observer)

    def stop() -> None:
        """Remove this observer (idempotent)."""
        if observer in _EXPANSION_OBSERVERS:
            _EXPANSION_OBSERVERS.remove(observer)

    return stop


# What the reader derives from an expanded tree (the definition index, the body nodes, the
# body facts and the dispatch reading of each top-level definition — _Chunk) was most of what was
# left of an analysis once the tree was read (#1590), so it is kept on disk beside the tree
# (derived_cache — where it lies, how it is written and read, and when a chunk is built). What a
# chunk is and how it is built is _chunk_build's (its code alone names the chunks' key); this
# module says how a chunk is read (_TreeReading).


class _TreeReading:
    """What the derived-value cache (``derived_cache``) asks of this reader: the top-level definitions,
    the chunk of one, how a chunk read back is put in the per-process memos, and how a def is chosen
    among the chunks of its top-level name — the same one ``_find_function`` picks from the whole tree."""

    chunk_type = _Chunk

    def roots(self, tree: ast.Module) -> Sequence[ast.AST]:
        """The top-level definitions of ``tree`` in the order the chunks are numbered — the import side's
        cut (``doeff_hy_bytecode_guard._definition_split``), which ``derived_cache`` numbers them by."""
        from doeff_hy_bytecode_guard._definition_split import top_level_definitions

        return tuple(top_level_definitions(tree.body))

    def name_of(self, root: ast.AST) -> str:
        """The first part of the name path of every definition in ``root`` (the cut's name of a root)."""
        from doeff_hy_bytecode_guard._definition_split import definition_name

        return definition_name(root)

    def derive(self, root: ast.AST) -> _Chunk:
        """The chunk of ``root`` (``_derive_chunk``)."""
        return _derive_chunk(root)

    def adopt(self, chunk: _Chunk) -> None:
        """Place a chunk's derived values in the per-process memos (keyed by its nodes) so the reader
        finds them as if it had built them."""
        for function, nodes in chunk.body_nodes:
            _BODY_NODES[id(function)] = (function, nodes)
        for function, facts in chunk.body_facts:
            _BODY_FACTS[id(function)] = (function, facts)
        adopt_dispatch(chunk.dispatch)

    def find(self, tree: "derived_cache._ChunkedTree", function: types.FunctionType) -> FunctionNode | None:
        """The def of ``function``: the candidates of its name path among the chunks of its top-level
        name, in the order the whole tree's index lists them, so ties resolve as in ``_find_function``
        (which reads the whole tree when a chunk cannot be built)."""
        path = _qualname_path(function)
        chunks = tree.chunks_named(path[0])
        if chunks is None:
            return _find_function(tree.tree, function)
        candidates = [
            (chunk, definition)
            for chunk in chunks
            for here, definition in chunk.paths
            if here == path and not definition.is_class
        ]
        if not candidates:
            return None
        code = function.__code__
        chunk, chosen = min(candidates, key=lambda candidate: _closeness(candidate[1].lines, candidate[1].params, code))
        node = chunk.definitions[chosen.position]
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
            raise TypeError(f"cached definition {chosen!r} is a {type(node).__name__}, not a def")
        return node

    def observed(self) -> contextlib.AbstractContextManager[None]:
        """Every observer of a miss (``observe_expansions``) entered."""
        stack = contextlib.ExitStack()
        for observer in tuple(_EXPANSION_OBSERVERS):
            stack.enter_context(observer())
        return stack


_TREE_READING = _TreeReading()


def resolve_target(spec: str) -> Any:
    """``package.module:attr[.attr…]`` → the object (imports the module)."""
    if ":" not in spec:
        raise ValueError(f"target must be 'module:attr', got {spec!r}")
    module_name, attr_path = spec.split(":", 1)
    _ensure_hy_importable()
    obj: Any = importlib.import_module(module_name)
    for part in attr_path.split("."):
        obj = getattr(obj, part)
    return obj


def _ensure_hy_importable() -> None:
    try:
        import hy  # noqa: F401 - registers the .hy import hook
    except ImportError:
        return


# --------------------------------------------------------------------------- classify


def _effect_base() -> type:
    from doeff import EffectBase

    return EffectBase


def _bind_opener_class() -> type:
    """The doeff-vm BindOpener type -- used to read the Python path behind ``outcomes.open_bind`` (``_function_of``)."""
    from doeff import BindOpener

    return BindOpener


def _perform_class() -> type:
    """The doeff-vm Perform type -- ``Perform(effect)`` builds a Program that yields the effect (when passed as an argument it is a Program argument -- ``_is_program_expr``)."""
    from doeff import Perform

    return Perform


def _pure_class() -> type:
    """The doeff-vm Pure type -- ``Pure(value)`` builds a Program that performs nothing and answers ``value``
    (when passed as an argument it is a Program argument that adds no effect -- ``_is_program_expr``; yielded, a
    control call ``_performed_call`` reads as it is)."""
    from doeff import Pure

    return Pure


def _is_effect_class(obj: Any) -> bool:
    return isinstance(obj, type) and issubclass(obj, _effect_base())


def _is_control_class(obj: Any) -> bool:
    return isinstance(obj, type) and obj.__module__.split(".")[0] == "doeff_vm"


def _function_of(obj: Any) -> types.FunctionType | None:
    """The plain function behind a Program function (``@do``/``defk`` wrappers unwrapped)."""
    if isinstance(obj, types.MethodType):
        obj = obj.__func__
    if isinstance(obj, _bind_opener_class()):
        # ``outcomes.open_bind`` is doeff-vm's BindOpener: its in-place path gives the answer
        # its Python path gives, so read the Python path.
        obj = obj.fallback
    if not callable(obj) or isinstance(obj, type):
        return None
    unwrapped = inspect.unwrap(obj)
    if isinstance(unwrapped, types.FunctionType):
        return unwrapped
    return None


def _is_installer(obj: Any) -> bool:
    """A handler value: a Program -> Program installer (``defhandler``, ``doeff.handler(raw)``)."""
    return getattr(obj, "_doeff_is_handler_fn", False) is True


# The doeff functions that install handlers, looked up by identity (``doeff`` re-exports
# them; the package attribute ``doeff.program`` is shadowed by the function ``program``).
def _doeff_program_module() -> types.ModuleType:
    """``doeff.program`` itself (not the shadowing function)."""
    return importlib.import_module("doeff.program")


def _with_handlers_function() -> Any:
    """``doeff.with_handlers`` — installs a handler list around a Program."""
    return _doeff_program_module().with_handlers


def _handler_wrapper_function() -> Any:
    """``doeff.handler`` — turns a raw ``(effect, k)`` dispatcher into an installer."""
    return _doeff_program_module().handler


def _with_handler_node() -> Any:
    """``doeff.WithHandlerType`` — the VM node every install ends in (``handle`` writes it)."""
    from doeff import WithHandlerType

    return WithHandlerType


def _do_decorator() -> Any:
    """``doeff.do`` — wraps a dispatcher; read through to the function it wraps."""
    return importlib.import_module("doeff.do").do


def _passes_declaration() -> Any:
    """``doeff._vm.declare_passes(handler, source)`` — records which effects
    the VM may skip the handler for and returns ``handler`` itself (``defhandler`` / ``handle``
    write it around a fence-shaped dispatcher); read through to its first argument."""
    return importlib.import_module("doeff._vm").declare_passes


# What a name in the code under analysis resolves to: any object its modules define
# or import (a class, a function, a list of handler values …).  The reader's one
# boundary with arbitrary user objects; each use checks the kind it needs
# (_is_effect_class / _function_of / _is_installer) before relying on it.
Imported = Any

FunctionNode = ast.FunctionDef | ast.AsyncFunctionDef | ast.Lambda

# A comprehension that builds a sequence in order (a set's order is not the written one,
# and a dict's elements are pairs).
Comprehension = ast.GeneratorExp | ast.ListComp


class _Unbound:
    """What a name resolves to when the reader cannot bind it to an object."""

    def __repr__(self) -> str:
        return "UNBOUND"


UNBOUND: Any = _Unbound()


@dataclass(frozen=True)
class _Instance:
    """An instance known by its class alone (``self`` in a method, a construction the reader keeps
    no expression of): attributes resolve to the class's methods, and to what ``__init__``
    assigns to ``self``.  Named by its class (``_IdentityKind.INSTANCE``)."""

    cls: type


@dataclass(frozen=True, eq=False)
class _ConstructedInstance:
    """A local bound once to ``SomeClass(...)``, kept with that construction in the body that
    wrote it.

    Its methods resolve as an ``_Instance``'s do.  A dataclass field of it (``apart.layers``) is
    the expression the construction wrote for the field, read where it was written (as a
    ``_ProgramArg`` is).  It is a written value, named by where it was constructed with that
    body's bindings (``_IdentityKind.CONSTRUCTED_INSTANCE``): two constructions of one type are
    two values."""

    cls: type
    construction: ast.Call
    scope: "_Scope"

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """Its construction's place and the places its scope was bound from (``_Bound.written``)."""
        return self.scope.bound.written | {_written_at(self.construction, self.scope)}


# What a name bound to an object of a user class may be: the one closed sum the reader
# dispatches on (``_instance_attribute``) — by its class alone, or with its construction kept.
_AnyInstance = _Instance | _ConstructedInstance
_INSTANCES = (_Instance, _ConstructedInstance)


@dataclass(frozen=True)
class _Held:
    """A function and the arguments applied to it first (``partial(g, a…, k=v)``), each read
    where the ``partial`` was written — ``UNBOUND`` where that body does not say what it is.  What a
    port record's field holds in its builder (``_field_calls``), and what a caller's ``partial``
    handed as an argument is (``_argument_value``): a call of it is the call of ``g`` with them
    first (``_Held.applied``)."""

    target: Imported
    function: types.FunctionType
    args: tuple[Imported, ...]
    keywords: tuple[tuple[str, Imported], ...]

    def applied(self, call: ast.Call, scope: "_Scope") -> "_AppliedCall":
        """``call`` of this in ``scope``: the call of the function with the arguments applied first
        (bound in ``scope`` under names no source writes) then the call's own."""
        tag = f"<applied {id(call)}"
        args = [ast.Name(id=f"{tag} {index}>", ctx=ast.Load()) for index in range(len(self.args))]
        replaced = {keyword.arg for keyword in call.keywords if keyword.arg is not None}
        kept = [(name, value) for name, value in self.keywords if name not in replaced]
        keywords = [
            ast.keyword(arg=name, value=ast.Name(id=f"{tag} {name}>", ctx=ast.Load()))
            for name, _ in kept
        ]
        bound = _Bound(
            tuple(
                Binding(name.id, value)
                for name, value in (
                    *zip(args, self.args, strict=True),
                    *((keyword.value, value) for keyword, (_, value) in zip(keywords, kept, strict=True)),
                )
                if value is not UNBOUND and isinstance(name, ast.Name)
            )
        )
        written = ast.copy_location(
            ast.Call(
                func=ast.Name(id=f"{tag} function>", ctx=ast.Load()),
                args=[*args, *call.args],
                keywords=[*keywords, *call.keywords],
            ),
            call,
        )
        ast.fix_missing_locations(written)
        function_bound = _Bound((Binding(f"{tag} function>", self.target),))
        merged = dataclasses.replace(scope, bound=scope.bound.plus(bound).plus(function_bound))
        return _AppliedCall(self.target, self.function, written, merged)


@dataclass(frozen=True)
class _AppliedCall:
    """A call of a ``_Held`` (``_Held.applied``): the call of the function it holds, written
    with the arguments applied first (names bound in ``scope`` to what they were read as where
    the ``partial`` was written) followed by the caller's own, in the caller's scope extended
    with those names."""

    target: Imported
    function: types.FunctionType
    call: ast.Call
    scope: "_Scope"


def _held(value: ast.expr, scope: "_Scope") -> _Held | None:
    """What ``value`` written in ``scope`` holds when called (``partial(g, a…)`` written there or
    bound to a local it names, or a function's name) — None for anything else or a spread."""
    if isinstance(value, ast.Name) and value.id in scope.local_calls and _is_partial(
        scope.local_calls[value.id], scope
    ):
        value = scope.local_calls[value.id]  # ``run = partial(…)`` … ``Desk(run=run)``
    if isinstance(value, ast.Call) and _is_partial(value, scope):
        if any(isinstance(a, ast.Starred) for a in value.args) or any(
            k.arg is None for k in value.keywords
        ):
            return None  # a spread: the places of the arguments are not known
        function = _called(value.args[0], scope)
        if function is None:
            return None
        return _Held(
            scope.resolve(value.args[0]),
            function,
            tuple(_applied_value(a, scope) for a in value.args[1:]),
            tuple((str(k.arg), _applied_value(k.value, scope)) for k in value.keywords),
        )
    function = _called(value, scope)
    if function is not None:
        return _Held(scope.resolve(value), function, (), ())
    return None


def _is_partial(call: ast.Call, scope: "_Scope") -> bool:
    """Whether ``call`` is ``functools.partial(g, …)`` with a function first."""
    return (
        bool(call.args)
        and not isinstance(call.args[0], ast.Starred)
        and scope.resolve(call.func) is functools.partial
    )


def _called(expr: ast.expr, scope: "_Scope") -> types.FunctionType | None:
    """The function ``expr`` names in ``scope``, when it is one a call of runs (not a class)."""
    target = scope.resolve(expr)
    if target is UNBOUND or isinstance(target, type) or _is_effect_class(target):
        return None
    if _is_control_class(target):
        return None
    return _function_of(target)


def _applied_value(argument: ast.expr, scope: "_Scope") -> Imported:
    """What an argument a ``partial`` applies denotes, read where it was written: the value when
    known, the expression itself when that body can read it (a call of a module-level function, a
    local it binds), else ``UNBOUND`` (a parameter of that body)."""
    value = _argument_value(argument, scope)
    if value is not UNBOUND:
        return value
    written = _written_argument(argument, scope)
    return UNBOUND if written is None else written


def _written_argument(argument: ast.expr, scope: "_Scope") -> "_WrittenArgument | None":
    """``argument`` kept as the expression it is, to be read where it was written — when the body
    that wrote it can read it: a call of a function it can name, or a local it binds.  None for
    anything else (a parameter of that body, an attribute of one)."""
    match argument:
        case ast.Call(func=func) if not _unknown(scope.resolve(func)):
            return _WrittenArgument(argument, scope)
        case ast.Name(id=name) if name in scope.local_values:
            return _WrittenArgument(argument, scope)
        case _:
            return None


def _unknown(value: "Imported") -> bool:
    """Whether a name's value is not known here: not bound, or bound only to the expression a
    caller wrote (``_WrittenArgument`` — read as a handler where it is placed, never as a value)."""
    return value is UNBOUND or isinstance(value, _WrittenArgument)


@dataclass(frozen=True)
class Binding:
    """A parameter bound to what the caller passed."""

    name: str
    value: Imported


@dataclass(frozen=True)
class ReceivedEffect:
    """A handler clause's effect parameter read inside the clause for ``cls``: the effect
    the clause received.  Performing it (``yield effect`` — a meter observing and passing
    the same effect outward) is a forwarded use of ``cls``: it leaves as the class that
    arrived (``pass_through``), answered further out."""

    cls: type


@dataclass(frozen=True)
class ReceivedField:
    """``effect.<attr>`` for a clause's received effect (``ReceivedEffect``): a field of
    the effect that arrived.  Performing it runs a Program the effect carried
    (``Try(program)`` → ``yield effect.program``); that Program was read where the
    effect was performed — carried with the effect class as carrier — so performing it
    here adds nothing."""

    cls: type
    attr: str


@dataclass(frozen=True)
class BuiltField:
    """A name a ``case Cls(attr=name)`` pattern takes out of a value ``Cls`` that declares
    ``attr`` in ``__doeff_runs_carried__`` (doeff-stream's ``Run.program``), read in a Program
    function that declares ``__doeff_runs_built__`` (``fold``): the Program the value carries.
    The function's declaration has it read where the value was built — carried by the effect
    the declaration names (``_Reader._runs_built``) — so performing it here adds nothing."""

    cls: type
    attr: str


class _IdentityKind(Enum):
    PROGRAM = "program"  # a Program argument: its function and bindings
    PROGRAM_SEQUENCE = "program-sequence"  # a tuple / list of Program arguments
    PROGRAM_ELEMENT = "program-element"  # one element of such a sequence, not known which
    LOCAL_FUNCTION = "local-function"  # a lambda / nested def, read where it was written
    WRITTEN_ARGUMENT = "written-argument"  # an argument kept as written, read as a handler where placed
    RECEIVED_FIELD = "received-field"  # a field of a clause's received effect
    BUILT_FIELD = "built-field"  # a field of a value taken apart where its builder is read
    INSTANCE = "instance"  # an instance of a class, by its class
    CONSTRUCTED_INSTANCE = "constructed-instance"  # one construction of a class, read where written
    CANDIDATES = "candidates"  # values a name may hold, read from a statically known tuple
    LITERAL = "literal"  # a constant (a string, a number, a tuple of them): by its value
    VALUE = "value"  # a frozen record, a tuple, a small dict ...: by its value (``_Valued``)
    OBJECT = "object"  # any other object, by id


@dataclass(frozen=True)
class _Place:
    """Where a node is written, named the same in every process that reads the module's tree: the
    module, the chunk (top-level definition) that holds it and its index in the walk of the chunk
    (``_ChunkedTree.place_of``)."""

    module: str
    chunk: int
    at: int


@dataclass(frozen=True)
class _Literal:
    """A constant value by what it is (``_literal_of``): the type's name and the value, a tuple's
    elements each so. A function read with an equal constant reads the same, so equal constants
    name one read — in this process and in another (the read-summary store names it so)."""

    value: object


# The types whose values are constants named by value (exactly these types — not a subclass).
_LITERAL_TYPES = (str, bytes, int, float, bool, complex)


def _literal_of(value: object) -> "_Literal | None":
    """``value`` as a constant named by value, or None when it is not one."""
    key = _literal_key(value)
    return None if key is None else _Literal(key)


def _literal_key(value: object) -> object:
    """The hashable key of a constant (None when ``value`` is not one)."""
    if type(value) in _LITERAL_TYPES:
        return (type(value).__name__, value)
    if type(value) is tuple:
        keys = tuple(_literal_key(each) for each in value)  # type: ignore[union-attr]
        return None if any(each is None for each in keys) else ("tuple", keys)
    return None


def _literal_value(key: object) -> object:
    """The constant a key names (``_literal_key``'s inverse)."""
    kind, value = key  # type: ignore[misc]
    if kind == "tuple":
        return tuple(_literal_value(each) for each in value)  # type: ignore[union-attr]
    return value


@dataclass(frozen=True, eq=False)
class _Valued:
    """A value compared by what it holds (``_valued_of``): a frozen record, a tuple, a frozenset, a
    small dict or a hashable mapping, a bound method, a type alias. A function read with an equal
    value reads the same (the reader reads it by value), so equal values name one read — and a value
    restored from a summary, rebuilt equal, names the read the value it stands for named. ``digest``
    is the hash taken when the value was met (a dict has none of its own)."""

    value: object
    digest: int

    def __eq__(self, other: object) -> bool:
        return (
            isinstance(other, _Valued)
            and self.digest == other.digest
            and type(self.value) is type(other.value)
            and bool(self.value == other.value)
        )

    def __hash__(self) -> int:
        return self.digest


def is_value_record(value: object) -> bool:
    """Whether ``value`` is an instance of a frozen dataclass that compares by its fields — made
    so by ``dataclass(frozen=True)``, or by its own ``__eq__`` and a ``__setattr__`` that refuses
    (``defrecord`` writes them itself)."""
    if isinstance(value, type) or not dataclasses.is_dataclass(value):
        return False
    cls = type(value)
    params = cls.__dataclass_params__  # type: ignore[attr-defined]
    if params.frozen and params.eq:
        return True
    return cls.__eq__ is not object.__eq__ and cls.__setattr__ is not object.__setattr__


# A dict compared by value holds at most this many entries (its hash is taken over them each time
# the reader names it; a larger one is a table the reader names by the object).
_DICT_BY_VALUE = 64


def is_hashable_mapping(value: object) -> bool:
    """Whether ``value`` is a mapping that is not a dict and hashes by its items (a frozen mapping)."""
    return (
        isinstance(value, Mapping)
        and not isinstance(value, dict)
        and type(value).__hash__ is not None
        and type(value).__hash__ is not object.__hash__
    )


# Immutable values of the standard library compared by value.
_VALUE_TYPES = (datetime.date, datetime.datetime, datetime.time, datetime.timedelta, datetime.timezone)


def _valued_of(value: object) -> "_Valued | None":
    """``value`` compared by value when it is one of the kinds ``_Valued`` names and hashable, else None."""
    kind = type(value)
    try:
        if kind is dict:
            if len(value) > _DICT_BY_VALUE:  # type: ignore[arg-type]
                return None
            return _Valued(value, hash((dict, frozenset(value.items()))))  # type: ignore[union-attr]
        if (
            kind in (tuple, frozenset, types.MethodType, types.GenericAlias, types.UnionType, *_VALUE_TYPES)
            or is_value_record(value)
            or is_hashable_mapping(value)
        ):
            return _Valued(value, hash(value))
    except TypeError:
        return None
    return None


@dataclass(frozen=True)
class _Identity:
    """A hashable identity for a bound value (bound objects need not be hashable).

    ``ident`` names a value written in a body by its ``_Place`` while a read-summary store is
    asked (``_READ_STORE`` — the store names reads across processes by it), else by the node's id;
    one place is one node, so within a process the two name the same values alike."""

    kind: _IdentityKind
    ident: "int | _Place | _Literal | _Valued"
    bindings: "_BindingsKey | None" = None


@dataclass(frozen=True)
class _KeyEntry:
    """One parameter of a ``_BindingsKey``."""

    name: str
    identity: _Identity


@dataclass(frozen=True)
class _BindingsKey:
    """What a function was read with — a function read with the same key is read once."""

    entries: frozenset[_KeyEntry] = frozenset()


@dataclass(frozen=True)
class _Bound:
    """The parameters of one function read with known arguments."""

    bindings: tuple[Binding, ...] = ()

    def get(self, name: str) -> Imported:
        """What ``name`` is bound to, or ``UNBOUND``."""
        for binding in self.bindings:
            if binding.name == name:
                return binding.value
        return UNBOUND

    def names(self) -> frozenset[str]:
        """The bound parameter names."""
        return frozenset(binding.name for binding in self.bindings)

    def without(self, names: frozenset[str]) -> "_Bound":
        """Drop names the body rebinds (they no longer hold what the caller passed)."""
        return _Bound(tuple(b for b in self.bindings if b.name not in names))

    def plus(self, other: "_Bound") -> "_Bound":
        """``other`` wins for a name bound in both."""
        mine = tuple(b for b in self.bindings if b.name not in other.names())
        return _Bound(mine + other.bindings)

    @functools.cached_property
    def key(self) -> _BindingsKey:
        """Cache key: a function read with the same bindings is read once.

        Built once per ``_Bound`` (the bindings are frozen, and a written value's identity
        names its scope's key — so rebuilding it walked every enclosing scope again on each
        read)."""
        return _BindingsKey(frozenset(_KeyEntry(b.name, _identity(b.value)) for b in self.bindings))

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """The places (by node) the written values bound here (Program arguments and constructed
        instances) were written at, with the places their own scopes were bound from — the chain of
        callers a written value came through (``_recurs``). A restored read's pending value
        (``_Pending``) gives the same places from its identity, so a body read under it stops the
        same recursion the real value would."""
        return frozenset().union(
            *(b.value.written for b in self.bindings if isinstance(b.value, _WRITTEN_VALUES)),
            # The functions a name may be (``_local_alternatives``) were written in a caller too.
            *(
                each.written
                for b in self.bindings
                if isinstance(b.value, _Candidates)
                for each in b.value.values
                if isinstance(each, _LocalFunction)
            ),
            *(_identity_written(b.value.identity) for b in self.bindings if isinstance(b.value, _Pending)),
        )


# The identity kinds of the values ``_Bound.written`` follows (``_WRITTEN_VALUES``).
_WRITTEN_KINDS = frozenset(
    {
        _IdentityKind.PROGRAM,
        _IdentityKind.PROGRAM_SEQUENCE,
        _IdentityKind.PROGRAM_ELEMENT,
        _IdentityKind.LOCAL_FUNCTION,
        _IdentityKind.CONSTRUCTED_INSTANCE,
        _IdentityKind.WRITTEN_ARGUMENT,
    }
)


def _identity_written(identity: _Identity) -> "frozenset[int | _Place]":
    """The places a written value's identity names: its own and those of the written values its
    scope was bound to — what ``written`` of the value it stands for holds."""
    if identity.kind not in _WRITTEN_KINDS:
        return frozenset()
    inner = identity.bindings.entries if identity.bindings is not None else frozenset()
    return frozenset({identity.ident}).union(*(_identity_written(entry.identity) for entry in inner))


_NO_BINDINGS = _Bound()


@dataclass(frozen=True, eq=False)
class _ProgramArg:
    """A parameter bound to a Program the caller built (``f(business())``,
    ``f(with_handlers([...], body))``): performing the parameter performs that
    expression where the caller wrote it (``scope``)."""

    expr: ast.expr
    scope: "_Scope"

    @property
    def filename(self) -> str:
        """The file the expression was written in."""
        return _module_source(self.scope.module).filename

    @property
    def place(self) -> ast.AST:
        """Where the caller wrote it."""
        return self.expr

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """Its place and the places its scope was bound from."""
        return self.scope.bound.written | {_written_at(self.place, self.scope)}


@dataclass(frozen=True, eq=False)
class _ProgramSeq:
    """A parameter bound to a tuple / list of Programs the caller built
    (``f(parts, #((serve-a) (serve-b)))`` — one body per port), or to a generator
    expression / list comprehension whose element builds one
    (``(sequence (gfor row rows (carrier-of row)))`` — doeff-traverse's ``sequence``).
    It is not a Program itself: what the callee takes out of it (``for p in ps`` /
    ``ps[i]``) is one of the elements, read where the caller wrote it (agora-redesign
    #1265; a comprehension)."""

    expr: ast.Tuple | ast.List | Comprehension
    scope: "_Scope"

    @functools.cached_property
    def elements(self) -> tuple[_ProgramArg, ...]:
        """Each element, as a Program argument written in the caller's scope — a
        comprehension's one element read with its own variables unknown."""
        match self.expr:
            case ast.GeneratorExp(elt=elt) | ast.ListComp(elt=elt):
                return (_ProgramArg(elt, self.scope.shadowing(_comprehension_names(self.expr))),)
            case ast.Tuple(elts=elts) | ast.List(elts=elts):
                return tuple(_ProgramArg(element, self.scope) for element in elts)

    @property
    def place(self) -> ast.AST:
        """Where the caller wrote it (its elements are written in the same scope)."""
        return self.expr

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """Its place and the places its scope was bound from."""
        return self.scope.bound.written | {_written_at(self.place, self.scope)}


@dataclass(frozen=True, eq=False)
class _ProgramAnyOf:
    """An element taken out of a ``_ProgramSeq`` where the reader cannot tell which (a
    loop variable, an index it cannot read): performing it performs each element, as
    performing a conditional performs both branches."""

    sequence: _ProgramSeq

    @property
    def written(self) -> "frozenset[int | _Place]":
        """The sequence's places."""
        return self.sequence.written


@dataclass(frozen=True, eq=False)
class _LocalFunction:
    """A lambda or a def nested in a body (``(fn [] (begin-query c))`` passed to a
    callee, ``attempt`` defined in a handler clause): calling it runs its body, read
    where it was written (``scope``) with its parameters bound to the call's arguments."""

    node: FunctionNode
    scope: "_Scope"

    @property
    def filename(self) -> str:
        """The file the function was written in."""
        return _module_source(self.scope.module).filename

    @property
    def place(self) -> ast.AST:
        """Where it was written."""
        return self.node

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """Its place and the places its scope was bound from."""
        return self.scope.bound.written | {_written_at(self.place, self.scope)}


@dataclass(frozen=True, eq=False)
class _WrittenArgument:
    """A parameter bound to the expression the caller wrote for it, when the reader cannot bind
    it to an object: a handler-list builder's (``(managed-launch [] adapter)`` — a list literal,
    a name the caller unpacked), a ``partial``'s argument, or a Program function's parameter
    annotated as something to call (``(host-turn (subscribed-event-handler bus …) …)``).  Where
    the parameter is placed in a handler list, the expression is read as a handler (list) in the
    caller's ``scope``; everywhere else its value is unknown (``_unknown``)."""

    expr: ast.expr
    scope: "_Scope"

    @property
    def filename(self) -> str:
        """The file the expression was written in."""
        return _module_source(self.scope.module).filename

    @property
    def place(self) -> ast.AST:
        """Where the caller wrote it."""
        return self.expr

    @functools.cached_property
    def written(self) -> "frozenset[int | _Place]":
        """Its place and the places its scope was bound from."""
        return self.scope.bound.written | {_written_at(self.place, self.scope)}


@dataclass(frozen=True, eq=False)
class _Candidates:
    """The values a name may hold, found by reading a pure Program function that picks them out
    of a tuple the module fixes (a record's tuple field — ``(next (gfor part rec.parts :if
    (isinstance part T) part.fn) None)``): the callables the tuple's elements hold.  A choice
    (``sequence`` False) is one of ``values``; a sequence (``tuple(…)`` of the picked elements)
    is walked by a callee, each element being one of ``values``.  Where the reader cannot decide
    which elements a test lets through it keeps all of them — an over-approximation, so what any
    candidate performs is read — and a value it cannot read makes the whole answer unknown."""

    values: tuple[Any, ...]
    sequence: bool = False

    def attribute(self, attr: str) -> "Imported":
        """``attr`` of each value (a value without it cannot be the one used)."""
        found = tuple(getattr(value, attr) for value in self.values if hasattr(value, attr))
        return _Candidates(_distinct(found))

    @functools.cached_property
    def ident(self) -> int:
        """Equal candidates are read once: the values' identities (a constant by value, so a value
        restored from a read summary names the same candidates; the values live as long as this does)."""
        return hash((self.sequence, tuple(_identity(value) for value in self.values)))


def _distinct(values: Iterable[Any]) -> tuple[Any, ...]:
    """``values`` without repeats of the same object, in order."""
    return tuple({id(value): value for value in values}.values())


_PROGRAM_VALUES =(_ProgramArg, _ProgramSeq, _ProgramAnyOf, _LocalFunction)
# The values ``_Bound.written`` follows: those, an instance whose construction is kept, and an
# argument kept as written.
_WRITTEN_VALUES = (*_PROGRAM_VALUES, _ConstructedInstance, _WrittenArgument)


def _programs_of(value: "_ProgramArg | _ProgramAnyOf") -> tuple[_ProgramArg, ...]:
    """The Programs performing ``value`` may run: itself, or each element it may be."""
    match value:
        case _ProgramAnyOf(sequence=sequence):
            return sequence.elements
        case _ProgramArg():
            return (value,)


def _passed_programs(value: Imported) -> tuple["_ProgramArg | _ProgramAnyOf", ...]:
    """The Programs a bound value hands the callee: a Program argument, an element taken
    out of a sequence (and each element it may be), or each element of a sequence."""
    match value:
        case _ProgramSeq(elements=elements):
            return elements
        case _ProgramAnyOf(sequence=sequence):
            return (value, *sequence.elements)
        case _ProgramArg():
            return (value,)
        case _:
            return ()


def _label_of(program: "_ProgramArg | _ProgramAnyOf") -> str:
    """How a carried Program is named in reports: the expression it was written as, or
    the sequence an element was taken out of."""
    match program:
        case _ProgramAnyOf(sequence=sequence):
            return f"an element of {ast.unparse(sequence.expr)}"
        case _ProgramArg(expr=expr):
            return ast.unparse(expr)


@dataclass(frozen=True)
class _EntryCall:
    """A call of a table's entry, as the reader follows it: the Program function and the call
    with the arguments a ``functools.partial`` entry puts in front (values the reader does not
    read — they bind no Program)."""

    target: Any
    function: types.FunctionType
    call: ast.Call


def _entry_call(entry: Any, call: ast.Call) -> _EntryCall | None:
    """``call`` of the table entry ``entry``: a Program function, or a ``functools.partial`` of
    one with positional arguments only — else None (not followed)."""
    if isinstance(entry, functools.partial):
        function = _function_of(entry.func)
        if function is None or entry.keywords:
            return None
        front = [ast.copy_location(ast.Constant(value=None), call) for _ in entry.args]
        shifted = ast.copy_location(
            ast.Call(func=call.func, args=[*front, *call.args], keywords=call.keywords), call
        )
        return _EntryCall(entry.func, function, shifted)
    function = _function_of(entry)
    return None if function is None else _EntryCall(entry, function, call)


def _table_values(held: Any) -> tuple[Any, ...]:
    """The entries of a table a module global holds (a tuple or list — its elements; a dict —
    its values), or () for anything else (a sequence of Programs written in a body is not a
    table: it is read where it was written)."""
    if isinstance(held, (tuple, list)):
        return tuple(held)
    if isinstance(held, dict):
        return tuple(held.values())
    return ()


def _element_of(sequence: Imported, index: ast.expr) -> Imported:
    """``sequence[index]`` for a sequence of Programs: the element at a constant index,
    or any element when the index is not a constant the reader can read."""
    if not isinstance(sequence, _ProgramSeq):
        return UNBOUND
    if isinstance(sequence.expr, Comprehension):
        return _ProgramAnyOf(sequence)  # every element is the one written element
    elements = sequence.elements
    match index:
        case ast.Constant(value=int() as position) if -len(elements) <= position < len(elements):
            return elements[position]
        case ast.Constant():
            return UNBOUND  # a constant outside the sequence (or not an index) names no element
        case _:
            return _ProgramAnyOf(sequence)


@dataclass(frozen=True)
class _ReadKey:
    """One function read with one set of bindings — the unit the reader caches and
    the unit a recursion check compares."""

    function: types.FunctionType
    bindings: _BindingsKey


def _identity(value: Imported) -> _Identity:
    """A hashable identity for a bound value (bound objects need not be hashable)."""
    written = _written_identity(value)
    if written is not None:
        return written
    literal = _literal_of(value)
    if literal is not None:
        return _Identity(_IdentityKind.LITERAL, literal)
    match value:
        case _Pending(identity=identity):
            return identity
        case ReceivedField():
            return _Identity(_IdentityKind.RECEIVED_FIELD, hash(value))
        case BuiltField():
            return _Identity(_IdentityKind.BUILT_FIELD, hash(value))
        case _Instance(cls=cls):
            return _Identity(_IdentityKind.INSTANCE, id(cls))
        case _Candidates(ident=ident):
            return _Identity(_IdentityKind.CANDIDATES, ident)
        case _:
            valued = _valued_of(value)
            if valued is not None:
                return _Identity(_IdentityKind.VALUE, valued)
            return _Identity(_IdentityKind.OBJECT, id(value))


def _written_identity(value: Imported) -> _Identity | None:
    """The identity of a value written in a caller's body (a Program, a sequence of them,
    an element of one, a local function): where it was written and the scope's bindings."""
    match value:
        case _ProgramArg(expr=expr, scope=scope):
            return _Identity(_IdentityKind.PROGRAM, _written_at(expr, scope), scope.bound.key)
        case _ProgramSeq(expr=expr, scope=scope):
            return _Identity(_IdentityKind.PROGRAM_SEQUENCE, _written_at(expr, scope), scope.bound.key)
        case _ProgramAnyOf(sequence=sequence):
            return _Identity(
                _IdentityKind.PROGRAM_ELEMENT,
                _written_at(sequence.expr, sequence.scope),
                sequence.scope.bound.key,
            )
        case _LocalFunction(node=node, scope=scope):
            return _Identity(_IdentityKind.LOCAL_FUNCTION, _written_at(node, scope), scope.bound.key)
        case _WrittenArgument(expr=expr, scope=scope):
            return _Identity(_IdentityKind.WRITTEN_ARGUMENT, _written_at(expr, scope), scope.bound.key)
        case _ConstructedInstance(construction=construction, scope=scope):
            # Two constructions of one type are two values: by where it was constructed.
            return _Identity(
                _IdentityKind.CONSTRUCTED_INSTANCE, _written_at(construction, scope), scope.bound.key
            )
        case _:
            return None


def _written_at(node: ast.AST, scope: "_Scope") -> "int | _Place":
    """The ``ident`` of a value written at ``node`` in ``scope``'s module: its place while a
    read-summary store is asked and the node has one, else its id (``_Identity``)."""
    if _READ_STORE.get() is None:
        return id(node)
    place = _place_of(node, scope.module)
    return id(node) if place is None else place


def _place_of(node: ast.AST, module: types.ModuleType) -> "_Place | None":
    """Where ``node`` is in ``module``'s tree as this process reads it (None when it is not one of
    its nodes — a node the reader made, or a module read another way)."""
    source = _MODULE_CACHE.get(module.__name__)
    if source is None or source.module is not module:
        return None
    return _definitions_place_of(source.definitions, node, module.__name__)


def _definitions_place_of(
    definitions: "_WholeTree | derived_cache._ChunkedTree", node: ast.AST, module: str
) -> "_Place | None":
    """Where ``node`` is in a module's tree as this process reads it: the whole tree's walk (chunk 0),
    or the chunk read so far that holds it (``_ChunkPlaces``)."""
    if isinstance(definitions, _WholeTree):
        return definitions.place_of(node, module)
    places = _CHUNK_PLACES.get(id(definitions))
    if places is None or places.tree is not definitions:
        places = _ChunkPlaces(definitions)
        _CHUNK_PLACES[id(definitions)] = places
    return places.place_of(node, module)


class _ChunkPlaces:
    """The place (chunk, index in the walk of its top-level definition) of the nodes of the chunks of a
    cached tree read so far -- the same in every process that reads the tree, and one place per node,
    so a value written at it is named by it across processes (``_identity``).

    Only the chunks whose lines hold the node's line are walked (a node without a line has no place):
    before, a node with no place walked every chunk read so far -- 13,000 - 25,000 lookups made
    14 - 17 s of a closure check that keeps nothing."""

    def __init__(self, tree: "derived_cache._ChunkedTree") -> None:
        self.tree = tree
        self._mut_places: dict[int, tuple[int, int]] = {}
        self._mut_indexed: set[int] = set()

    def place_of(self, node: ast.AST, module: str) -> "_Place | None":
        """Where ``node`` is among the chunks read so far; None for a node outside them (a statement
        at module level, a node the reader made)."""
        found = self._mut_places.get(id(node))
        if found is None:
            line = getattr(node, "lineno", None)
            if line is None:
                return None
            for number, chunk in self.tree.loaded().items():
                definitions = chunk.definitions
                if number in self._mut_indexed or not definitions or not _holds_line(definitions[0], line):
                    continue
                self._mut_indexed.add(number)
                self._mut_places.update((id(each), (number, at)) for at, each in enumerate(ast.walk(definitions[0])))
                found = self._mut_places.get(id(node))
                if found is not None:
                    break
            else:
                return None
        return _Place(module, found[0], found[1])


# The places of the nodes of each cached tree a written value was named in (``_definitions_place_of``).
_CHUNK_PLACES: dict[int, _ChunkPlaces] = {}


@dataclass(frozen=True, eq=False)
class _Pending:
    """A value written in a body that a read restored from its summary binds (``_READ_STORE``),
    named by its identity: it stands in a restored call's bindings, so the call names the same
    read as the real value would; ``resolve`` reads the body it was written in again to give the
    real value, for a callee that has to be read itself."""

    identity: _Identity
    resolve: Callable[[], Imported]
    # The name the store gave the value (its own type — ``_read_summaries``): what the store names
    # a read that binds this pending value by, as it named the read that wrote it.
    portable: object


class ReadStore(typing.Protocol):
    """Where the reader keeps what it read across processes (``_read_summaries``): asked by
    ``_Reader.facts`` before a function is read, told what is read, and told where a read's facts
    depend on the order the reader went (those are not kept). The reader asks it only while one is
    set (``reading_with``) — the result cache sets it around an analysis it will store."""

    def restore(self, reader: "_Reader", key: "_ReadKey", function: types.FunctionType, bound: "_Bound") -> "_Facts | None": ...

    def materialized(self, reader: "_Reader", key: "_ReadKey", bound: "_Bound") -> "_Bound": ...

    def reading(
        self, reader: "_Reader", key: "_ReadKey", function: types.FunctionType, bound: "_Bound", facts: "_Facts"
    ) -> contextlib.AbstractContextManager[None]: ...

    def reused(self, reader: "_Reader", key: "_ReadKey") -> None: ...

    def order_dependent(self) -> None: ...

    def handler_probed(self, key: object, module: types.ModuleType | None, *, again: bool) -> None: ...

    def read_emits(self, read: "Callable[[], ProgramEffects]") -> "ProgramEffects": ...


# The read-summary store asked while an analysis is read (None = none: every function is read).
_READ_STORE: contextvars.ContextVar[ReadStore | None] = contextvars.ContextVar(
    "doeff_effect_analyzer_read_store", default=None
)


@contextlib.contextmanager
def reading_with(store: ReadStore | None) -> Iterator[None]:
    """Read with ``store`` asked (``None``: with none).

    A pending value a restored read binds is read again where it was written (``ReadStore.materialized``),
    and the read it was written in may bind one of its own: a chain of callers read again, as deep as
    the chain of calls it came down, each level a few more frames than a read in full takes. The
    recursion limit is raised to ``_STORE_RECURSION_LIMIT`` while a store is asked."""
    token = _READ_STORE.set(store)
    limit = sys.getrecursionlimit()
    if store is not None and limit < _STORE_RECURSION_LIMIT:
        sys.setrecursionlimit(_STORE_RECURSION_LIMIT)
    try:
        yield
    finally:
        sys.setrecursionlimit(limit)
        _READ_STORE.reset(token)


# The recursion limit while a read-summary store is asked (``reading_with``).
_STORE_RECURSION_LIMIT = 20_000


def _order_dependent() -> None:
    """Tell the store that the reads under way see something that depends on the order the reader
    went (a read reached again while it is read, a handler installed inside its own clause)."""
    store = _READ_STORE.get()
    if store is not None:
        store.order_dependent()


def _handler_probed(key: object, module: types.ModuleType | None, *, again: bool) -> None:
    """Tell the store that a handler (its function, or the dispatcher ``key`` written in
    ``module``) was looked up among the handlers being read (``handler_effects._READING``):
    what the reads under way find depends on whether it is there, and ``again`` = it is (the
    handler is installed inside its own clause)."""
    store = _READ_STORE.get()
    if store is not None:
        store.handler_probed(key, module, again=again)


def read_emits(read: "Callable[[], ProgramEffects]") -> "ProgramEffects":
    """A clause's emits, read by ``read`` (the store, when one is asked, notes what it read)."""
    store = _READ_STORE.get()
    return read() if store is None else store.read_emits(read)


@dataclass(frozen=True)
class _Resolution:
    """What one expression resolved to in one scope (``_Scope.resolve``'s memo entry).
    ``value`` is whatever the expression denotes — any object, as ``resolve`` answers."""

    expr: ast.expr
    value: Any  # the denoted object: a module global, class, function or reader value


@dataclass(frozen=True)
class _Scope:
    """Name resolution inside one function body (and the functions it is nested in)."""

    module: types.ModuleType
    local_names: frozenset[str]
    local_calls: dict[str, ast.Call]
    local_imports: dict[str, tuple[str, str | None]] = field(default_factory=dict)
    # A local bound exactly once → the expression bound (``x = yield f()`` → the Yield).
    local_values: dict[str, ast.expr] = field(default_factory=dict)
    local_functions: dict[str, FunctionNode] = field(default_factory=dict)
    # A local bound by exactly one ``for`` (and nothing else) → what the loop walks.
    local_elements: dict[str, ast.expr] = field(default_factory=dict)
    # A local assigned on several paths, none reading it (Hy's ``match`` / ``cond`` as an
    # expression: ``_hy_anon_1 = …`` once per branch) → every value it may hold.
    local_choices: dict[str, tuple[ast.expr, ...]] = field(default_factory=dict)
    # A local first bound on each path it is bound on and then only rebound to a call that
    # wraps it (``prog = h(prog)`` — handlers put back around a Program) → those first values.
    local_rewraps: dict[str, tuple[ast.expr, ...]] = field(default_factory=dict)
    # A local bound by one destructuring assignment and nothing else → where it was unpacked from.
    local_unpacked: dict[str, _Unpacked] = field(default_factory=dict)
    # A local bound only by ``for`` loops that unpack each element of what they walk (``for kind,
    # fold in TABLE``) → each loop's walked expression and the local's place in each element.
    local_rows: dict[str, tuple[_Unpacked, ...]] = field(default_factory=dict)
    # A parameter with a type annotation that the body does not rebind → the annotation (the
    # contract a ``defk`` writes from its ``:pre`` — ``answers: 'tuple[HttpRespond, ...]'``).
    local_declared: dict[str, ast.expr] = field(default_factory=dict)
    # A local bound once whose value the body checks with ``assert isinstance(name, T)`` → ``T`` (the
    # check doeff-hy's typed bind writes: ``(<- desk AdoptDesk (Ask AdoptDesk))``).  Read only for the
    # type of the place a carried handler comes from (``declared_builders``).
    local_asserted: dict[str, ast.expr] = field(default_factory=dict)
    # A name one ``case Cls(…)`` pattern captures and nothing else binds → the pattern's class
    # and the field it takes (a keyword, or a position in ``__match_args__``).
    local_patterns: dict[str, "_Captured"] = field(default_factory=dict)
    # The body of a Program function that declares ``__doeff_runs_built__`` (``fold``): a field
    # its patterns take out of a value it runs is a ``BuiltField``.
    reads_built: bool = False
    bound: _Bound = _NO_BINDINGS
    # What each expression resolved to in this scope, by id(expr).  Resolution
    # reads only the frozen fields above and the module's globals, so a scope answers the
    # same expression the same way; the reader asks about 4 times per expression (#1592).
    # ``init=False`` so ``dataclasses.replace`` (another ``bound``) starts empty; the expr is
    # kept beside the value so a reused id never answers for another node.
    _resolved: "dict[int, _Resolution]" = field(
        default_factory=dict, init=False, compare=False, repr=False
    )

    def resolve(self, expr: ast.expr) -> Any:
        """The object a Name / Attribute chain denotes (rooted at a module global, at a
        name the function imports itself, or at a bound parameter), or ``UNBOUND``."""
        known = self._resolved.get(id(expr))
        if known is not None and known.expr is expr:
            return known.value
        value = self._resolve_expr(expr)
        self._resolved[id(expr)] = _Resolution(expr, value)
        return value

    def _resolve_expr(self, expr: ast.expr) -> Any:
        """``resolve`` without the memo (the reading itself)."""
        if isinstance(expr, ast.Name):
            return self._resolve_name(expr.id)
        if isinstance(expr, ast.Attribute):
            base = self.resolve(expr.value)
            if isinstance(base, ReceivedEffect):
                return ReceivedField(base.cls, expr.attr)
            if isinstance(base, _INSTANCES):
                return _instance_attribute(base, expr.attr)
            if isinstance(base, _Candidates):
                return base.attribute(expr.attr)
            if not _unknown(base) and hasattr(base, expr.attr):
                return getattr(base, expr.attr)
        if isinstance(expr, ast.Call):
            return self._imported_module(expr)
        if isinstance(expr, ast.NamedExpr):
            # ``(m := __import__(...)).open_bind`` — doeff-hy's bind names what it reaches.
            return self.resolve(expr.value)
        if isinstance(expr, ast.Subscript):
            base = self.resolve(expr.value)
            if isinstance(base, type) and getattr(base, "__parameters__", ()):
                # ``CreatePromise[T]`` — a generic class written with its type argument: the
                # call builds the same class (the argument is a type, not an element index).
                return base
            # ``ports[0]`` — an element of a sequence of Programs the caller passed.
            return _element_of(base, expr.slice)
        return UNBOUND

    def _imported_module(self, call: ast.Call) -> Any:
        """``__import__("pkg.mod", fromlist=...)`` → the module ``pkg.mod`` (the form
        doeff-hy's expansions use to reach a helper without an import statement).
        Without ``fromlist`` ``__import__`` answers the top package, so only that form is read."""
        if self.resolve(call.func) is not __import__ or not call.args:
            return UNBOUND
        name = call.args[0]
        has_fromlist = any(item.arg == "fromlist" for item in call.keywords)
        if not (isinstance(name, ast.Constant) and isinstance(name.value, str)) or not has_fromlist:
            return UNBOUND
        return importlib.import_module(name.value)

    def _resolve_name(self, name: str) -> Any:
        if name in self.local_imports:
            return _import_binding(*self.local_imports[name])
        bound = self.bound.get(name)
        if bound is not UNBOUND:
            return bound
        local = self._local_value(name)
        if local is not UNBOUND:
            return local
        if name in self.local_names:
            return self._local_instance(name)
        for table in (vars(self.module), _builtins_of(self.module)):
            if name in table:
                return table[name]
        return UNBOUND

    def _built_field(self, name: str) -> Imported:
        """``case Run(program=program)`` in a body that declares ``__doeff_runs_built__`` → the
        ``BuiltField`` the pattern takes out (the field ``Run`` declares in
        ``__doeff_runs_carried__``); anything else → ``UNBOUND``."""
        captured = self.local_patterns.get(name)
        if not self.reads_built or captured is None:
            return UNBOUND
        cls = self.resolve(captured.cls)
        if not isinstance(cls, type) or _is_effect_class(cls):
            return UNBOUND
        attr = captured.field
        if isinstance(attr, int):
            names = getattr(cls, "__match_args__", ())
            if attr >= len(names):
                return UNBOUND
            attr = names[attr]
        effects = importlib.import_module("doeff_core_effects._effects")
        return BuiltField(cls, attr) if attr in effects.runs_carried_of(cls) else UNBOUND

    def _local_element(self, name: str) -> Imported:
        """An element of a sequence of Programs a local holds: the variable of a loop
        over one (any element), or a local bound once to ``ports[i]``."""
        walked = self.local_elements.get(name)
        if walked is not None:
            sequence = self.resolve(walked)
            return _ProgramAnyOf(sequence) if isinstance(sequence, _ProgramSeq) else UNBOUND
        value = self.local_values.get(name)
        if isinstance(value, ast.Subscript) and not _reads_itself(value, name):
            element = self.resolve(value)
            return element if isinstance(element, (_ProgramArg, _ProgramAnyOf)) else UNBOUND
        return UNBOUND

    def _picked_value(self, name: str) -> Imported:
        """A local bound once to the answer of a pure Program function (``(<- admit (admit-of
        answerers))``): what that function returns, read with this call's arguments
        (``_returned_values``) — else ``UNBOUND``."""
        value = self.local_values.get(name)
        if value is None or _reads_itself(value, name):
            return UNBOUND
        wrapper = _bind_expression(value, self)
        operand = None if wrapper is None else _opening(wrapper, self)
        if operand is None or not isinstance(operand.operand, ast.Call) or operand.absent is not None:
            return UNBOUND
        call = operand.operand
        target = self.resolve(call.func)
        function = None if _unknown(target) or isinstance(target, type) else _function_of(target)
        return UNBOUND if function is None else _returned_values(function, call, self)

    def _chosen_program(self, name: str) -> Imported:
        """A local bound once to a conditional either branch of which builds a Program
        (``body = a() if c else b()`` — Hy's ``(val body (if c (a) (b)))``): that Program, written
        here — performed or handed on, it is read as both branches, as the conditional itself is.
        A conditional holding what a ``yield`` / ``await`` answered (``x = (yield a()) if c else
        (yield b())``, doeff-hy's bind expression ``b.value if … else (yield b)``) holds an answer,
        not a Program, and is not followed."""
        value = self.local_values.get(name)
        if (
            not isinstance(value, ast.IfExp)
            or _reads_itself(value, name)
            or _holds_an_answer(value)
        ):
            return UNBOUND
        key = (id(self), name)
        choosing = _CHOOSING.get()
        if key in choosing:
            return UNBOUND  # a conditional reached again through its own branches
        token = _CHOOSING.set(choosing | {key})
        try:
            builds = _is_program_expr(value, self)
        finally:
            _CHOOSING.reset(token)
        if not builds:
            return UNBOUND
        program = _ProgramArg(value, self)
        return UNBOUND if _recurs(program) else program

    def _local_value(self, name: str) -> Imported:
        """What a local the reader follows holds: an element of a sequence of Programs, the
        received effect or a field of it, a field a pattern takes out of a built value
        (``BuiltField``), or a function defined in the body (or returned by a
        function the body calls at once) — else ``UNBOUND``."""
        if name in self.local_functions:
            return _LocalFunction(self.local_functions[name], self)
        returned = self._returned_at_once(name)
        if returned is not UNBOUND:
            return returned
        picked = self._picked_value(name)
        if picked is not UNBOUND:
            return picked
        element = self._local_element(name)
        if element is not UNBOUND:
            return element
        chosen = self._chosen_program(name)
        if chosen is not UNBOUND:
            return chosen
        alias = self._received_alias(name)
        if alias is not UNBOUND:
            return alias
        received = self._received_field(name)
        return received if received is not UNBOUND else self._built_field(name)

    def _returned_at_once(self, name: str) -> Imported:
        """A local bound once to a call of a def of the body that takes nothing and only
        returns at its end (``nested = _hy_anon_9()`` — Hy's ``((fn [] … nested))``):
        the function that def returns — a def of its own body by name, a lambda, or a name
        its own body binds the same way (a ``defhandler``: its builder is called at once
        inside the definition's wrapper) — read in that def's scope, which is this scope's
        child: the answer depends on this scope's bindings and is not kept beyond it.
        doeff-hy writes a definition (``defk`` / ``deftest`` / ``defhandler``) and a
        ``handle`` in a function body this way, so the helpers its expansion imports stay
        local to the wrapper; any other shape (a
        wrapper taking arguments, several returns, a name bound twice) is left unresolved."""
        match self.local_values.get(name):
            case ast.Call(func=ast.Name(id=callee), args=[], keywords=[]) if callee != name:
                wrapper = self.local_functions.get(callee)
            case _:
                return UNBOUND
        if not _returns_once_at_end(wrapper):
            return UNBOUND
        inner = _scope_of(wrapper, self.module, parent=self)
        match wrapper.body[-1]:
            case ast.Return(value=ast.Lambda() as returned):
                return _LocalFunction(returned, inner)
            case ast.Return(value=ast.Name(id=defined)) if defined in inner.local_functions:
                return _LocalFunction(inner.local_functions[defined], inner)
            case ast.Return(value=ast.Name(id=defined)) if _calls_its_own_def(wrapper, defined):
                # ``defhandler`` in a function body: its own builder is called at once inside
                # the wrapper too — read one def further in (never back out: the def is the wrapper's own).
                return inner._returned_at_once(defined)
            case _:
                return UNBOUND

    def declared_effects(self, name: str) -> tuple[type, ...]:
        """The effect classes a name the reader cannot otherwise resolve is declared to hold:
        a parameter the caller's argument does not bind, annotated with effect classes, or the
        variable of a loop over such a parameter annotated as a sequence of them
        (``(for [answer answers] (<- answer))`` with ``answers: tuple[HttpRespond, ...]``)."""
        if name in self.local_declared and self.bound.get(name) is UNBOUND:
            return _declared_effect_classes(self.local_declared[name], self.module, element=False)
        match self.local_elements.get(name):
            case ast.Name(id=walked) if walked in self.local_declared and self.bound.get(walked) is UNBOUND:
                return _declared_effect_classes(self.local_declared[walked], self.module, element=True)
            case _:
                return ()

    def table_entries(self, expr: ast.expr) -> tuple[Any, ...]:
        """The values ``expr`` may denote when it takes an entry out of a table held by a module
        global (a tuple, list or dict built at import time): ``fold`` of ``for kind, fold in
        FOLDERS`` (that place of each row), ``f`` of ``for f in STEPS`` (each element), and
        ``TABLE[key]`` (the entry under a constant key, else every entry) — or () when it does
        not, or when a row has another shape."""
        match expr:
            case ast.Name(id=name) if name in self.local_rows:
                found: list[Any] = []
                for place in self.local_rows[name]:
                    rows = _table_values(self.resolve(place.value))
                    if not rows or not all(
                        isinstance(row, (tuple, list)) and len(row) == place.count for row in rows
                    ):
                        return ()
                    found.extend(row[place.index] for row in rows)
                return tuple(found)
            case ast.Name(id=name) if name in self.local_elements:
                return _table_values(self.resolve(self.local_elements[name]))
            case ast.Subscript(value=table, slice=key):
                held = self.resolve(table)
                if (
                    isinstance(held, dict)
                    and isinstance(key, ast.Constant)
                    and key.value in held
                ):
                    return (held[key.value],)
                return _table_values(held)
            case _:
                return ()

    def shadowing(self, names: frozenset[str]) -> "_Scope":
        """This scope with ``names`` bound to values the reader cannot see (a comprehension's
        own variables): they no longer resolve to a local, a parameter or a module global."""
        return replace(
            self,
            local_names=self.local_names | names,
            local_calls=_unshadowed(self.local_calls, names),
            local_imports=_unshadowed(self.local_imports, names),
            local_values=_unshadowed(self.local_values, names),
            local_functions=_unshadowed(self.local_functions, names),
            local_elements=_unshadowed(self.local_elements, names),
            local_choices=_unshadowed(self.local_choices, names),
            local_rewraps=_unshadowed(self.local_rewraps, names),
            local_unpacked=_unshadowed(self.local_unpacked, names),
            local_rows=_unshadowed(self.local_rows, names),
            local_declared=_unshadowed(self.local_declared, names),
            local_asserted=_unshadowed(self.local_asserted, names),
            bound=self.bound.without(names),
        )

    def reaching(self, name: str) -> tuple[ast.expr, ...]:
        """The expressions the local ``name`` may hold when it is only a choice or an alias: the
        values assigned on each path of a ``match`` / ``cond`` used as an expression
        (``local_choices``), and what a name bound once to another such name stands for
        (``ask`` in ``(val ask (match …))``) — followed through the whole chain of names until it
        ends, each end once.  A name bound to anything else (one value that is no name) has none
        to give here: ``()``, and the caller reads it as it reads any local (``local_values``).
        The one place a handler's body, a yielded name and a name handed to an install read it
        from, so a wrapper (``on-raise``, ``with-handlers``, ``absent-as``) needs no case of its own."""
        def chain(local: str) -> bool:
            return local in self.local_choices or isinstance(
                self.local_values.get(local), ast.Name
            )

        def follow(local: str, seen: frozenset[str]) -> tuple[ast.expr, ...]:
            if local in seen:
                return ()
            heads = self.local_choices.get(local) or (self.local_values[local],)
            return tuple(
                end
                for head in heads
                for end in (
                    follow(head.id, seen | {local})
                    if isinstance(head, ast.Name) and chain(head.id)
                    else (head,)
                )
            )

        return follow(name, frozenset()) if chain(name) else ()

    def aliases(self, name: str, param: str) -> bool:
        """Whether the local ``name`` is an alias of the parameter ``param``: every assignment of
        it in this body is ``param`` itself (``effect = _doeff_effect`` — what doeff-hy's ``handle`` /
        ``defhandler`` writes at the head of a clause that uses the effect under the writer's own
        name, once per clause).  A local assigned anything else as well (a rebound alias) is not
        one, and an alias of an alias is not followed."""
        values = (
            (self.local_values[name],)
            if name in self.local_values
            else self.local_choices.get(name, ())
        )
        return name != param and bool(values) and all(_is_name_of(value, param) for value in values)

    def _received_alias(self, name: str) -> Imported:
        """A local that aliases the parameter bound to the effect a clause received
        (``aliases``): that effect — the writer's ``effect`` read like the parameter itself."""
        for binding in self.bound.bindings:
            if isinstance(binding.value, ReceivedEffect) and self.aliases(name, binding.name):
                return binding.value
        return UNBOUND

    def _received_field(self, name: str) -> Imported:
        """A local holding a field of the received effect: bound once to
        ``effect.<attr>`` (``program = effect.program`` — what ``defhandler`` expands a
        clause's field pattern to), or first bound to it and then only wrapped in
        handlers (``prog = effect.program`` … ``prog = h(prog)`` — ``try_handler``
        puts the inner handlers back around the Program it received).  A first value may
        also be the Program a declared function field builds (``prog = effect.f(item)`` —
        doeff-traverse's ``sequential``), and a local first bound on
        several paths holds a field only when every first value does."""
        if name in self.local_values:
            seeds: tuple[ast.expr, ...] = (self.local_values[name],)
        else:
            seeds = self.local_rewraps.get(name, ())
        fields = [self._seed_field(seed, name) for seed in seeds]
        if not fields or any(found is UNBOUND for found in fields):
            return UNBOUND
        return fields[0]

    def _seed_field(self, seed: ast.expr, name: str) -> Imported:
        """``effect.<attr>`` → that field; ``effect.<attr>(…)`` for a function field the
        effect declares in ``__doeff_runs_carried__`` → that field (the Program it builds is
        read where the effect was performed); anything else → ``UNBOUND``."""
        if _reads_itself(seed, name):
            return UNBOUND
        match seed:
            case ast.Attribute():
                found = self.resolve(seed)
                return found if isinstance(found, ReceivedField) else UNBOUND
            case ast.Call(func=func):
                built = self.resolve(func)
                return built if _builds_carried(built) else UNBOUND
            case _:
                return UNBOUND

    def _local_instance(self, name: str) -> Any:
        """``runtime = SomeClass(...)`` → the ``_ConstructedInstance`` of that construction in this
        scope (its methods, and its fields — ``_constructed_field``).  The boundary where the two
        kinds of instance part: a construction reached again through its own scope (a function
        handing what it built to itself) is an ``_Instance`` by its class alone — keeping it, its
        reading would never end (as ``_recurs``)."""
        value = self.local_values.get(name)
        if not isinstance(value, ast.Call):
            return UNBOUND
        if _reads_itself(value, name):
            return UNBOUND
        cls = self.resolve(value.func)
        if (
            isinstance(cls, type)
            and cls.__module__ != "builtins"
            and not _is_effect_class(cls)
            and not _is_control_class(cls)
        ):
            if _written_at(value, self) in self.bound.written:
                return _Instance(cls)
            return _ConstructedInstance(cls, value, self)
        return UNBOUND


def _returns_once_at_end(node: FunctionNode | None) -> TypeGuard[ast.FunctionDef]:
    """Whether ``node`` is a plain def that takes nothing, is not decorated, does not yield
    and returns a value only by its last statement — what Hy compiles ``((fn [] … x))`` to."""
    if not isinstance(node, ast.FunctionDef) or node.decorator_list or _is_generator(node):
        return False
    arguments = node.args
    if arguments.posonlyargs or arguments.args or arguments.kwonlyargs:
        return False
    if arguments.vararg or arguments.kwarg:
        return False
    match node.body[-1]:
        case ast.Return(value=ast.expr()) as last:
            pass
        case _:
            return False
    return not any(isinstance(n, ast.Return) and n is not last for n in _body_nodes(node))


def _calls_its_own_def(wrapper: ast.FunctionDef, name: str) -> bool:
    """Whether ``wrapper`` binds ``name`` once, to a call of a def written in its own body."""
    facts = _body_facts(wrapper)
    match facts.values.get(name):
        case ast.Call(func=ast.Name(id=callee), args=[], keywords=[]):
            return callee in facts.local_functions
        case _:
            return False


def _holds_an_answer(value: ast.expr) -> bool:
    """Whether ``value`` takes what a ``yield`` / ``await`` answered (``(yield f())``, doeff-hy's
    bind expression): a local bound to it holds an answer, not the Program it was asked with."""
    return any(isinstance(node, (ast.Yield, ast.YieldFrom, ast.Await)) for node in ast.walk(value))


# The once-bound conditionals being resolved, by scope and local (``_Scope._chosen_program``): one
# reached again through its own branches is not read again (it would never end).
_CHOOSING: contextvars.ContextVar[frozenset[tuple[int, str]]] = contextvars.ContextVar(
    "_CHOOSING", default=frozenset()
)


def _partial_applied(call: ast.Call, scope: _Scope) -> ast.Call:
    """``call`` of a local bound once to ``functools.partial(f, a, …, k=v)`` (``mark =
    partial(swept, cause, …)`` — Hy's ``(val mark (partial swept cause …))``) as the call of ``f``
    it makes: ``f(a, …, <call's arguments>, k=v, <call's keywords>)`` — a keyword of the call
    replaces the partial's.  The partial's arguments are written in this body, so they are read
    here as written (a table entry's are not — ``_entry_call``).  Any other call → itself."""
    seen: set[str] = set()
    while isinstance(call.func, ast.Name) and call.func.id not in seen:
        seen.add(call.func.id)
        made = scope.local_calls.get(call.func.id)
        if (
            made is None
            or not made.args
            or isinstance(made.args[0], ast.Starred)
            or scope.resolve(made.func) is not functools.partial
        ):
            break
        replaced = {keyword.arg for keyword in call.keywords if keyword.arg is not None}
        kept = [keyword for keyword in made.keywords if keyword.arg not in replaced]
        call = ast.copy_location(
            ast.Call(
                func=made.args[0],
                args=[*made.args[1:], *call.args],
                keywords=[*kept, *call.keywords],
            ),
            call,
        )
    return call


def _is_name_of(value: ast.expr, name: str) -> bool:
    """Whether ``value`` is the bare name ``name``."""
    return isinstance(value, ast.Name) and value.id == name


def _builtins_of(module: types.ModuleType) -> dict[str, Any]:
    builtins = vars(module).get("__builtins__")
    if isinstance(builtins, dict):
        return builtins
    if isinstance(builtins, types.ModuleType):
        return vars(builtins)
    return {}


_MISSING = object()


def _instance_attribute(instance: _AnyInstance, attr: str) -> Imported:
    """``x.attr`` of an instance, by its kind: a constructed one's dataclass field first
    (``_constructed_field``), else what its class gives (``_class_attribute``)."""
    match instance:
        case _ConstructedInstance():
            filled = _constructed_field(instance, attr)
            return filled if filled is not UNBOUND else _class_attribute(instance, attr)
        case _Instance():
            return _class_attribute(instance, attr)


def _class_attribute(instance: _AnyInstance, attr: str) -> Imported:
    """A method (or class attribute) of the instance's class, or what ``__init__``
    assigns to ``self.<attr>`` (``self._handler = self.handle``)."""
    static = inspect.getattr_static(instance.cls, attr, _MISSING)
    if isinstance(static, (staticmethod, classmethod)):
        return static.__func__
    if static is not _MISSING and not isinstance(static, types.MemberDescriptorType):
        return static
    return _assigned_in_init(instance, attr)


def _constructed_field(instance: _ConstructedInstance, attr: str) -> Imported:
    """The dataclass field ``attr`` of a constructed instance: what the construction wrote for it,
    read in the body that wrote it (``_argument_value``) — ``UNBOUND`` when ``attr`` is no field,
    or the construction leaves it to its default (the default is read as before, never as what one
    construction wrote)."""
    if not dataclasses.is_dataclass(instance.cls):
        return UNBOUND
    if attr not in {each.name for each in dataclasses.fields(instance.cls)}:
        return UNBOUND
    written = _filled(instance.cls, instance.construction, attr)
    return UNBOUND if written is None else _argument_value(written, instance.scope)


def _filled(cls: type, construction: ast.Call, attr: str) -> ast.expr | None:
    """The expression ``construction`` fills the field ``attr`` with (by keyword, or by its place
    among the constructor's parameters) — None when it leaves it to its default."""
    for keyword in construction.keywords:
        if keyword.arg is not None and _mangle(keyword.arg) == attr:
            return keyword.value
    try:
        params = list(inspect.signature(cls).parameters)
    except (TypeError, ValueError):
        return None
    leading = itertools.takewhile(lambda a: not isinstance(a, ast.Starred), construction.args)
    for name, argument in zip(params, leading, strict=False):
        if name == attr:
            return argument
    return None


def _assigned_in_init(instance: _AnyInstance, attr: str) -> Imported:
    """What ``__init__`` assigns to ``self.<attr>``, read with ``self`` bound to the instance."""
    init = inspect.getattr_static(instance.cls, "__init__", _MISSING)
    init_function = _function_of(init) if init is not _MISSING else None
    located = _locate(init_function, _NO_BINDINGS) if init_function is not None else None
    if located is None or isinstance(located, Unresolved) or not _positional_params(located.node):
        return UNBOUND
    self_name = _positional_params(located.node)[0]
    scope = _scope_of(
        located.node, located.scope.module, bound=_Bound((Binding(self_name, instance),))
    )
    for child in _body_nodes(located.node):
        for assignment in _assignments(child):
            match assignment:
                case _Assignment(
                    target=ast.Attribute(value=ast.Name(id=owner), attr=name), value=value
                ) if owner == self_name and name == attr:
                    return scope.resolve(value)
                case _:
                    continue
    return UNBOUND


@dataclass(frozen=True)
class _Call:
    """A Program function called (performed) from a body, with the arguments it was given."""

    function: types.FunctionType
    bound: _Bound
    location: Location


@dataclass(frozen=True)
class _Carried:
    """A Program handed to ``carrier`` (its facts, read where it was written)."""

    carrier: Any
    body: "_Facts"
    label: str
    location: Location


@dataclass(frozen=True)
class _BuiltIn:
    """The carried values built in one function, and the functions it calls (in the order they are
    written) to read next."""

    carried: list[_Carried]
    calls: tuple[tuple[types.FunctionType, _Bound], ...]


@dataclass(frozen=True)
class _HandledFacts:
    """A Program run under handlers installed in the body (read before following calls)."""

    handlers: tuple[HandlerEffects, ...]
    body: "_Facts"
    text: str
    location: Location


@dataclass
class _Facts:
    """What one function body does, before following calls."""

    # (effect class, where, forwarded — the received effect passed on, see ``EffectUse``)
    effects: list[tuple[type, Location, bool]] = field(default_factory=list)
    calls: list[_Call] = field(default_factory=list)
    carried: list[_Carried] = field(default_factory=list)
    unresolved: list[tuple[str, str, Location]] = field(default_factory=list)
    handled: list[_HandledFacts] = field(default_factory=list)
    # Program arguments (from the caller) this body performs — a callee that runs the
    # Program it is given is read as running it, not as carrying it. By identity, with the value
    # it names (a read-summary store names it again in another process — ``_read_summaries``).
    performed_arguments: dict[_Identity, Imported] = field(default_factory=dict)
    # Effect classes declared in ``__doeff_optional_effects__`` on this function.
    optional_effects: frozenset[type] = frozenset()


def _positional_params(function: FunctionNode) -> list[str]:
    """Positional parameter names, in order (``self`` first for a method)."""
    return [arg.arg for arg in (*function.args.posonlyargs, *function.args.args)]


def _scope_of(
    function: FunctionNode,
    module: types.ModuleType,
    *,
    parent: _Scope | None = None,
    bound: _Bound = _NO_BINDINGS,
    reads_built: bool = False,
) -> _Scope:
    """The names ``function`` binds, on top of ``parent`` (the function it is nested in).
    ``reads_built``: ``function`` declares ``__doeff_runs_built__`` (see ``BuiltField``); a
    function nested in it reads the same."""
    facts = _body_facts(function)
    names = set(facts.names)
    imports = facts.imports
    values = facts.values
    local_calls = facts.local_calls
    local_functions = facts.local_functions
    elements = facts.elements
    choices = facts.choices
    rewraps = facts.rewraps
    unpacked = facts.unpacked
    rows = facts.rows
    declared = facts.declared
    # A parameter rebound in the body (by an assignment or a loop) no longer holds what
    # the caller passed.
    own_bound = bound.without(facts.rebound)
    if parent is None:
        return _Scope(
            module=module,
            local_names=frozenset(names - set(imports)),
            local_calls=local_calls,
            local_imports=imports,
            local_values=values,
            local_functions=local_functions,
            local_elements=elements,
            local_choices=choices,
            local_rewraps=rewraps,
            local_unpacked=unpacked,
            local_rows=rows,
            local_declared=declared,
            local_asserted=facts.asserted,
            local_patterns=facts.patterns,
            reads_built=reads_built,
            bound=own_bound,
        )
    shadowed = frozenset(names)
    return _Scope(
        module=module,
        local_names=frozenset((names | parent.local_names) - set(imports)),
        local_calls={**_unshadowed(parent.local_calls, shadowed), **local_calls},
        local_imports={**parent.local_imports, **imports},
        local_values={**_unshadowed(parent.local_values, shadowed), **values},
        local_functions={**_unshadowed(parent.local_functions, shadowed), **local_functions},
        local_elements={**_unshadowed(parent.local_elements, shadowed), **elements},
        local_choices={**_unshadowed(parent.local_choices, shadowed), **choices},
        local_rewraps={**_unshadowed(parent.local_rewraps, shadowed), **rewraps},
        local_unpacked={**_unshadowed(parent.local_unpacked, shadowed), **unpacked},
        local_rows={**_unshadowed(parent.local_rows, shadowed), **rows},
        local_declared={**_unshadowed(parent.local_declared, shadowed), **declared},
        local_asserted={**_unshadowed(parent.local_asserted, shadowed), **facts.asserted},
        local_patterns={**_unshadowed(parent.local_patterns, shadowed), **facts.patterns},
        reads_built=reads_built or parent.reads_built,
        bound=parent.bound.without(shadowed).plus(own_bound),
    )


_SEQUENCE_ORIGINS = (tuple, list, collections.abc.Sequence, collections.abc.Iterable)


def _declared_effect_classes(
    annotation: ast.expr, module: types.ModuleType, *, element: bool
) -> tuple[type, ...]:
    """The effect classes a parameter's annotation declares it holds (``A`` / ``A | B``), or —
    ``element`` — that each element of it holds (``tuple[A | B, ...]``).  () when the annotation
    cannot be read in the module or names anything that is not an effect class."""
    try:
        text = annotation.value if isinstance(annotation, ast.Constant) else ast.unparse(annotation)
        if not isinstance(text, str):
            return ()
        declared = eval(text, vars(module))  # noqa: S307 — the annotation the module itself wrote, read as typing.get_type_hints reads it
    except Exception:  # noqa: BLE001 — an annotation that does not evaluate here declares nothing the reader can use
        return ()
    if element:
        if typing.get_origin(declared) not in _SEQUENCE_ORIGINS:
            return ()
        args = [arg for arg in typing.get_args(declared) if arg is not Ellipsis]
        if len(args) != 1:
            return ()
        declared = args[0]
    members = (
        typing.get_args(declared)
        if typing.get_origin(declared) in (typing.Union, types.UnionType)
        else (declared,)
    )
    if not members or not all(_is_effect_class(member) for member in members):
        return ()
    return tuple(members)


def declared_builders(expr: ast.expr, scope: "_Scope") -> tuple[Any, ...]:
    """The factories a handler (list) value is declared to be made by, read from the type of the
    place it comes from (doeff's ``BuiltBy`` — ``Annotated[Callable[..., object], BuiltBy(f)]``, or a
    sequence of it): a parameter's annotation (``(: receivers (get tuple #(NoticeReceiver ...)))``), a
    field of a clause's received effect (``effect.handlers``), or a field of a record held by such a
    parameter (``lane.handlers`` with ``lane: TurnRecordsLane``); ``list(x)`` / ``tuple(x)`` are read
    as ``x``.  A call of such a place whose type is a callable returning a ``BuiltBy`` type
    (``desk.queued(chat)`` with ``queued: Callable[[str], Receiver]``) reads as what the callable
    returns — the handler is made where it is placed, by a callable carried as a value.  () when the
    place has no such type — the value stays unread."""
    match expr:
        case ast.Call(func=func, args=[inner], keywords=[]) if scope.resolve(func) in (list, tuple):
            return declared_builders(inner, scope)
        case ast.Call(func=func) if _unknown(scope.resolve(func)):
            called = _declared_hint(func, scope)
            return () if called is None else _builders_of_hint(_returned_hint(called))
        case ast.Name(id=name) if scope.resolve(expr) is UNBOUND and name in scope.local_choices:
            # A local assigned on several paths — doeff-hy's clauses of one handler bind a field of the
            # same name in each (``handlers = effect.handlers``): read when every path declares the same.
            read = {declared_builders(choice, scope) for choice in scope.local_choices[name]}
            return read.pop() if len(read) == 1 else ()
    hint = _declared_hint(expr, scope)
    return () if hint is None else _builders_of_hint(hint)


def _declared_hint(expr: ast.expr, scope: "_Scope", seen: frozenset[str] = frozenset()) -> Any:
    """The type the place ``expr`` reads from declares (``None`` when there is none to read).

    Read from what is written, not from the values that flow: a parameter's annotation, the type a
    local bound once is annotated with or checked to hold, a field of a received effect or of a
    record of a declared type — and, through a sequence of a declared element type, the loop
    variable that walks it, the comprehension that keeps its elements (``[r for r in xs if …]`` —
    a tuple of the same element type), its element at a constant index (``xs[0]``), and the answer
    of a call of a function whose return type is annotated (``T | None`` reads as ``T``).  A local
    bound once to such a place reads as it.  ``seen``: the locals followed on the way here (a local
    bound to an expression that reads itself is not followed again).  A name bound to the
    expression its caller wrote (``_WrittenArgument`` — the value is not known here) still has the
    type its own annotation declares."""
    value = scope.resolve(expr)
    if isinstance(value, ReceivedField):
        return _field_hint(value.cls, value.attr)
    unknown = value is UNBOUND or isinstance(value, _WrittenArgument)
    if not unknown:
        return None
    match expr:
        case ast.Name(id=name) if name in scope.local_declared:
            return _evaluated_annotation(scope.local_declared[name], scope.module)
        case ast.Name(id=name) if name in scope.local_asserted:
            return _evaluated_annotation(scope.local_asserted[name], scope.module)
        case ast.Name(id=name) if name in seen:
            return None
        case ast.Name(id=name) if name in scope.local_elements:
            return _element_hint(_declared_hint(scope.local_elements[name], scope, seen | {name}))
        case ast.Name(id=name) if name in scope.local_values:
            return _declared_hint(scope.local_values[name], scope, seen | {name})
        case ast.Attribute(value=holder, attr=attr) if value is UNBOUND:
            held = _declared_hint(holder, scope, seen)
            return _field_hint(held, attr) if isinstance(held, type) else None
        case ast.Subscript(value=holder, slice=ast.Constant(value=int() as index)) if not isinstance(
            index, bool
        ):
            return _element_hint_at(_declared_hint(holder, scope, seen), index)
        case ast.ListComp(elt=ast.Name(id=kept), generators=[walk]) | ast.GeneratorExp(
            elt=ast.Name(id=kept), generators=[walk]
        ) if isinstance(walk.target, ast.Name) and walk.target.id == kept and not walk.is_async:
            return _sequence_of(_element_hint(_declared_hint(walk.iter, scope, seen)))
        case ast.Call(func=func, args=[inner], keywords=[]) if scope.resolve(func) in (list, tuple):
            return _sequence_of(_element_hint(_declared_hint(inner, scope, seen)))
        case ast.Call(func=func):
            return _returned_annotation(scope.resolve(func))
    return None


def _element_hint(hint: Any) -> Any:
    """The type of an element of a sequence type ``hint`` (``tuple[T, ...]`` / ``list[T]`` /
    ``Sequence[T]`` → ``T``) — ``None`` when ``hint`` is not a sequence type, or its elements are
    not all of one type."""
    if typing.get_origin(hint) not in _SEQUENCE_ORIGINS:
        return None
    args = typing.get_args(hint)
    if len(args) == 2 and args[1] is Ellipsis:
        return args[0]
    return args[0] if len(args) == 1 else None


def _element_hint_at(hint: Any, index: int) -> Any:
    """The type of the element at ``index`` of a sequence type ``hint``: a fixed-length tuple
    (``tuple[A, B]`` at 1 → ``B``) answers by position, any other sequence type as ``_element_hint``."""
    if typing.get_origin(hint) is tuple:
        args = typing.get_args(hint)
        if not (len(args) == 2 and args[1] is Ellipsis):
            return args[index] if -len(args) <= index < len(args) else None
    return _element_hint(hint)


def _sequence_of(element: Any) -> Any:
    """``tuple[element, ...]`` (``None`` when the element type is not known)."""
    return None if element is None else tuple[element, ...]


def _returned_annotation(target: Any) -> Any:
    """The return type annotated on the function ``target`` names (``T | None`` → ``T``: the
    caller reads a field of what it got, so the answer it reads is not None) — ``None`` for a class
    (a construction is read by its own rules), an effect, or a function with no return annotation.
    The function's module is counted among the sources read (``reading_sources``): a summary that
    read the type is read again when that annotation changes."""
    if target is UNBOUND or isinstance(target, type):
        return None
    function = _function_of(target)
    if function is None or "return" not in function.__annotations__:
        return None
    module = sys.modules.get(function.__module__)
    if module is not None and getattr(module, "__file__", None):
        _note_source_read(module.__name__)
    try:
        returned = typing.get_type_hints(function).get("return")
    except Exception:  # noqa: BLE001 — hints that do not resolve declare nothing the reader can use
        return None
    if typing.get_origin(returned) in (typing.Union, types.UnionType):
        members = [member for member in typing.get_args(returned) if member is not type(None)]
        return members[0] if len(members) == 1 else None
    return returned


def _evaluated_annotation(annotation: ast.expr, module: types.ModuleType) -> Any:
    """``annotation`` evaluated in ``module`` (``None`` when it does not evaluate there)."""
    try:
        text = annotation.value if isinstance(annotation, ast.Constant) else ast.unparse(annotation)
        if not isinstance(text, str):
            return None
        return eval(text, vars(module))  # noqa: S307 — the annotation the module itself wrote, read as typing.get_type_hints reads it
    except Exception:  # noqa: BLE001 — an annotation that does not evaluate here declares nothing the reader can use
        return None


def _field_hint(cls: type, attr: str) -> Any:
    """The declared type of field ``attr`` of ``cls``, with its ``Annotated`` marks."""
    try:
        return typing.get_type_hints(cls, include_extras=True).get(attr)
    except Exception:  # noqa: BLE001 — hints that do not resolve declare nothing the reader can use
        return None


def _returned_hint(hint: Any) -> Any:
    """The return type of a callable type ``hint`` (``Callable[[str], R]`` → ``R``; ``None`` when
    ``hint`` declares no return type — ``Callable[..., object]`` returns ``object``)."""
    if typing.get_origin(hint) is typing.Annotated:
        hint = typing.get_args(hint)[0]
    if typing.get_origin(hint) is not collections.abc.Callable:
        return None
    args = typing.get_args(hint)
    return args[-1] if args else None


def _builders_of_hint(hint: Any) -> tuple[Any, ...]:
    """The ``BuiltBy`` factories of ``hint`` or of the element type of a sequence ``hint``."""
    if typing.get_origin(hint) in _SEQUENCE_ORIGINS:
        elements = [arg for arg in typing.get_args(hint) if arg is not Ellipsis]
        return tuple(builder for element in elements for builder in _builders_of_hint(element))
    if typing.get_origin(hint) is not typing.Annotated:
        return ()
    return tuple(
        builder
        for mark in hint.__metadata__
        for builder in getattr(mark, "__doeff_built_by__", ())
    )


def _builds_carried(value: Imported) -> bool:
    """A field of the received effect holding a function its handler calls to build the
    Program it runs where the effect was performed — declared in ``__doeff_runs_carried__``
    (doeff-traverse's ``Traverse.f``).  The Program a call of it builds is read at the
    performing site (``_Reader._carried_builder``), so performing it in the handler adds
    nothing."""
    if not isinstance(value, ReceivedField):
        return False
    effects = importlib.import_module("doeff_core_effects._effects")
    return value.attr in effects.runs_carried_of(value.cls)


# The reason named when a function declaring ``__doeff_runs_built__`` is handed a function the
# reader cannot read: the Programs the values it builds carry are not known.
_UNREAD_BUILDER = "handed a function whose built Programs cannot be read"

# The top-level packages a step's helpers are not read in for built values (``_Reader._built_by``):
# library code builds no value that carries a Program.
_LIBRARY_PACKAGES = frozenset({"doeff", "doeff_vm", "doeff_hy", "hy", "builtins"})


def _carries_built(value: Imported) -> bool:
    """A class, not an effect, that declares a field holding a Program in
    ``__doeff_runs_carried__`` (doeff-stream's ``Run``) — a value a step builds and a function
    declaring ``__doeff_runs_built__`` runs."""
    if not isinstance(value, type) or _is_effect_class(value):
        return False
    effects = importlib.import_module("doeff_core_effects._effects")
    return bool(effects.runs_carried_of(value))


def _reads_for_built(function: types.FunctionType) -> bool:
    """Whether ``_Reader._built_by`` reads ``function`` (not the standard library, doeff or Hy)."""
    top = function.__module__.partition(".")[0]
    return top not in sys.stdlib_module_names and top not in _LIBRARY_PACKAGES


def _declared_fields(cls: type, call: ast.Call) -> tuple[ast.expr, ...]:
    """The arguments of ``call`` that fill a field ``cls`` declares in ``__doeff_runs_carried__``
    or ``__doeff_runs_carried_by_answerer__`` — matched to the parameter names of its constructor.
    Both are read the same way; where what they carry is counted is the fold's
    (``Residual.pending_carried``)."""
    effects = importlib.import_module("doeff_core_effects._effects")
    declared = effects.runs_carried_of(cls) | effects.runs_carried_by_answerer_of(cls)
    if not declared:
        return ()
    try:
        names = list(inspect.signature(cls).parameters)
    except (TypeError, ValueError):
        return ()
    leading = itertools.takewhile(lambda a: not isinstance(a, ast.Starred), call.args)
    return (
        *(argument for name, argument in zip(names, leading, strict=False) if name in declared),
        *(keyword.value for keyword in call.keywords if keyword.arg in declared),
    )


def _declared_builders(carrier: Imported, call: ast.Call) -> tuple[ast.expr, ...]:
    """The arguments of ``call`` that fill a field ``carrier`` declares in
    ``__doeff_runs_carried__`` — matched to the parameter names of its constructor."""
    if not _is_effect_class(carrier):
        return ()
    return _declared_fields(carrier, call)


def _unshadowed(table: dict[str, Any], shadowed: frozenset[str]) -> dict[str, Any]:
    """The outer function's entries a nested function still sees (not rebound inside)."""
    return {name: value for name, value in table.items() if name not in shadowed}


def _import_binding(module_name: str, attr: str | None) -> Any:
    try:
        module = importlib.import_module(module_name)
    except ImportError:
        return UNBOUND
    if attr is None:
        return module
    if hasattr(module, attr):
        return getattr(module, attr)
    try:
        return importlib.import_module(f"{module_name}.{attr}")
    except ImportError:
        return UNBOUND


# --------------------------------------------------------------------------- bindings


def bindings_for(
    function: types.FunctionType,
    *,
    positional: Sequence[Any] = (),
    keywords: Mapping[str, Any] | None = None,
) -> _Bound:
    """Bind ``function``'s parameters to known values (a Hy name is mangled first).

    A name that is not a parameter is refused — a misspelt binding must not be
    ignored silently.
    """
    parameters = inspect.signature(function).parameters.values()
    params = [p.name for p in parameters]
    by_position = [p.name for p in parameters if p.kind in _POSITIONAL_KINDS]
    named = {_mangle(raw_name): raw_name for raw_name in (keywords or {})}
    unknown = [raw_name for name, raw_name in named.items() if name not in params]
    if unknown:
        raise ValueError(
            f"{function.__qualname__} has no parameter {unknown[0]!r} (parameters: {params})"
        )
    return _Bound(
        (
            *(Binding(name, value) for name, value in zip(by_position, positional, strict=False)),
            *(Binding(_mangle(raw_name), value) for raw_name, value in (keywords or {}).items()),
        )
    )


_POSITIONAL_KINDS = (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)


def _mangle(name: str) -> str:
    """A Hy parameter name as Python sees it (``foundation-handlers`` → ``foundation_handlers``)."""
    if name.isidentifier():
        return name
    try:
        import hy
    except ImportError:
        return name
    return hy.mangle(name)


@dataclass(frozen=True)
class _Passed:
    """One parameter of a called function and the argument expression the call gives it."""

    name: str
    argument: ast.expr


def _call_bindings(function: types.FunctionType | type, call: ast.Call, scope: _Scope) -> _Bound:
    """``function``'s parameters bound to the arguments of ``call`` that are known here."""
    passed = _passed_arguments(function, call, scope)
    known = tuple(Binding(p.name, _argument_value(p.argument, scope)) for p in passed)
    unread = tuple(p for p, b in zip(passed, known, strict=True) if b.value is UNBOUND)
    return _Bound(
        tuple(b for b in known if b.value is not UNBOUND)
        + _written_callables(function, unread, scope)
        + _defaulted(function, call, frozenset(p.name for p in passed))
    )


def _written_callables(
    function: types.FunctionType | type, unread: "tuple[_Passed, ...]", scope: _Scope
) -> tuple[Binding, ...]:
    """The parameters of ``function`` annotated as something to call, given an argument whose value
    is not known but whose expression the caller can read (``_written_argument``): bound to that
    expression.  An argument written at a place its own scope was already bound from stays unbound
    (``_recurs``) — a function handing its parameter on to itself again ends."""
    written = tuple(
        (p.name, kept) for p in unread if (kept := _written_argument(p.argument, scope)) is not None
    )
    if not written or not isinstance(function, types.FunctionType):
        return ()
    located = _locate(function)
    if isinstance(located, Unresolved):
        return ()
    return tuple(
        Binding(name, kept)
        for name, kept in written
        if _is_callable_hint(_declared_hint(ast.Name(id=name, ctx=ast.Load()), located.scope))
        and not _recurs(kept)
    )


def _is_callable_hint(hint: Any) -> bool:
    """Whether an annotation says a value to call: ``Callable``, ``Callable[…]``, or either one
    ``Annotated``."""
    if typing.get_origin(hint) is typing.Annotated:
        hint = typing.get_args(hint)[0]
    return hint in (collections.abc.Callable, typing.Callable) or (
        typing.get_origin(hint) is collections.abc.Callable
    )


def _defaulted(
    function: types.FunctionType | type, call: ast.Call, passed: frozenset[str]
) -> tuple[Binding, ...]:
    """The parameters ``call`` leaves out, bound to their defaults when a default says what a
    call on the parameter does: ``None`` (calling it performs nothing — ``(read-intake fold)``
    leaves ``kept`` None, and the body calls ``(kept entry)`` only when it is not) or a function /
    effect class (the call runs it).  Other defaults (data) stay unbound, as before.  A call that
    spreads ``*args`` / ``**kwargs`` may pass any parameter: nothing is taken as left out."""
    spreads = any(isinstance(a, ast.Starred) for a in call.args) or any(
        k.arg is None for k in call.keywords
    )
    if spreads:
        return ()
    try:
        params = inspect.signature(function).parameters.values()
    except (TypeError, ValueError):
        return ()
    return tuple(
        Binding(p.name, p.default)
        for p in params
        if p.name not in passed
        and p.default is not inspect.Parameter.empty
        and (
            p.default is None
            or _is_effect_class(p.default)
            or (not isinstance(p.default, type) and _function_of(p.default) is not None)
        )
    )


def _passed_arguments(
    function: types.FunctionType | type, call: ast.Call, scope: _Scope
) -> tuple[_Passed, ...]:
    """The parameters of ``function`` that ``call`` gives an argument (positional up to the
    first ``*spread``, then by keyword)."""
    try:
        params = [
            p
            for p in inspect.signature(function).parameters.values()
            if p.kind is not inspect.Parameter.VAR_KEYWORD
        ]
    except (TypeError, ValueError):
        return ()
    positional = [
        p.name
        for p in params
        if p.kind in (inspect.Parameter.POSITIONAL_ONLY, inspect.Parameter.POSITIONAL_OR_KEYWORD)
    ]
    # obj.method(...) through an instance: the instance is the first parameter.
    if isinstance(call.func, ast.Attribute) and isinstance(
        scope.resolve(call.func.value), _INSTANCES
    ):
        positional = positional[1:]
    # Positional arguments up to the first *spread (after it positions are unknown).
    leading = list(itertools.takewhile(lambda a: not isinstance(a, ast.Starred), call.args))
    names = {p.name for p in params}
    return (
        *(_Passed(name, argument) for name, argument in zip(positional, leading, strict=False)),
        *(_Passed(k.arg, k.value) for k in call.keywords if k.arg is not None and k.arg in names),
    )


def _argument_value(argument: ast.expr, scope: _Scope) -> Imported:
    """What an argument denotes when it is known: an object, or a Program built here."""
    if isinstance(argument, ast.Constant) and argument.value is None:
        # A written None is what a parameter left at its default None is bound to (``_defaulted``):
        # the callee calls it only on a path where it is set (``(sieved-mirror-of table None
        # fields)``).
        return None
    value = scope.resolve(argument)
    if isinstance(value, _LocalFunction) or isinstance(argument, ast.Lambda):
        # A function written here, called by the callee (``begin`` / ``commit`` handed to
        # ``run-in-transaction``): read where it was written, bounded like a Program argument.
        local = value if isinstance(value, _LocalFunction) else _LocalFunction(argument, scope)
        return UNBOUND if _recurs(local) else local
    if value is not UNBOUND:
        return value
    alternatives = _local_alternatives(argument, scope)
    if alternatives is not None:
        return alternatives
    held = _partial_held(argument, scope)
    if held is not None:
        # ``(partial turn-layers lane …)`` handed on: the callee's call of it is the call of
        # ``turn-layers`` with these first, read where they were written (``_Held.applied``).
        return held
    sequence = _program_sequence(argument, scope)
    if sequence is not None:
        return UNBOUND if _recurs(sequence) else sequence
    if not _is_program_expr(argument, scope):
        return value
    program = _ProgramArg(argument, scope)
    return UNBOUND if _recurs(program) else program


def _local_alternatives(argument: ast.expr, scope: _Scope) -> "_Candidates | None":
    """The functions a name handed on may be, when it is only a choice among functions written
    here (``ask-of`` in ``(val ask-of (match scope A (fn […] …) B (fn […] …)))``: Hy binds each
    branch's function to one anonymous local, and the name stands for that local).  The callee's
    call of it is the call of whichever was chosen, so each is read where it was written, as both
    branches of a conditional are (``_candidate_call``).  None unless every value the name may hold
    is a lambda or a def written in this body (a ``None`` Hy puts first holds nothing to call): one
    the reader cannot read leaves the name unread, as before."""
    if not isinstance(argument, ast.Name):
        return None
    ends = tuple(
        end
        for end in scope.reaching(argument.id)
        if not (isinstance(end, ast.Constant) and end.value is None)
    )
    functions: list[_LocalFunction] = []
    for end in ends:
        found = _LocalFunction(end, scope) if isinstance(end, ast.Lambda) else scope.resolve(end)
        if not isinstance(found, _LocalFunction) or _recurs(found):
            return None
        functions.append(found)
    return _Candidates(_distinct(functions)) if functions else None


def _partial_held(argument: ast.expr, scope: _Scope) -> _Held | None:
    """The ``functools.partial(g, a…, k=v)`` an argument writes, read here (``_held``).

    None for any other argument, and for one that spreads (``partial(g, *xs)``: the places of the
    arguments are not known)."""
    if not isinstance(argument, ast.Call) or not _is_partial(argument, scope):
        return None
    return _held(argument, scope)


def _recurs(value: "_ProgramArg | _ProgramSeq | _LocalFunction | _WrittenArgument") -> bool:
    """Whether ``value`` is written at a place its own scope was already bound from — a function
    handing its parameter on to itself again (``f(body)`` calling ``f(wrap(body))``), whose reading
    would never end. A chain of callers through distinct places is followed to its end however long
    it is: the number of places is finite. (Before, a fixed depth of 4 stopped it, and the production
    job foundation's chain of wrappers — foundation, host, its inside, the pool split, the cluster
    handlers)"""
    return _written_at(value.place, value.scope) in value.scope.bound.written


def _program_sequence(expr: ast.expr, scope: _Scope) -> _ProgramSeq | None:
    """A tuple / list literal whose every element builds a Program (one body per port), or
    a generator expression / list comprehension whose element builds one; a literal or a
    comprehension holding plain data, or a literal spreading another sequence, is not one."""
    match expr:
        case ast.Tuple(elts=[_, *_] as elements) | ast.List(elts=[_, *_] as elements) if all(
            not isinstance(element, ast.Starred) and _is_program_expr(element, scope)
            for element in elements
        ):
            return _ProgramSeq(expr, scope)
        case ast.GeneratorExp(elt=elt) | ast.ListComp(elt=elt) if _is_program_expr(
            elt, scope.shadowing(_comprehension_names(expr))
        ):
            return _ProgramSeq(expr, scope)
        case _:
            return None


def _comprehension_names(expr: Comprehension) -> frozenset[str]:
    """The variables a comprehension binds for its element (``for a, b in …`` → a, b)."""
    return frozenset(
        node.id
        for generator in expr.generators
        for node in ast.walk(generator.target)
        if isinstance(node, ast.Name)
    )


def _is_program_expr(expr: ast.expr, scope: _Scope) -> bool:
    """Whether ``expr`` builds a Program: a Program call (a local function's included),
    an effect, an install form, or a name (or an element of a sequence) bound to one (so ``(x)(expr)`` installs a
    handler around it) — or a conditional either branch of which is one (``f(a() if c else b())``, Hy's ``(f (if c
    (a) (b)))``: performing it reads both branches, as ``_performed`` does)."""
    match expr:
        case ast.IfExp(body=body, orelse=orelse):
            return _is_program_expr(body, scope) or _is_program_expr(orelse, scope)
        case ast.Subscript() | ast.Attribute():
            # ``ports[0]``; ``apart.layers`` of a record whose construction the reader keeps.
            return isinstance(scope.resolve(expr), (_ProgramArg, _ProgramAnyOf))
        case ast.Name(id=name):
            if isinstance(scope.resolve(expr), (_ProgramArg, _ProgramAnyOf, ReceivedField)):
                return True
            call = scope.local_calls.get(name)
            if call is not None:
                return _is_program_expr(call, scope)
            # A name bound to a ``match`` value (inline: Hy binds each branch to one anonymous local)
            # or to such a name: a Program when every value it may hold is one — a value the reader
            # cannot tell (a rebound alias of the received effect) leaves the name unread.  The
            # ``None`` Hy puts first (``_hy_anon = None`` before the branches) holds nothing to run,
            # as ``_performed`` reads it.
            values = tuple(
                value
                for value in scope.reaching(name)
                if not (isinstance(value, ast.Constant) and value.value is None)
            )
            return bool(values) and all(_is_program_expr(value, scope) for value in values)
        case ast.Call():
            call = _partial_applied(expr, scope)
            if _install_form(call, scope) is not None:
                return True
            head = scope.resolve(call.func)
            if isinstance(head, _Candidates) and not head.sequence:
                # A callable picked out of a tuple, called here: it builds one of the values' Programs.
                return any(
                    isinstance(value, _LocalFunction)
                    or (value is not None and _entry_call(value, call) is not None)
                    for value in head.values
                )
            # A lambda / nested def called here (``(on-raise (do! …) …)`` expands to
            # ``on_raise(…)(<local def>())``) is read as ``_local_call`` reads it.
            # ``Perform(effect)`` handed on (``(timed-stage name (Perform effect))``) is read
            # where it runs, as the same call yielded there is (``_performed_call``).
            # ``Pure(value)`` handed on (``(question-page-read … (Pure (ReadFailure …)))``) is a
            # Program that performs nothing: running it where the callee yields it adds no effect.
            return head is not UNBOUND and (
                _is_effect_class(head)
                or head is _perform_class()
                or head is _pure_class()
                or isinstance(head, (_LocalFunction, _Held))
                or (not isinstance(head, type) and _function_of(head) is not None)
            )
        case _:
            return False


_RETURNING: contextvars.ContextVar[frozenset[Any]] = contextvars.ContextVar(
    "_RETURNING", default=frozenset()
)

_PERFORMING: contextvars.ContextVar[frozenset[Any]] = contextvars.ContextVar(
    "_PERFORMING", default=frozenset()
)

_MAX_PICK_DEPTH = 12


def _returned_values(function: types.FunctionType, call: ast.Call, scope: _Scope) -> Imported:
    """What a pure Program function returns for ``call``: the values its ``return``s read
    (``_static_value``) with its parameters bound to the call's arguments.  A function that
    performs anything (a ``yield``), is read again through its own answer, or returns something
    the reader cannot read answers ``UNBOUND`` — never a value it did not read."""
    returning = _RETURNING.get()
    reading = (function, call)
    if function in returning or reading in returning:
        return UNBOUND
    # The (function, call) is marked as visited before the call's arguments are read: reading an
    # argument can reach this very call again (``a = pick(b)`` / ``b = pick(a)``), and the mark is
    # what ends it (the visited set of a depth-first walk).
    token = _RETURNING.set(returning | {reading})
    try:
        located = _locate(function, _call_bindings(function, call, scope))
    finally:
        _RETURNING.reset(token)
    if isinstance(located, Unresolved):
        return UNBOUND
    nodes = _body_nodes(located.node)
    if any(isinstance(node, (ast.Yield, ast.YieldFrom, ast.Await)) for node in nodes):
        return UNBOUND
    returned = [node.value for node in nodes if isinstance(node, ast.Return) and node.value]
    if not returned:
        return UNBOUND
    token = _RETURNING.set(returning | {function})
    try:
        values = [_static_value(expr, located.scope, 0) for expr in returned]
    finally:
        _RETURNING.reset(token)
    if any(value is UNBOUND for value in values):
        return UNBOUND
    if len(values) == 1:
        return values[0]
    merged = [v for value in values for v in (value.values if isinstance(value, _Candidates) else (value,))]
    return _Candidates(_distinct(merged))


def _static_value(expr: ast.expr, scope: _Scope, depth: int) -> Imported:
    """What ``expr`` denotes when the module fixes it: an object, or ``_Candidates`` when a
    pick out of a tuple leaves several (a ``next`` / ``tuple`` over a generator expression
    walking a tuple; an element's attribute) — else ``UNBOUND``."""
    if depth > _MAX_PICK_DEPTH:
        return UNBOUND
    match expr:
        case ast.Constant(value=value):
            return value
        case ast.Name(id=name):
            known = scope.resolve(expr)
            if known is not UNBOUND:
                return known
            value = scope.local_values.get(name)
            if value is None or _reads_itself(value, name):
                return UNBOUND
            return _static_value(value, scope, depth + 1)
        case ast.Attribute(value=base, attr=attr):
            known = scope.resolve(expr)
            if known is not UNBOUND:
                return known
            held = _static_value(base, scope, depth + 1)
            if isinstance(held, _Candidates):
                return held.attribute(attr)
            return UNBOUND
        case ast.Call(func=func, args=args, keywords=[]) if args:
            head = scope.resolve(func)
            if head is next and len(args) in (1, 2):
                return _next_value(args, scope, depth + 1)
            if head in (tuple, list) and len(args) == 1:
                items = _items_of(args[0], scope, depth + 1)
                return UNBOUND if items is UNBOUND else _Candidates(items, sequence=True)
            return UNBOUND
        case _:
            return UNBOUND


def _next_value(args: list[ast.expr], scope: _Scope, depth: int) -> Imported:
    """``next(generator[, default])``: one of the generator's elements, or the default."""
    items = _items_of(args[0], scope, depth)
    fallback = _static_value(args[1], scope, depth) if len(args) == 2 else ()
    if items is UNBOUND or fallback is UNBOUND:
        return UNBOUND
    if isinstance(fallback, _Candidates):
        fallback = fallback.values
    elif len(args) == 2:
        fallback = (fallback,)
    return _Candidates(_distinct((*items, *fallback)))


def _items_of(expr: ast.expr, scope: _Scope, depth: int) -> "tuple[Any, ...] | _Unbound":
    """The values the elements of ``expr`` (a generator expression / list comprehension over one
    tuple, or a tuple the reader holds) may be: an element a test the reader can decide rejects
    is left out, one it cannot decide is kept."""
    match expr:
        case ast.GeneratorExp(elt=elt, generators=[generator]) | ast.ListComp(
            elt=elt, generators=[generator]
        ) if isinstance(generator.target, ast.Name) and not generator.is_async:
            walked = _elements_of(generator.iter, scope, depth)
            if walked is UNBOUND:
                return UNBOUND
            found: list[Any] = []
            for element in walked:
                inner = replace(
                    scope,
                    bound=scope.bound.plus(_Bound((Binding(generator.target.id, element),))),
                )
                if any(_decided(test, inner, depth) is False for test in generator.ifs):
                    continue
                value = _static_value(elt, inner, depth)
                if value is UNBOUND:
                    return UNBOUND
                found.append(value)
            return _distinct(found)
        case _:
            walked = _elements_of(expr, scope, depth)
            return walked if walked is UNBOUND else _distinct(walked)


def _elements_of(expr: ast.expr, scope: _Scope, depth: int) -> "tuple[Any, ...] | _Unbound":
    """The elements of a tuple / list the reader holds (a module's tuple, or a sequence picked
    earlier), else ``UNBOUND``."""
    held = _static_value(expr, scope, depth)
    if isinstance(held, _Candidates) and held.sequence:
        return held.values
    if isinstance(held, (tuple, list)):
        return tuple(held)
    return UNBOUND


def _decided(test: ast.expr, scope: _Scope, depth: int) -> bool | None:
    """Whether a filter test holds for the element it is read with, or None when it is undecidable.

    ``isinstance`` of a value the reader holds is decided, and so are ``not`` / ``and`` / ``or``
    of decided tests.  Any other test (a comparison with a runtime value) is not."""
    match test:
        case ast.UnaryOp(op=ast.Not(), operand=operand):
            verdict = _decided(operand, scope, depth)
            return None if verdict is None else not verdict
        case ast.BoolOp(op=op, values=values):
            verdicts = [_decided(value, scope, depth) for value in values]
            decisive = isinstance(op, ast.Or)
            if decisive in verdicts:
                return decisive
            return None if None in verdicts else not decisive
        case ast.Call(func=func, args=[subject, kind], keywords=[]) if scope.resolve(func) is isinstance:
            held = _static_value(subject, scope, depth)
            cls = scope.resolve(kind)
            if held is UNBOUND or isinstance(held, _Candidates):
                return None
            if isinstance(cls, type) or (
                isinstance(cls, tuple) and all(isinstance(c, type) for c in cls)
            ):
                return isinstance(held, cls)
            return None
        case _:
            return None


# --------------------------------------------------------------------------- reading


_MAX_LABEL = 60


class _InstallKind(Enum):
    STACK = "with_handlers"  # with_handlers([h …], body) — a handler list, outermost first
    RAW = "WithHandler"  # WithHandler(dispatch, body) — what `handle` expands to
    VALUE = "installer"  # h(body) / (factory x)(body) — what `with-handler` expands to


@dataclass(frozen=True)
class _InstallForm:
    """A call that runs ``body`` under handlers, before the handlers are read."""

    kind: _InstallKind
    handlers: ast.expr
    body: ast.expr


def _two_argument_form(
    kind: _InstallKind, call: ast.Call, handlers: str, body: str
) -> _InstallForm | None:
    """``with_handlers(handlers, program)`` / ``WithHandler(handler, body)``, by position or keyword."""
    handlers_expr, body_expr = _argument(call, 0, handlers), _argument(call, 1, body)
    if handlers_expr is None or body_expr is None:
        return None
    return _InstallForm(kind, handlers_expr, body_expr)


def _argument(call: ast.Call, index: int, keyword: str) -> ast.expr | None:
    """The argument at ``index`` or passed as ``keyword`` (None when absent or spread)."""
    if len(call.args) > index and not isinstance(call.args[index], ast.Starred):
        return call.args[index]
    for item in call.keywords:
        if item.arg == keyword:
            return item.value
    return None


@dataclass(frozen=True)
class _BindWrapper:
    """Where a doeff-hy bind wrapper keeps what runs (``operand``) and the failure
    written as ``(<- x e :absent F)`` (``absent`` — None for a wrapper without one)."""

    operand: int
    absent: int | None


@dataclass(frozen=True)
class _Opening:
    """A yielded bind, unwrapped: the ``operand`` that runs and its ``:absent`` failure
    expression (None when the bind has none)."""

    operand: ast.expr
    absent: ast.expr | None


def _bind_wrappers() -> dict[Any, _BindWrapper]:
    """The wrappers doeff-hy's binds put around what runs: ``open_bind(e[, absent])``
    (every ``<-`` / ``!``) and ``direct_bind(token, e)`` (``absent-as`` marks its body and
    the binds written in it)."""
    outcomes = importlib.import_module("doeff_core_effects._outcomes")
    return {
        outcomes.open_bind: _BindWrapper(operand=0, absent=1),
        outcomes.direct_bind: _BindWrapper(operand=1, absent=None),
    }


def _opening(expr: ast.expr, scope: _Scope) -> _Opening | None:
    """``expr`` as doeff-hy's bind wrappers (``open_bind(e)`` / ``open_bind(e, absent)`` /
    ``open_bind(direct_bind(token, e))`` — ADR-DOE-CORE-EFFECTS-003), or None."""
    if not isinstance(expr, ast.Call):
        return None
    wrapper = _bind_wrappers().get(scope.resolve(expr.func))
    operand = None if wrapper is None else _argument(expr, wrapper.operand, "expr")
    if wrapper is None or operand is None:
        return None
    absent = None if wrapper.absent is None else _argument(expr, wrapper.absent, "absent")
    if isinstance(absent, ast.Constant) and absent.value is None:
        absent = None
    inner = _opening(operand, scope)
    if inner is None:
        return _Opening(operand, absent)
    return _Opening(inner.operand, absent if inner.absent is None else inner.absent)


def _bind_expression(expr: ast.expr, scope: _Scope) -> ast.Call | None:
    """The bind wrapper call ``W`` when ``expr`` is doeff-hy's bind expression
    ``b.value if (b := W).__class__ is <Pure> else (yield b)`` (``W`` = ``open_bind(e[, absent])``),
    or the same with ``b`` released in place (``(! e)`` — ``_released_name``), else None. The
    expression yields ``W`` unless ``W`` already answered."""
    match expr:
        case ast.IfExp(
            test=ast.Compare(
                left=ast.Attribute(
                    value=ast.NamedExpr(target=ast.Name(id=bound), value=ast.Call() as wrapper),
                    attr="__class__",
                ),
                ops=[ast.Is()],
            ),
            body=ast.Attribute(value=body, attr="value"),
            orelse=ast.Yield(value=ast.expr() as yielded),
        ) if (
            _reads_name(body, bound)
            and _reads_name(yielded, bound)
            and _opening(wrapper, scope) is not None
        ):
            return wrapper
        case _:
            return None


def _reads_name(expr: ast.expr, name: str) -> bool:
    """Whether ``expr`` reads the bind's name ``name`` (itself or released — ``_released_name``)."""
    read = _released_name(expr)
    return read is not None and read.id == name


def _released_name(expr: ast.expr) -> ast.Name | None:
    """The name doeff-hy's bind reads its answer from: ``b`` itself, or ``b`` read and set back
    to None in place — ``(b, (b := None))[0]`` (``(! e)`` cannot ``del`` it in an expression, so
    the frame would hold the yielded Call until the line ran again). None for any other
    expression."""
    match expr:
        case ast.Name():
            return expr
        case ast.Subscript(
            value=ast.Tuple(
                elts=[
                    ast.Name(id=read) as name,
                    ast.NamedExpr(target=ast.Name(id=released), value=ast.Constant(value=None)),
                ]
            ),
            slice=ast.Constant(value=0),
        ) if read == released:
            return name
        case _:
            return None


def _guard_globals_function() -> Any:
    """``doeff_hy.macros._install_guard_globals`` — returns the function it is given."""
    return importlib.import_module("doeff_hy.macros")._install_guard_globals


def _do_block(call: ast.Call, scope: _Scope) -> FunctionNode | None:
    """The body of ``(do! …)`` written as an expression, or None: the expansion
    ``_install_guard_globals(_doeff_do(<local def or lambda>))()`` runs that body there."""
    if call.args or call.keywords or not isinstance(call.func, ast.Call):
        return None
    match _do_wrapped(call.func, scope):
        case ast.Lambda() as node:
            return node
        case ast.Name() as name:
            local = scope.resolve(name)
            return local.node if isinstance(local, _LocalFunction) else None
        case _:
            return None


def _do_wrapped(expr: ast.expr, scope: _Scope) -> ast.expr | None:
    """The function ``_doeff_do(<local def or lambda>)`` wraps — what ``(do! …)`` calls in
    place, and what ``for/do`` hands to ``Traverse`` as its ``f`` — or None."""
    if not isinstance(expr, ast.Call):
        return None
    wrapped = expr
    if (
        len(wrapped.args) == 1
        and isinstance(wrapped.args[0], ast.Call)
        and scope.resolve(wrapped.func) is _guard_globals_function()
    ):
        wrapped = wrapped.args[0]
    if len(wrapped.args) != 1 or scope.resolve(wrapped.func) is not _do_decorator():
        return None
    function = wrapped.args[0]
    return function if isinstance(function, (ast.Lambda, ast.Name)) else None


def _bound_operand(expr: ast.expr, scope: _Scope) -> ast.expr:
    """What a yielded ``expr`` runs: the ``e`` inside doeff-hy's bind wrappers, anything
    else → itself.  open_bind performs ``e`` itself — an undeclared effect or a Program
    passes through unchanged, a declared one is opened after it runs — and direct_bind
    only marks ``e`` for the absent-as around it."""
    opening = _opening(expr, scope)
    return expr if opening is None else opening.operand


def _opened_answers(effect: Imported) -> list[type]:
    """What ``<-`` performs in the binder's scope when it opens ``effect``'s answer:
    Absent for a declared ``:absent`` answer, Raise for a ``:failure`` one (R5・R6)."""
    outcomes = importlib.import_module("doeff_core_effects._outcomes")
    declared = outcomes.outcomes_of(effect)
    if declared is None:
        return []
    effects = importlib.import_module("doeff_core_effects._effects")
    return [
        *([effects.Absent] if declared.absent else []),
        *([effects.Raise] if declared.failure else []),
    ]


def _absent_receiver() -> HandlerEffects:
    """The receiver ``(<- x e :absent F)`` wraps the one bind in (``absent_raises``:
    Absent → Raise), read from its clauses (once per reader — ``_Reader.absent_receiver``)."""
    from doeff_effect_analyzer import _handler_effects as handler_effects

    outcomes = importlib.import_module("doeff_core_effects._outcomes")
    return handler_effects.analyze_handler(outcomes.absent_raises, name=":absent")


def _install_form(call: ast.Call, scope: _Scope) -> _InstallForm | None:
    """``with_handlers(stack, body)`` / ``WithHandler(h, body)`` / ``h(body)``."""
    head = scope.resolve(call.func)
    if head is not UNBOUND and head is _with_handlers_function():
        form = _two_argument_form(_InstallKind.STACK, call, "handlers", "program")
    elif head is not UNBOUND and head is _with_handler_node():
        form = _two_argument_form(_InstallKind.RAW, call, "handler", "body")
    elif len(call.args) == 1 and not call.keywords and _installs(head, call, scope):
        form = _InstallForm(_InstallKind.VALUE, call.func, call.args[0])
    else:
        form = None
    return form


def _installs(head: Imported, call: ast.Call, scope: _Scope) -> bool:
    """``h(body)`` with ``h`` a handler value, or ``(factory args)(body)`` — what
    ``with-handler [(factory x)] body`` expands to."""
    if head is not UNBOUND:
        return _is_installer(head)
    return isinstance(call.func, ast.Call) and _is_program_expr(call.args[0], scope)


def _read_install(
    form: _InstallForm,
    scope: _Scope,
    filename: str,
    port_builders_table: "tuple[PortBuilder, ...]" = (),
) -> list[HandlerEffects]:
    """The handlers an install form puts around its body, outermost first — their clauses read
    with the port-builders table of the reader that reads the install."""
    # Reading a handler reads its clauses as Programs; the two readings recurse
    # into each other, so the handler side is imported when first needed.
    from doeff_effect_analyzer import _handler_effects as handler_effects

    with handler_effects.handlers_reading(port_builders_table):
        match form.kind:
            case _InstallKind.STACK:
                return handler_effects.stack_of(form.handlers, scope, filename)
            case _InstallKind.RAW:
                handler = _bound_handler(form.handlers, scope)
                text = ast.unparse(handler)
                line = getattr(handler, "lineno", 0)
                label = text if len(text) <= _MAX_LABEL else f"inline handler at {filename}:{line}"
                return [handler_effects.raw_handler_of(handler, scope, filename, label)]
            case _InstallKind.VALUE:
                return [handler_effects.element_of(form.handlers, scope, filename)]


def _bound_handler(handler: ast.expr, scope: _Scope) -> ast.expr:
    """``WithHandler(h, body)``'s ``h`` as written: a local the reader cannot resolve, bound
    once (``__doeff_handler_data__ = _doeff_do(_hy_anon_17)`` — a ``handle`` in a function body
    binds its dispatcher in the function it calls at once), is read
    through the expression it was bound to."""
    if not isinstance(handler, ast.Name) or scope.resolve(handler) is not UNBOUND:
        return handler
    bound = scope.local_values.get(handler.id)
    if bound is None or _reads_itself(bound, handler.id):
        return handler
    return bound


@dataclass(frozen=True)
class _Wrapper:
    """``f(program)`` where ``f`` runs the Program it is given under its own handler
    without the reader seeing it run (``scheduled(body)``): read as an install."""

    handler: HandlerEffects
    program: _ProgramArg


class _Reader:
    """Reads function bodies into facts, once per function and bindings, and keeps the reports
    walked from them (``_walk``)."""

    def __init__(self) -> None:
        self._facts: dict[_ReadKey, _Facts] = {}
        # Local functions being read (a local function calling itself is read once).
        self._local_reads: set[_Identity] = set()
        # Reports walked from facts read here, by the facts each starts from (``_walk``).
        self._reports: dict[int, list[_KeptReport]] = {}
        # Held while a clause made with this reader is read (``handler_effects._emits_read_later``):
        # a handler's clauses share the reader, and a thread asking for one clause walked the empty
        # facts another thread had placed but not yet read.
        self.lock = threading.RLock()
        self._mut_absent: HandlerEffects | None = None

    def port_table(self) -> "tuple[PortBuilder, ...]":
        """The port-builders table of the analysis this reader reads for: none for a plain reader
        (``_field_calls.PortsReader`` holds one)."""
        return ()

    def port_field(self, call: ast.Call, scope: "_Scope") -> "_AppliedCall | None":
        """``x.f(…)`` read as the call of the function the field holds in its record's builder:
        none for a plain reader (``_field_calls.PortsReader`` reads it)."""
        return None

    def absent_receiver(self) -> HandlerEffects:
        """The ``:absent`` receiver this reader's binds are read under, read once per reader.
        Kept for the process, its clauses — read when an effect reaches them, with the reader they
        were made with — were shared by every analysis, and counted their sources only in the one
        that read them first."""
        if self._mut_absent is None:
            self._mut_absent = _absent_receiver()
        return self._mut_absent

    def kept_report(
        self, start: _Facts, label: str, active: frozenset[_ReadKey]
    ) -> "_KeptReport | None":
        """The report walked before from ``start`` under ``label`` that a walk with ``active``
        would build again (see ``_KeptReport``)."""
        return next(
            (
                kept
                for kept in self._reports.get(id(start), ())
                if kept.start is start
                and kept.label == label
                and active & kept.checked == kept.active_checked
            ),
            None,
        )

    def keep_report(self, kept: "_KeptReport") -> None:
        """Keep a walked report for the walks that would build it again."""
        self._reports.setdefault(id(kept.start), []).append(kept)

    def facts(self, function: types.FunctionType, bound: _Bound = _NO_BINDINGS) -> _Facts:
        """What ``function`` does when read with ``bound`` (cached) — while a read-summary store
        is asked (``_READ_STORE``), from the summary it kept of the same read when it has one, and
        told what is read here."""
        key = _ReadKey(function, bound.key)
        known = self._facts.get(key)
        store = _READ_STORE.get()
        if known is not None:
            if store is not None:
                store.reused(self, key)
            return known
        if store is not None:
            restored = store.restore(self, key, function, bound)
            if restored is not None:
                self._facts[key] = restored
                return restored
        facts = _Facts()
        self._facts[key] = facts  # recursion sees an (empty) entry, not a loop
        if store is None:
            self.read_into(function, bound, facts)
        else:
            # After the entry: reading a pending value again (the read it was written in) may reach
            # this read again, which sees the entry as a read in full would.
            bound = store.materialized(self, key, bound)
            with store.reading(self, key, function, bound, facts):
                self.read_into(function, bound, facts)
        return facts

    @contextlib.contextmanager
    def reading_again(self, key: _ReadKey, facts: _Facts) -> Iterator[None]:
        """Read ``key`` again into ``facts`` (a store reads a restored read again for a value it
        holds): meanwhile ``key`` holds ``facts``, the entry a read in full under way has, so a read
        that reaches it sees what a read in full would, not the restored facts."""
        kept = self._facts.get(key)
        self._facts[key] = facts
        try:
            yield
        finally:
            if kept is None:
                self._facts.pop(key, None)
            else:
                self._facts[key] = kept

    def read_into(self, function: types.FunctionType, bound: _Bound, facts: _Facts) -> None:
        """Read ``function``'s body with ``bound`` into ``facts`` (what ``facts`` keeps once per key)."""
        optional = _optional_effects_of(function, _location_of(function))
        facts.optional_effects = optional.found
        facts.unresolved.extend(optional.problems)
        located = _locate(function, bound)
        if isinstance(located, Unresolved):
            facts.unresolved.append((located.reason, located.text, located.location))
            return
        self.collect(
            _body_nodes(located.node),
            located.scope,
            located.filename,
            facts,
            generator=_is_generator(located.node),
        )

    def collect(
        self,
        nodes: Iterable[ast.AST],
        scope: "_Scope",
        filename: str,
        facts: _Facts,
        *,
        generator: bool,
    ) -> None:
        for child in nodes:
            if isinstance(child, (ast.Yield, ast.YieldFrom)) and child.value is not None:
                self._performed(child.value, scope, filename, facts)
            elif not generator and isinstance(child, ast.Return) and child.value is not None:
                self._returned(child.value, scope, filename, facts)

    def is_program(self, function: types.FunctionType) -> bool:
        """A generator function, or a factory that returns a Program / effect."""
        if inspect.isgeneratorfunction(function):
            return True
        facts = self.facts(function)
        return bool(facts.effects or facts.calls or facts.handled)

    def _performed(self, expr: ast.expr, scope: _Scope, filename: str, facts: _Facts) -> None:
        """What performing ``expr`` (a yielded value) does: an effect, a Program call, a
        handled scope, a carried Program — or a place the reader cannot follow."""
        # ``(! e)`` yields its bind's name released in place: read as the name (what it holds).
        expr = _released_name(expr) or expr
        location = Location(filename, getattr(expr, "lineno", 0))
        if isinstance(expr, ast.IfExp):
            self._performed(expr.body, scope, filename, facts)
            self._performed(expr.orelse, scope, filename, facts)
            return
        if _adds_nothing(expr, scope):
            return
        if isinstance(expr, (ast.Subscript, ast.Attribute)):
            # ``ports[0]``; ``apart.layers`` — the Program the construction wrote for the field.
            element = scope.resolve(expr)
            if isinstance(element, (_ProgramArg, _ProgramAnyOf)):
                self._performed_passed(element, facts)
                return
        if isinstance(expr, ast.Name):
            argument = scope.resolve(expr)
            if isinstance(argument, ReceivedEffect):
                facts.effects.append((argument.cls, location, True))
                return
            if isinstance(argument, (_ProgramArg, _ProgramAnyOf)):
                self._performed_passed(argument, facts)
                return
            opened = scope.local_values.get(expr.id)
            if opened is not None and _opening(opened, scope) is not None:
                # doeff-hy's bind: ``b.value if (b := open_bind(e)).__class__ is Pure else (yield b)``
                # — what is yielded is the bind it named.
                self._performed(opened, scope, filename, facts)
                return
            choices = scope.reaching(expr.id)
            if choices:
                # A local assigned on several paths (Hy's ``match`` as an expression), or a name
                # bound to one (``(val ask (match …))``): it holds whichever was assigned last —
                # each is read, as both branches of a conditional are (an assigned ``None``
                # performs nothing).
                for value in choices:
                    self._performed(value, scope, filename, facts)
                return
            declared = scope.declared_effects(expr.id) if _unknown(argument) else ()
            if declared:
                # A value the contract types as an effect (``:pre [(: ask (| A B))]``): it performs
                # one of the declared classes.
                for cls in declared:
                    facts.effects.append((cls, location, False))
                return
        call = self._as_call(expr, scope)
        if call is None:
            facts.unresolved.append(
                ("yielded a value that is not a call", ast.unparse(expr), location)
            )
            return
        self._performed_call(call, scope, filename, facts, location)

    def _performed_passed(self, passed: _ProgramArg | _ProgramAnyOf, facts: _Facts) -> None:
        """A Program the caller passed (or an element of the sequence it passed): it runs
        here, read where it was written — each element when the reader cannot tell which."""
        facts.performed_arguments[_identity(passed)] = passed
        for program in _programs_of(passed):
            identity = _identity(program)
            facts.performed_arguments[identity] = program
            visiting = _PERFORMING.get()
            if identity in visiting:
                continue  # a Program reached again while it is being read: its facts are being collected
            token = _PERFORMING.set(visiting | {identity})
            try:
                self._performed(program.expr, program.scope, program.filename, facts)
            finally:
                _PERFORMING.reset(token)

    def _performed_call(
        self, call: ast.Call, scope: _Scope, filename: str, facts: _Facts, location: Location
    ) -> None:
        """A yielded call: a bind, an install, a ``(do! …)`` block, an effect, a Program call."""
        opening = _opening(call, scope)
        if opening is not None:
            self._opened(opening, scope, filename, facts, location)
            return
        form = _install_form(call, scope)
        if form is not None:
            handlers = _read_install(form, scope, filename, self.port_table())
            self._handled(handlers, form.body, scope, filename, facts, location)
            return
        block = _do_block(call, scope)
        if block is not None:
            inner = _scope_of(block, scope.module, parent=scope)
            self.collect(_body_nodes(block), inner, filename, facts, generator=True)
            return
        target = scope.resolve(call.func)
        entries = scope.table_entries(call.func) if _unknown(target) else ()
        if isinstance(target, _Candidates) and not target.sequence:
            self._candidate_call(target, call, scope, filename, facts, location)
        elif isinstance(target, _LocalFunction):
            self._local_call(target, call, scope, facts)
        elif entries and all(_entry_call(entry, call) is not None for entry in entries):
            # A function taken out of a table a module global holds (``for kind, fold in
            # FOLDERS`` / ``TABLE[name]``): the call runs one of them — each is read, as both
            # branches of a conditional are.
            for entry in dict.fromkeys(entries):
                called = _entry_call(entry, call)
                if called is not None:
                    self._program_call(
                        called.target, called.function, called.call, scope, filename, facts, location
                    )
        elif isinstance(target, _Held):
            # A ``partial`` a caller handed in (``(layers-of bridge lendings)``): the call of the
            # function it holds, its arguments first, read where the caller wrote them.
            applied = target.applied(call, scope)
            self._program_call(
                applied.target, applied.function, applied.call, applied.scope, filename, facts, location
            )
        elif target is None:
            # A parameter left at its default None (``_defaulted``): the call raises TypeError
            # where it runs and performs nothing — the body calls it only on a path where it is set.
            pass
        elif _unknown(target) and (field := self.port_field(call, scope)) is not None:
            # ``x.f(…)`` of a record whose type's builder the repo declares (``_port_builders``):
            # the call of the function the field holds there.
            self._program_call(
                field.target, field.function, field.call, field.scope, filename, facts, location
            )
        elif _unknown(target):
            facts.unresolved.append(
                (
                    "yielded a call whose target is not a module-level name",
                    ast.unparse(call.func),
                    location,
                )
            )
        elif _is_effect_class(target):
            facts.effects.append((target, location, False))
            self._carried_arguments(target, call, scope, filename, facts)
            if _runs_built_of(target):
                # An effect whose handler runs the Programs the function it is handed builds
                # (doeff-stream's ``Fold(step, …)``): read as a Program function declaring it is.
                bound = _call_bindings(target, call, scope)
                self._runs_built(target, target, bound, call, scope, filename, facts, location)
        elif (function := _function_of(target)) is not None and not _is_control_class(target):
            self._program_call(target, function, call, scope, filename, facts, location)
        elif not _is_control_class(target):
            facts.unresolved.append(
                (
                    "yielded a call to something that is neither an effect nor a Program function",
                    ast.unparse(call.func),
                    location,
                )
            )

    def _candidate_call(
        self,
        candidates: _Candidates,
        call: ast.Call,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        location: Location,
    ) -> None:
        """Reads a yielded call of a callable picked out of a tuple, as each value it may be.

        Each value is read as both branches of a conditional are.  A ``None`` (what the pick
        falls back to) performs nothing, and a value that is not a Program function is a place
        the reader cannot follow."""
        for value in candidates.values:
            if value is None:
                continue
            if isinstance(value, _LocalFunction):
                # A function written in a caller's body (``_local_alternatives``).
                self._local_call(value, call, scope, facts)
                continue
            called = _entry_call(value, call)
            if called is None or _is_control_class(called.target):
                facts.unresolved.append(
                    (
                        "yielded a call to a picked value that is not a Program function",
                        ast.unparse(call.func),
                        location,
                    )
                )
            elif _is_effect_class(called.target):
                facts.effects.append((called.target, location, False))
            else:
                self._program_call(
                    called.target, called.function, called.call, scope, filename, facts, location
                )

    def _local_call(
        self, local: _LocalFunction, call: ast.Call, scope: _Scope, facts: _Facts
    ) -> None:
        """A yielded call of a lambda / nested def: its body is read where it was written,
        its parameters bound to the arguments known here.  A generator body runs as the
        Program; any other body returns the Program that runs (a lambda's expression, a
        def's ``return``s)."""
        identity = _identity(local)
        if identity in self._local_reads:
            _order_dependent()  # what is read here depends on where the reading started
            return  # a local function calling itself: its body is being read further up
        params = _positional_params(local.node)
        leading = itertools.takewhile(lambda a: not isinstance(a, ast.Starred), call.args)
        passed = [
            Binding(name, _argument_value(argument, scope))
            for name, argument in zip(params, leading, strict=False)
        ]
        bound = _Bound(tuple(b for b in passed if b.value is not UNBOUND))
        inner = _scope_of(local.node, local.scope.module, parent=local.scope, bound=bound)
        self._local_reads.add(identity)
        try:
            match local.node:
                case ast.Lambda(body=body):
                    self._performed(body, inner, local.filename, facts)
                case node if _is_generator(node):
                    self.collect(_body_nodes(node), inner, local.filename, facts, generator=True)
                case node:
                    for child in _body_nodes(node):
                        if isinstance(child, ast.Return) and child.value is not None:
                            self._performed(child.value, inner, local.filename, facts)
        finally:
            self._local_reads.discard(identity)

    def _opened(
        self,
        opening: _Opening,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        location: Location,
    ) -> None:
        """``(<- x e)`` / ``(! e)``: ``e`` runs, and a declared effect's absent / failure
        answer is performed as Absent / Raise in this scope (ADR-DOE-CORE-EFFECTS-003 R13).
        ``:absent F`` wraps the one bind in a receiver turning every Absent inside into Raise."""
        inner = facts if opening.absent is None else _Facts()
        self._performed(opening.operand, scope, filename, inner)
        call = self._as_call(opening.operand, scope)
        target = UNBOUND if call is None else scope.resolve(call.func)
        if target is not UNBOUND and _is_effect_class(target):
            inner.effects.extend((answer, location, False) for answer in _opened_answers(target))
        if opening.absent is not None:
            receiver = replace(self.absent_receiver(), name=f":absent {ast.unparse(opening.absent)}")
            text = ast.unparse(opening.operand)
            facts.handled.append(_HandledFacts((receiver,), inner, text, location))

    def _handled(
        self,
        handlers: Sequence[HandlerEffects],
        body: ast.expr,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        location: Location,
    ) -> None:
        """``body`` run under ``handlers`` (outermost first): a handled scope."""
        inner = _Facts()
        self._performed(body, scope, filename, inner)
        facts.handled.append(_HandledFacts(tuple(handlers), inner, ast.unparse(body), location))

    def _program_call(
        self,
        target: Imported,
        function: types.FunctionType,
        call: ast.Call,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        location: Location,
    ) -> None:
        """``f(...)`` for a Program function, followed with the arguments it is given.

        A Program argument ``f`` runs itself is read inside ``f``; one ``f`` runs under
        its own handler without the reader seeing it (``scheduled(body)``) makes a
        handled scope; the rest are carried by ``f``.
        """
        bound = _call_bindings(function, call, scope)
        performed = self._performed_arguments(function, bound)
        wrapper = _wrapper(target, call, bound, performed)
        if wrapper is not None:
            program = wrapper.program
            self._handled(
                [wrapper.handler], program.expr, program.scope, program.filename, facts, location
            )
            return
        facts.calls.append(_Call(function, bound, location))
        self._carried_arguments(target, call, scope, filename, facts, skip=performed)
        self._runs_built(target, function, bound, call, scope, filename, facts, location)

    def _runs_built(
        self,
        target: Imported,
        function: types.FunctionType | type,
        bound: _Bound,
        call: ast.Call,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        location: Location,
    ) -> None:
        """The Programs ``function`` runs from the values the function it is handed builds
        (``__doeff_runs_built__`` — ``fold(step, …)`` spawns the ``program`` of every ``Run``
        ``step`` answers): each is carried by the declared effect, read where the value was
        built.  A handed function the reader cannot read is a place it cannot follow — what
        the Programs it builds perform is not known, and is not dropped."""
        declared = _runs_built_of(target) or _runs_built_of(function)
        for parameter, carrier in declared.items():
            handed = bound.get(parameter)
            if isinstance(handed, ReceivedEffect) and _runs_built_of(handed.cls):
                # The effect a handler answers, handed to the loop that runs it (doeff-stream's
                # ``fold(effect)`` in ``fold_handler``): its Runs were read where it was performed.
                continue
            if isinstance(handed, _LocalFunction):
                found = self._built_in(handed.node, handed.scope, filename).carried
            elif (builder := _function_of(handed)) is not None:
                found = self._built_by(builder)
            else:
                passed = _passed_arguments(function, call, scope)
                written = next((p.argument for p in passed if p.name == parameter), None)
                text = parameter if written is None else ast.unparse(written)
                unread = _Facts(unresolved=[(_UNREAD_BUILDER, text, location)])
                found = [_Carried(carrier, unread, text, location)]
            facts.carried.extend(replace(built, carrier=carrier) for built in found)

    def _built_by(self, function: types.FunctionType) -> list[_Carried]:
        """The values carrying a Program that ``function`` and the functions it calls build
        (a ``Run(key, program)`` written in a step or in a helper the step calls), read with
        what each call binds.  Library code (the standard library, doeff itself, Hy) builds
        none and is not read."""
        found: list[_Carried] = []
        seen: set[_ReadKey] = set()
        pending: list[tuple[types.FunctionType, _Bound]] = [(function, _NO_BINDINGS)]
        while pending:  # noqa: DOEFF012 - a depth-first walk over the call graph
            called, bound = pending.pop()
            key = _ReadKey(called, bound.key)
            if key in seen:
                continue
            seen.add(key)
            located = _locate(called, bound)
            if isinstance(located, Unresolved):
                text = qualified_name(called)
                found.append(
                    _Carried(
                        called,
                        _Facts(unresolved=[(located.reason, located.text, located.location)]),
                        text,
                        located.location,
                    )
                )
                continue
            built = self._built_in(located.node, located.scope, located.filename, queue_calls=True)
            found.extend(built.carried)
            pending.extend(built.calls)
        return found

    def _built_in(
        self,
        node: FunctionNode,
        scope: _Scope,
        filename: str,
        queue_calls: bool = False,
    ) -> _BuiltIn:
        """The carried values built in ``node`` (each with its Program read where it is
        written), with the functions it calls when ``queue_calls``."""
        found: list[_Carried] = []
        calls: list[tuple[types.FunctionType, _Bound]] = []
        for child in ast.walk(node):
            if not isinstance(child, ast.Call):
                continue
            target = scope.resolve(child.func)
            if _carries_built(target):
                for argument in _declared_fields(target, child):
                    body = _Facts()
                    self._performed(argument, scope, filename, body)
                    location = Location(filename, getattr(argument, "lineno", 0))
                    found.append(_Carried(target, body, ast.unparse(argument), location))
            elif queue_calls and (called := _function_of(target)) is not None:
                if _reads_for_built(called):
                    calls.append((called, _call_bindings(called, child, scope)))
        return _BuiltIn(found, tuple(calls))

    def _returned(self, expr: ast.expr, scope: _Scope, filename: str, facts: _Facts) -> None:
        """A Program factory's ``return f(...)`` / ``return E(...)``; other returns are data."""
        if isinstance(expr, ast.IfExp):
            self._returned(expr.body, scope, filename, facts)
            self._returned(expr.orelse, scope, filename, facts)
            return
        call = self._as_call(expr, scope)
        if call is None:
            return
        if _install_form(call, scope) is not None:
            self._performed(call, scope, filename, facts)
            return
        target = scope.resolve(call.func)
        if target is UNBOUND:
            return
        if _is_effect_class(target) or _function_of(target) is not None:
            self._performed(call, scope, filename, facts)

    def _performed_arguments(
        self, function: types.FunctionType, bound: _Bound
    ) -> frozenset[_Identity]:
        """The Program arguments in ``bound`` that ``function`` (transitively) runs where
        the reader sees what answers them — not beneath a handler it cannot read
        (``scheduled`` runs its body under ``core.prompt()``: read as a wrapper instead)."""
        arguments = {
            _identity(program)
            for binding in bound.bindings
            for program in _passed_programs(binding.value)
        }
        if not arguments:
            return frozenset()
        found: set[_Identity] = set()
        visited: set[_ReadKey] = set()
        pending = [self.facts(function, bound)]
        while pending:  # noqa: DOEFF012 - a depth-first walk over the call graph
            facts = pending.pop()
            found |= facts.performed_arguments.keys() & arguments
            for called in facts.calls:
                key = _ReadKey(called.function, called.bound.key)
                if key not in visited:
                    visited.add(key)
                    pending.append(self.facts(called.function, called.bound))
            pending.extend(
                scope.body
                for scope in facts.handled
                if all(handler.known for handler in scope.handlers)
            )
        return frozenset(found)

    def _carried_arguments(
        self,
        carrier: Imported,
        call: ast.Call,
        scope: _Scope,
        filename: str,
        facts: _Facts,
        *,
        skip: frozenset[_Identity] = frozenset(),
    ) -> None:
        """Programs handed to ``carrier`` in ``call`` (those the callee runs itself skipped),
        and the Program a function handed in a field ``carrier`` declares in
        ``__doeff_runs_carried__`` builds (``Traverse(f, items)`` — ``f``'s body)."""
        for argument in (*call.args, *(keyword.value for keyword in call.keywords)):
            location = Location(filename, getattr(argument, "lineno", 0))
            for program in self._carried_programs(argument, scope):
                if _identity(program) in skip:
                    continue
                body = _Facts()
                self._performed_passed(program, body)
                facts.carried.append(_Carried(carrier, body, _label_of(program), location))
        for argument in _declared_builders(carrier, call):
            if self._carried_programs(argument, scope):
                continue
            built = self._carried_builder(carrier, argument, scope, filename)
            if built is None:
                built = self._carried_value(carrier, argument, scope, filename)
            if built is not None:
                facts.carried.append(built)

    def _carried_value(
        self, carrier: Imported, argument: ast.expr, scope: _Scope, filename: str
    ) -> _Carried | None:
        """A declared field filled with something that is neither a Program call nor a function
        the reader reads: an effect (``Spawn(Tick())`` runs it), the Program a received effect or
        a built value carries (read where it was performed or built — nothing here), or a value
        made at run time (``Spawn(program)`` with ``program`` taken out of data).  The last is a
        place the reader cannot follow: what the carrier runs is not known, and is named instead
        of dropped.  A function value (a builder the reader does not read as a Program) is left
        as before."""
        value = _argument_value(argument, scope)
        if isinstance(value, _LocalFunction) or _function_of(value) is not None:
            return None
        body = _Facts()
        self._performed(argument, scope, filename, body)
        if not (body.effects or body.calls or body.carried or body.unresolved or body.handled):
            return None
        location = Location(filename, getattr(argument, "lineno", 0))
        return _Carried(carrier, body, ast.unparse(argument), location)

    def _carried_builder(
        self, carrier: Imported, argument: ast.expr, scope: _Scope, filename: str
    ) -> _Carried | None:
        """A function ``carrier`` calls to build the Program it runs where it was performed
        (``Traverse``'s ``f``): its body is that Program, read where the function was
        written with its parameters unbound — a ``do``-wrapped local def or lambda (what
        ``for/do`` expands to), a local def or lambda, or a Program function.  A value the
        reader cannot read as a function is not carried, as before."""
        location = Location(filename, getattr(argument, "lineno", 0))
        function = _do_wrapped(argument, scope) or argument
        value = _argument_value(function, scope)
        if isinstance(value, _LocalFunction):
            body = _Facts()
            self._local_call(value, ast.Call(func=function, args=[], keywords=[]), scope, body)
        elif (program := _function_of(value)) is not None and self.is_program(program):
            body = _Facts(calls=[_Call(program, _NO_BINDINGS, location)])
        else:
            return None
        return _Carried(carrier, body, ast.unparse(argument), location)

    def _carried_programs(
        self, argument: ast.expr, scope: _Scope
    ) -> tuple[_ProgramArg | _ProgramAnyOf, ...]:
        """The Programs an argument hands over: one Program, or each element of a
        sequence of them (``f(#((serve-a) (serve-b)))`` — a callee that does not run
        them itself carries them)."""
        passed = _argument_value(argument, scope)
        if isinstance(passed, _ProgramSeq):
            return passed.elements
        program = self._carried_program(argument, scope)
        return () if program is None else (program,)

    def _carried_program(
        self, argument: ast.expr, scope: _Scope
    ) -> _ProgramArg | _ProgramAnyOf | None:
        """The Program an argument hands over: a Program the caller passed on (or an
        element of a sequence it passed), a Program call, or an install form (an effect
        or plain data is not carried).  A conditional (``a() if c else b()``) carries
        itself when either branch is a Program: performing it reads both branches
        (``_performed``)."""
        if isinstance(argument, ast.IfExp):
            branches = (argument.body, argument.orelse)
            if any(self._carried_program(branch, scope) is not None for branch in branches):
                return _ProgramArg(argument, scope)
            return None
        if isinstance(argument, (ast.Name, ast.Subscript)):
            value = scope.resolve(argument)
            if isinstance(value, (_ProgramArg, _ProgramAnyOf)):
                return value
        inner = self._as_call(argument, scope)
        if inner is None:
            return None
        if _install_form(inner, scope) is not None:
            return _ProgramArg(argument, scope)
        target = scope.resolve(inner.func)
        if target is UNBOUND or _is_effect_class(target):
            return None
        function = _function_of(target)
        if function is None or not self.is_program(function):
            return None
        return _ProgramArg(argument, scope)

    @staticmethod
    def _as_call(expr: ast.expr, scope: _Scope) -> ast.Call | None:
        """``expr`` as a call, through a local bound once to one (``x = f(); yield x``), and
        a call of a local partial as the call it makes (``_partial_applied``)."""
        if isinstance(expr, ast.Call):
            return _partial_applied(expr, scope)
        if isinstance(expr, ast.Name) and expr.id in scope.local_calls:
            return _partial_applied(scope.local_calls[expr.id], scope)
        return None


def _adds_nothing(expr: ast.expr, scope: _Scope) -> bool:
    """A yielded value whose performing adds nothing here: ``None``, or the Program the
    received effect carried (``yield effect.program`` — read where the effect was
    performed, see ``ReceivedField``), or the Program a value built in a step carries
    (``case Run(program=program)`` in ``fold`` — read where it was built, see
    ``BuiltField``), or the Program a function field it declares in
    ``__doeff_runs_carried__`` builds (``yield effect.f(item)`` — see ``_builds_carried``)."""
    match expr:
        case ast.Constant(value=None):
            return True
        case ast.Name() | ast.Attribute():
            return isinstance(scope.resolve(expr), (ReceivedField, BuiltField))
        case ast.Call(func=func):
            return _builds_carried(scope.resolve(func))
        case _:
            return False


def _wrapper(
    target: Imported, call: ast.Call, bound: _Bound, performed: frozenset[_Identity]
) -> _Wrapper | None:
    """``f(program)`` read as an install when ``f`` does not visibly run the one Program
    it is given but reads as a handler (``scheduled`` — the scheduler's clauses)."""
    programs = [b.value for b in bound.bindings if isinstance(b.value, _ProgramArg)]
    if len(programs) != 1 or _identity(programs[0]) in performed:
        return None
    from doeff_effect_analyzer import _handler_effects as handler_effects

    handler = handler_effects.analyze_handler(target, name=ast.unparse(call.func))
    return _Wrapper(handler, programs[0]) if handler.known else None


def _is_generator(node: FunctionNode) -> bool:
    """Whether the body yields (a Program body), as opposed to returning one."""
    return any(isinstance(n, (ast.Yield, ast.YieldFrom)) for n in _body_nodes(node))


@dataclass(frozen=True)
class _Located:
    """A function's definition in its module's AST, with the names it sees."""

    node: FunctionNode
    scope: _Scope
    filename: str


def _locate(function: types.FunctionType, bound: _Bound = _NO_BINDINGS) -> _Located | Unresolved:
    """The def (or lambda) of ``function`` in its module's (expanded) AST, with its name scope.

    A method (``Cls.meth``) is read with its first parameter bound to an instance
    of ``Cls``, so ``self.other(...)`` resolves to the class's method.
    """
    module = sys.modules.get(function.__module__)
    if module is None:
        return Unresolved("module not imported", function.__module__, _location_of(function))
    try:
        source = _module_source(module)
    except (OSError, ValueError, TypeError, SyntaxError) as error:
        return Unresolved("source unavailable", str(error), _location_of(function))
    node = source.definitions.find(function)
    if node is None:
        return Unresolved(
            "definition not found in source", function.__qualname__, _location_of(function)
        )
    scope = _scope_of(
        node,
        module,
        bound=_method_self(function, module, node).plus(bound),
        reads_built=bool(_runs_built_of(function)),
    )
    return _Located(node, scope, source.filename)


def _runs_built_of(function: Any) -> Mapping[str, Any]:
    """What a Program function declares in ``__doeff_runs_built__``: parameter name → the
    effect that runs, where the function is performed, the Programs carried by the values the
    function handed in that parameter builds (doeff-stream: ``fold.__doeff_runs_built__ =
    {"step": Spawn}`` — ``fold`` spawns the ``program`` of each ``Run`` its step answers).  A
    carried value is a class that is not an effect and declares the field holding the Program
    in ``__doeff_runs_carried__`` (``Run``).  The declaration may sit on the function or on the
    wrapper its module publishes it as (``@do``)."""
    declared = _function_mark(function, "__doeff_runs_built__")
    return declared if isinstance(declared, Mapping) else {}


def _function_mark(function: Any, attribute: str) -> Any:
    """Read ``attribute`` on ``function`` or on the wrapper its module publishes it as (``@do``)."""
    declared = getattr(function, attribute, None)
    if declared is None and isinstance(function, types.FunctionType):
        published: Any = sys.modules.get(function.__module__)
        for part in _qualname_path(function):
            published = getattr(published, part, None)
        if published is not None and _function_of(published) is function:
            declared = getattr(published, attribute, None)
    return declared


@dataclass(frozen=True)
class _OptionalEffects:
    """Effect classes declared in ``__doeff_optional_effects__``, and any invalid-mark problems."""

    found: frozenset[type] = frozenset()
    problems: tuple[tuple[str, str, Location], ...] = ()


def _optional_effects_of(function: Any, location: Location) -> _OptionalEffects:
    """Effect classes a Program function declares in ``__doeff_optional_effects__`` (performed
    only when an outer handler answers them, e.g. guarded by ``GetOuterHandlers``), plus an
    unresolved entry for anything named there that is not an effect class."""
    declared = _function_mark(function, "__doeff_optional_effects__")
    if declared is None:
        return _OptionalEffects()
    items = list(declared) if isinstance(declared, (tuple, list, frozenset, set)) else [declared]
    found = frozenset(item for item in items if _is_effect_class(item))
    problems = tuple(
        (
            "__doeff_optional_effects__ names something that is not an effect class",
            repr(item),
            location,
        )
        for item in items
        if not _is_effect_class(item)
    )
    return _OptionalEffects(found=found, problems=problems)


def _method_self(
    function: types.FunctionType, module: types.ModuleType, node: FunctionNode
) -> _Bound:
    """A method's ``self`` bound to an instance of its class (so ``self.m()`` resolves)."""
    parts = function.__qualname__.split(".")
    params = _positional_params(node)
    if len(parts) < 2 or "<locals>" in parts or not params:
        return _NO_BINDINGS
    owner: Any = module
    for part in parts[:-1]:
        owner = getattr(owner, part, None)
    if not isinstance(owner, type) or isinstance(
        inspect.getattr_static(owner, parts[-1], None), staticmethod
    ):
        return _NO_BINDINGS
    return _Bound((Binding(params[0], _Instance(owner)),))


def _location_of(function: types.FunctionType) -> Location:
    return Location(function.__code__.co_filename, function.__code__.co_firstlineno)


def _find_function(tree: ast.Module, function: types.FunctionType) -> FunctionNode | None:
    """The def of ``function`` in ``tree`` (qualname path; the closest line on ties).

    A ``lambda`` (``<lambda>`` in the qualname — ``defhandler`` compiles a handler whose
    only clause is ``(resume v)`` to one) is matched by line and parameter names.
    """
    candidates: list[FunctionNode] = [
        definition
        for definition in _definitions_by_path(tree).get(_qualname_path(function), ())
        if not isinstance(definition, ast.ClassDef)
    ]
    if not candidates:
        return None
    code = function.__code__
    return min(
        candidates,
        key=lambda node: _closeness(_definition_lines(node), _definition_params(node), code),
    )


def _qualname_path(function: types.FunctionType) -> tuple[str, ...]:
    """The name path a function's def is indexed under (its qualname without ``<locals>``)."""
    return tuple(part for part in function.__qualname__.split(".") if part != "<locals>")


def _closeness(lines: tuple[int, ...], params: tuple[str, ...], code: types.CodeType) -> "_Closeness":
    """How far a candidate def is from the code object (line first, then parameters) — the
    one measure both the whole tree and the cached index choose by."""
    same_params = params == tuple(code.co_varnames[: code.co_argcount])
    return _Closeness(min(abs(line - code.co_firstlineno) for line in lines), 0 if same_params else 1)


_DEFINITION_INDEX: dict[int, tuple[ast.Module, dict[tuple[str, ...], list[ast.AST]]]] = {}


def _definitions_by_path(tree: ast.Module) -> dict[tuple[str, ...], list[ast.AST]]:
    """Every def / class / lambda of ``tree`` by its name path, built once per tree.

    ``_find_function`` runs for every function the reader follows; walking the whole
    module each time was most of an analysis once expansion was cached. Entries keep
    depth-first order, so ties in ``_find_function`` resolve as before.
    """
    cached = _DEFINITION_INDEX.get(id(tree))
    if cached is not None and cached[0] is tree:
        return cached[1]
    index: dict[tuple[str, ...], list[ast.AST]] = {}

    def walk(members: Iterable[ast.AST], path: tuple[str, ...]) -> None:
        for definition in _direct_definitions(members):
            name = "<lambda>" if isinstance(definition, ast.Lambda) else definition.name
            here = (*path, name)
            index.setdefault(here, []).append(definition)
            walk([definition.body] if isinstance(definition, ast.Lambda) else definition.body, here)

    walk(tree.body, ())
    _DEFINITION_INDEX[id(tree)] = (tree, index)
    return index


@dataclass(frozen=True, order=True)
class _Closeness:
    """Lines between a candidate def and the code object; then 1 when parameters differ
    (two lambdas on one line — ``handle`` inside ``defhandler`` — tell apart by those)."""

    lines: int
    params: int


# --------------------------------------------------------------------------- report


def analyze_program(
    target: Any,
    *,
    bindings: Mapping[str, Any] | None = None,
    port_builders: "tuple[PortBuilder, ...] | None" = None,
) -> ProgramEffects:
    """Effects of a Program function (object, or ``"module:attr"``), following calls.

    ``bindings`` binds the target's parameters (``{"foundation": production_handlers}``)
    so what the body does with them is read; a ``functools.partial`` target binds
    its arguments the same way.  The target's module is imported (to resolve
    names); no Program is run.  ``port_builders`` = the builders of port records the
    analysis reads fields from (``_port_builders``); None = the table of the nearest
    pyproject.toml above the target's module that has one.
    """
    obj = resolve_target(target) if isinstance(target, str) else target
    positional: tuple[Any, ...] = ()
    keywords: dict[str, Any] = {}
    if isinstance(obj, functools.partial):
        positional, keywords, obj = obj.args, dict(obj.keywords), obj.func
    function = _function_of(obj)
    if function is None:
        raise TypeError(f"{target!r} is not a Program function (@do / defk / generator)")
    bound = bindings_for(function, positional=positional, keywords={**keywords, **(bindings or {})})
    # ``_field_calls`` reads this module's names, so it is imported when first needed.
    from doeff_effect_analyzer._field_calls import ports_reader

    table = table_for(function) if port_builders is None else port_builders
    return _report(
        ports_reader(table),
        function,
        bound,
        label=str(target) if isinstance(target, str) else qualified_name(function),
    )


def _report(
    reader: _Reader,
    root: types.FunctionType,
    bound: _Bound,
    *,
    label: str,
    active: frozenset[_ReadKey] = frozenset(),
) -> ProgramEffects:
    """The report of one Program function read with ``bound``."""
    key = _ReadKey(root, bound.key)
    return _report_facts(reader, reader.facts(root, bound), label=label, active=active | {key})


def _report_facts(
    reader: _Reader,
    start: _Facts,
    *,
    label: str,
    active: frozenset[_ReadKey] = frozenset(),
) -> ProgramEffects:
    """Effects of ``start`` and of every Program function it calls (transitively).

    ``active`` = the functions being reported further up (a recursion through a
    handled scope or a carrier stops there — its effects are already counted).
    """
    return _walk(reader, start, label, active).report


@dataclass(frozen=True)
class _KeptReport:
    """A report ``_walk`` built from ``start`` under ``label``, kept on the reader.

    ``active`` decides a walk only where the walk looks a call up in what it has seen (``checked``
    — its own lookups and those of the walks it nests): a walk from the same facts under the same
    label whose ``active`` holds the same of those keys (``active_checked``) takes the same bodies
    in the same order, so it builds this report — and reads nothing this one did not.  Before, every
    walk that reached a body reported the handled scopes and carried Programs in it again: 7,000 -
    17,500 reports from 800 - 1,900 bodies in one closure check."""

    start: _Facts
    label: str
    active_checked: frozenset[_ReadKey]
    checked: frozenset[_ReadKey]
    report: ProgramEffects


def _walk(
    reader: _Reader, start: _Facts, label: str, active: frozenset[_ReadKey]
) -> _KeptReport:
    """The report of ``start`` (see ``_report_facts``), kept on ``reader`` with the lookups it made."""
    kept = reader.kept_report(start, label, active)
    if kept is not None:
        return kept
    effects: list[EffectUse] = []
    carried: list[CarriedProgram] = []
    unresolved: list[Unresolved] = []
    handled: list[HandledProgram] = []
    seen: dict[_ReadKey, list[frozenset[type]]] = {key: [frozenset()] for key in active}
    checked: set[_ReadKey] = set()

    def nested(body: _Facts, text: str, path: frozenset[_ReadKey]) -> ProgramEffects:
        """The report of a handled scope or a carried Program in a body walked here (its
        lookups are this walk's too)."""
        inner = _walk(reader, body, text, path)
        checked.update(inner.checked)
        return inner.report

    def absorb(
        facts: _Facts,
        via: tuple[str, ...],
        path: frozenset[_ReadKey],
        optional: frozenset[type],
    ) -> None:
        """Add one body's facts, then the bodies it calls (each once per stricter optional set)."""
        here_optional = optional | facts.optional_effects
        effects.extend(
            EffectUse(
                effect,
                location,
                via,
                forwarded,
                optional=bool(
                    here_optional and any(issubclass(effect, cls) for cls in here_optional)
                ),
            )
            for effect, location, forwarded in facts.effects
        )
        unresolved.extend(
            Unresolved(reason, text, location, via) for reason, text, location in facts.unresolved
        )
        # A carried Program that recurses into one being reported (``path``) stops there: its
        # calls into ``path`` are skipped.
        carried.extend(
            CarriedProgram(
                carrier=item.carrier,
                program=nested(item.body, item.label, path),
                location=item.location,
                via=via,
            )
            for item in facts.carried
        )
        handled.extend(
            HandledProgram(
                handlers=scope.handlers,
                program=nested(scope.body, scope.text, path),
                location=scope.location,
                via=via,
            )
            for scope in facts.handled
        )
        for call in facts.calls:
            call_key = _ReadKey(call.function, call.bound.key)
            checked.add(call_key)
            prior = seen.get(call_key)
            if prior is not None and any(prev <= here_optional for prev in prior):
                continue
            seen.setdefault(call_key, []).append(here_optional)
            absorb(
                reader.facts(call.function, call.bound),
                (*via, qualified_name(call.function)),
                path | {call_key},
                here_optional,
            )

    absorb(start, (), active, frozenset())
    report = ProgramEffects(
        target=label,
        effects=tuple(effects),
        carried=tuple(carried),
        unresolved=tuple(unresolved),
        handled=tuple(handled),
    )
    kept = _KeptReport(start, label, active & checked, frozenset(checked), report)
    reader.keep_report(kept)
    return kept

