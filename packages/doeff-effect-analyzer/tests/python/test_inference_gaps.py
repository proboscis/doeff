"""Five inference gaps of the effect analysis, each with a counter-example.

Found while writing doeff-cluster's "is the job closed under the production
foundation" check (#833, foundation_check.hy), whose fixture had to fall back to
``defn`` builders and two-form handler clauses:

1. handlers a Program installs itself (``with-handlers`` / ``with-handler`` /
   ``handle``) were not subtracted — the body was a carried Program;
2. an env builder was read only as a plain function returning a list literal,
   not as ``defk`` / ``deff`` (whose contract wraps the returned value);
3. Python handler factories built around an object's method
   (``handler(runtime.handle)`` — doeff-time's clocks) were unknown, and an
   unreadable factory had no way to declare what it handles;
4. a foundation taken as a parameter (``(defk job [foundation] …)``) could not be
   followed;
5. a ``defhandler`` value whose only clause is ``(resume v)`` compiles to a lambda
   and was "not found in source".
"""

import importlib
from pathlib import Path
from unittest import mock

import pytest
from doeff_effect_analyzer import CheckCoverage, effect_analysis
from doeff_effect_analyzer._cli import main
from doeff_effect_analyzer._handler_effects import (
    Basis,
    HandlerEffects,
    analyze_env,
    analyze_handler,
    check_coverage,
    residual,
)
from doeff_effect_analyzer._program_effects import (
    ExactDeclaration,
    SuppliedDeclaration,
    analyze_program,
)

pytest.importorskip("hy")
pytest.importorskip("doeff_hy")
pytest.importorskip("doeff_time")

EFFECTS_PY = """\
from dataclasses import dataclass

from doeff import EffectBase


class Ping(EffectBase):
    pass


class Raw(EffectBase):
    pass


class Tick(EffectBase):
    pass


@dataclass(frozen=True)
class Nap(EffectBase):
    seconds: float


class Unseen(EffectBase):
    pass
"""

HANDLERS_HY = """\
(require doeff-hy.macros [defhandler <-])
(import doeff_core_effects._effects [Ask])
(import {pkg}.effects [Ping Raw Tick Nap])

(defhandler translate
  {:tags {:context "analyzer-test" :role "protocol"}}
  (Ping [] (<- r (Raw)) (resume r)))

;; The only clause is (resume v): defhandler compiles the dispatcher to a lambda.
(defhandler raw-world
  {:tags {:context "analyzer-test" :role "foundation"}}
  (Raw [] (resume 1)))

(defhandler ticker
  {:tags {:context "analyzer-test" :role "foundation"}}
  (Tick [] (resume None)))

(defhandler nap-clock
  {:tags {:context "analyzer-test" :role "foundation"}}
  (Nap [seconds] (<- (Tick)) (resume None)))

(defhandler fixed-settings [value]
  {:tags {:context "analyzer-test" :role "foundation"}}
  (Ask [key] (resume value)))

;; The clause runs a Program the factory is given: what it performs cannot be followed.
(defhandler pinged-by [make]
  {:tags {:context "analyzer-test" :role "foundation"}}
  (Ping [] (<- r (make)) (resume r)))
"""

RUNTIMES_PY = """\
from doeff import Pass, Transfer, do
from doeff import handler as _program_handler

from {pkg}.effects import Nap, Tick, Unseen


class TickRuntime:
    def __init__(self, step):
        self._step = step
        self._handler = self.handle  # the doeff_time.sim_time_handler shape

    @do
    def handle(self, effect, k):
        if isinstance(effect, Tick):
            yield self._advance()
            return (yield Transfer(k, None))
        yield Pass(effect, k)

    @do
    def _advance(self):
        yield Nap(self._step)


def method_tick_handler(step=1.0):
    runtime = TickRuntime(step)
    return _program_handler(runtime.handle)


def attribute_tick_handler(step=1.0):
    runtime = TickRuntime(step)
    return _program_handler(runtime._handler)


_TABLE = {Unseen: None}


def _table_dispatch(effect, k):
    if type(effect) not in _TABLE:
        return (yield Pass(effect, k))
    return (yield Transfer(k, _TABLE[type(effect)]))


def table_handler():
    return _program_handler(do(_table_dispatch))


def declared_table_handler():
    return _program_handler(do(_table_dispatch))


declared_table_handler.__doeff_handles__ = (Unseen,)
declared_table_handler.__doeff_effects__ = ()


def opening_wrapper(name):
    # A body wrapper: answers no effect, performs Tick before running the body it is given
    # (the shape of doeff-records' records-signal-handler — clauses cannot be read).
    @do
    def wrap(body):
        yield Tick()
        return (yield body)

    wrap._doeff_is_handler_fn = True
    return wrap


opening_wrapper.__doeff_handles__ = ()
opening_wrapper.__doeff_effects__ = (Tick,)


def undeclared_opening_wrapper(name):
    # The same wrapper without the marks.
    @do
    def wrap(body):
        yield Tick()
        return (yield body)

    wrap._doeff_is_handler_fn = True
    return wrap


def half_declared_table_handler():
    return _program_handler(do(_table_dispatch))


half_declared_table_handler.__doeff_handles__ = (Unseen,)


def mislabelled_tick_handler(step=1.0):
    runtime = TickRuntime(step)
    return _program_handler(runtime.handle)


mislabelled_tick_handler.__doeff_handles__ = (Unseen,)
mislabelled_tick_handler.__doeff_effects__ = ()


def early_return_handlers(flag):
    from {pkg}.handlers import nap_clock, ticker

    if flag:
        return [ticker]
    return [ticker, nap_clock]
"""

ENVS_HY = """\
(require doeff-hy.macros [defk deff <- val])
(import doeff [DoExpr with-handlers])
(import doeff_core_effects._handlers [state])
(import doeff_core_effects._scheduler [scheduled])
(import doeff_time [sync-time-handler])
(import {pkg}.handlers [translate raw-world ticker nap-clock fixed-settings])
(import {pkg}.runtimes [table-handler])

(defk translation-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  [translate])

(defk production-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  (val clock (sync-time-handler))
  [(state) clock (fixed-settings "1") raw-world])

(defk forgetful-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  [(state) (fixed-settings "1") raw-world])

(deff plain-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  [(state) (sync-time-handler) (fixed-settings "1") raw-world])

(defk layered-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  (<- base list (translation-handlers))
  [#* base ticker])

(defk opaque-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  [(table-handler)])

(defk no-handlers []
  {:pre [] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  [])

(defk chosen-handlers [flag]
  {:pre [(: flag bool)] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  (if flag [translate ticker] [translate ticker]))

(defk branching-handlers [flag]
  {:pre [(: flag bool)] :post [(: % list)] :tags {:context "analyzer-test" :role "foundation"}}
  (if flag [ticker] [ticker nap-clock]))

(deff production-foundation [program]
  {:pre [(: program DoExpr)] :post [(: % DoExpr)] :tags {:context "analyzer-test" :role "foundation"}}
  (with-handlers [(state) (sync-time-handler) (fixed-settings "1") raw-world] program))

;; The doeff-cluster foundation shape (#833, e69d08a2): a defk that runs the body it is
;; given under its own handlers and the scheduler.
(defk scheduled-foundation [program]
  {:pre [(: program DoExpr)] :post [(: % int)] :tags {:context "analyzer-test" :role "foundation"}}
  (<- r (scheduled (with-handlers [(state) (sync-time-handler) (fixed-settings "1") raw-world] program)))
  r)
"""

PROGRAMS_HY = """\
(require doeff-hy.macros [defk <-])
(require doeff-hy.handle [with-handler handle])
(import collections.abc [Callable])
(import doeff [with-handlers])
(import doeff_core_effects._effects [Ask])
(import doeff_core_effects._scheduler [Spawn Wait])
(import doeff_time [Delay])
(import {pkg}.effects [Ping Tick Nap])
(import {pkg}.handlers [translate ticker nap-clock pinged-by])
(import {pkg}.runtimes [table-handler])
(import {pkg}.envs [production-handlers])

(defk child []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- a (Ping))
  a)

(defk business []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- a (Ping))
  (<- (Delay 1.0))
  (<- b (Ask "ROUNDS"))
  (<- t (Spawn (child)))
  (<- c (Wait t))
  (+ a c))

(defk napping []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Nap 1.0))
  (<- (Tick))
  1)

(defk translated []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [translate] (business)))
  r)

(defk clock-outside []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [ticker nap-clock] (napping)))
  r)

(defk clock-inside []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [nap-clock ticker] (napping)))
  r)

(defk macro-scoped []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handler [ticker nap-clock] (napping)))
  r)

(defk inline-scoped []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (handle (napping) (Nap [seconds] (resume None))))
  r)

(defk inline-performing []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (handle (napping) (Tick [] (<- (Ping)) (resume None))))
  r)

(defk unreadable-scoped []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [(table-handler)] (napping)))
  r)

(defk looping [n]
  {:pre [(: n int)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Tick))
  (<- r (with-handlers [ticker] (looping (- n 1))))
  r)

(defk recursive-inline []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (handle (napping) (Tick [] (<- (recursive-inline)) (resume None))))
  r)

(defk job [foundation]
  {:pre [(: foundation Callable)] :post [(: % int)] :tags {:context "analyzer-test" :role "entry"}}
  (<- base list (foundation))
  (<- r (with-handlers base (translated)))
  r)

(defk launcher []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "entry"}}
  (<- r (job production-handlers))
  r)

(defk wrapped-job [foundation]
  {:pre [(: foundation Callable)] :post [(: % int)] :tags {:context "analyzer-test" :role "entry"}}
  (<- r (foundation (translated)))
  r)

(defk pinged [make]
  {:pre [(: make Callable)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [(pinged-by make)] (child)))
  r)

(defk not-pinged [make]
  {:pre [(: make Callable)] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (with-handlers [(pinged-by make)] (napping)))
  r)
"""


OUTCOMES_HY = """\
(require doeff-hy.macros [defk defeffect do! <- absent-as on-raise])
(import collections.abc [Callable])
(import dataclasses [dataclass])
(import doeff [Ok Err])
(import doeff_core_effects._effects [Absent])
(import doeff_core_effects._outcomes [result])
(import doeff_core_effects._outcomes :as outcomes)
(import {pkg}.effects [Tick Ping])

(defclass [(dataclass :frozen True)] Gone [] #^ str key)
(defclass [(dataclass :frozen True)] Down [] #^ str detail)
(defclass [(dataclass :frozen True)] Refused [] #^ str why)

;; <- opens the answer: Gone is performed as Absent, Down as Raise(Down), in the binder's scope.
(defeffect Lookup
  {:fields [(: key str)] :answer (| str Gone Down) :absent [Gone] :failure [Down]
   :tags {:context "analyzer-test" :role "intent"}})

(defeffect Peek
  {:fields [(: key str)] :answer (| str None) :tags {:context "analyzer-test" :role "intent"}})

(defk looking []
  {:pre [] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- v (Lookup "k"))
  v)

(defk peeking []
  {:pre [] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- v (Peek "k"))
  v)

;; :absent turns every Absent inside the one bind into Raise(Refused).
(defk looking-or-refused []
  {:pre [] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- v (Lookup "k") :absent (Refused "no row"))
  v)

(defk looked-up []
  {:pre [] :post [(: % (| Ok Err))] :tags {:context "analyzer-test" :role "program"}}
  (<- r (result (looking)))
  r)

(defk missing []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- (Tick))
  (<- (Absent "no row"))
  1)

;; absent-as wraps its body in direct_bind(token, body): the body still runs.
(defk defaulted []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (absent-as 0 (missing)))
  r)

;; Each <- written inside the do! is wrapped too: open_bind(direct_bind(token, e)).
(defk defaulted-inline []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (absent-as 0 (do! (<- (Ping)) (<- n (missing)) n)))
  r)

;; on-raise expands to on_raise(case …)(<local def>()): the handler the factory returns is
;; applied to the call of the local def the do! made.
(defk recovered-inline []
  {:pre [] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (on-raise (do! (<- (Ping)) (<- v (looking)) v) (Down d) d))
  r)

;; The function absent_as called without the macro: nothing wraps the (do! …) it is handed.
(defk defaulted-unmarked []
  {:pre [] :post [(: % int)] :tags {:context "analyzer-test" :role "program"}}
  (<- r ((outcomes.absent-as 0) (do! (<- (Ping)) (<- n (missing)) n)))
  r)

;; on-raise handed a match: Hy binds the match's value to an anonymous local on each branch and
;; hands that name to on_raise(case …)(name).
(defk recovered-match [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (on-raise (match flag True (looking) _ (looking-or-refused)) (Down d) d))
  r)

;; The same match bound to a name first (val ask (match …)) and the name handed on: a chain of
;; aliases ending at the anonymous local the branches assign.
(defk recovered-aliased [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (val ask (match flag True (looking) _ (looking-or-refused)))
  (<- r (on-raise ask (Down d) d))
  r)

;; Counter-examples: one branch performs a Tick nothing answers.  It must still leave the body.
(defk recovered-match-ticking [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (on-raise (match flag True (looking) _ (Tick)) (Down d) d))
  r)

(defk recovered-aliased-ticking [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (val ask (match flag True (Tick) _ (looking)))
  (<- r (on-raise ask (Down d) d))
  r)

;; A function handed to a callee that runs its call inside on-raise (pages-joined's ask-of).  The
;; callee's call of the parameter is the call of the function the caller wrote.
(defk asked-guarded [ask-of]
  {:pre [(: ask-of Callable)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (<- r (on-raise (ask-of 1) (Down d) d))
  r)

;; The function chosen by a match bound to a name first: Hy binds each branch's function to one
;; anonymous local (a def when the parameters are annotated, a lambda when not) and the name
;; stands for that local.
(defk asked-by-match [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (val ask-of (match flag
                True (fn [#^ int n] (looking))
                _ (fn [n] (looking-or-refused))))
  (<- r (asked-guarded ask-of))
  r)

;; Counter-examples: a branch performs a Tick nothing answers, and a branch holds a function the
;; reader cannot read (a parameter's).  Neither may be dropped.
(defk asked-by-match-ticking [flag]
  {:pre [(: flag bool)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (val ask-of (match flag
                True (fn [#^ int n] (Tick))
                _ (fn [n] (looking))))
  (<- r (asked-guarded ask-of))
  r)

(defk asked-by-match-unreadable [flag other]
  {:pre [(: flag bool) (: other Callable)] :post [(: % str)] :tags {:context "analyzer-test" :role "program"}}
  (val ask-of (match flag
                True (fn [#^ int n] (looking))
                _ other))
  (<- r (asked-guarded ask-of))
  r)
"""


@pytest.fixture
def pkg(make_package) -> str:
    return make_package(
        {
            "effects.py": EFFECTS_PY,
            "handlers.hy": HANDLERS_HY,
            "runtimes.py": RUNTIMES_PY,
            "envs.hy": ENVS_HY,
            "programs.hy": PROGRAMS_HY,
            "outcomes.hy": OUTCOMES_HY,
        }
    )


def _short(names) -> set[str]:
    return {name.rsplit(".", 1)[-1] for name in names}


def _types(types_) -> set[str]:
    return {t.__name__ for t in types_}


def _spawn(carrier) -> bool:
    return getattr(carrier, "__name__", None) == "Spawn"


def _scheduler() -> HandlerEffects:
    return analyze_handler("doeff_core_effects._scheduler:scheduled", name="scheduled")


# --------------------------------------------------------------------------- 1. handlers installed inside


def test_handlers_installed_inside_are_subtracted(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:translated")

    [scope] = report.handled
    assert [h.name for h in scope.handlers] == ["translate"]
    assert "Ping" in _short(scope.program.effect_names)
    # Ping is answered inside; what translate performs for it (Raw) leaves instead.
    assert "Ping" not in _short(report.effect_names)
    assert {"Raw", "DelayEffect", "Ask", "Spawn", "Wait"} <= _short(report.effect_names)
    assert report.carried == ()  # the body is not a carried Program any more


def test_the_handler_list_runs_from_the_innermost_out(pkg: str) -> None:
    # [outer inner]: nap-clock (inner) answers Nap by performing Tick, which the
    # outer ticker answers.  Reversed, nap-clock is outside ticker and its Tick leaves.
    outside = analyze_program(f"{pkg}.programs:clock_outside")
    inside = analyze_program(f"{pkg}.programs:clock_inside")

    assert outside.effect_types == frozenset()
    assert _types(inside.effect_types) == {"Tick"}
    [escape] = inside.residual.escapes
    assert escape.by == "nap_clock"


def test_with_handler_and_handle_expansions_are_read(pkg: str) -> None:
    macro = analyze_program(f"{pkg}.programs:macro_scoped")
    inline = analyze_program(f"{pkg}.programs:inline_scoped")
    performing = analyze_program(f"{pkg}.programs:inline_performing")

    assert macro.effect_types == frozenset()  # ticker(nap_clock(napping()))
    assert [len(s.handlers) for s in macro.handled] == [1]
    assert _types(inline.effect_types) == {"Tick"}  # handle answers Nap only
    [inline_handler] = inline.handled[0].handlers
    assert inline_handler.basis is Basis.CLAUSES
    # handle's clause performs Ping (a local def, not a lambda): Ping leaves, Tick does not.
    assert _types(performing.effect_types) == {"Nap", "Ping"}


def test_an_unreadable_handler_inside_is_not_counted_as_handling(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:unreadable_scoped")

    assert _types(report.effect_types) == {"Nap", "Tick"}  # passes everything through
    assert report.residual.unknown_handlers == ("table_handler()",)
    coverage = check_coverage(report, analyze_env(f"{pkg}.envs:production_handlers"))
    assert not coverage.complete
    assert "table_handler()" in coverage.unknown_handlers


def test_residual_through_an_env_and_recursion_through_a_scope(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:translated")
    env = [_scheduler(), *analyze_env(f"{pkg}.envs:production_handlers")]

    assert residual(report, env, include=_spawn).escapes == ()
    left = residual(report, analyze_env(f"{pkg}.envs:forgetful_handlers"), include=_spawn)
    assert {"DelayEffect", "Spawn", "Wait"} <= _types(left.effect_types)

    looping = analyze_program(f"{pkg}.programs:looping")  # terminates
    assert _types(looping.effect_types) == {"Tick"}
    # A `handle` clause that runs the Program installing it again: the inner visit is the
    # same handler (its Tick clause answers there), and what leaves the clause is worked
    # out until nothing more is added (test_handlers_installed_again.py) — not a hang.
    # Only Nap leaves, and no handler is left unread.
    recursive = analyze_program(f"{pkg}.programs:recursive_inline")
    assert _types(recursive.effect_types) == {"Nap"}
    assert recursive.residual.unknown_handlers == ()


# --------------------------------------------------------------------------- 2. defk / deff builders


def test_defk_and_deff_builders_are_read(pkg: str) -> None:
    # production-handlers binds the clock with val first; plain-handlers is a deff.
    for builder in ("production_handlers", "plain_handlers"):
        env = analyze_env(f"{pkg}.envs:{builder}")
        assert [h.name for h in env] == [
            "state()",
            "sync_time_handler()",
            "fixed_settings('1')",
            "raw_world",
        ], builder
        assert all(h.known for h in env), [h.to_dict() for h in env]
        assert "DelayEffect" in _types(env[1].handled)


def test_a_builder_spreading_another_builder(pkg: str) -> None:
    env = analyze_env(f"{pkg}.envs:layered_handlers")

    assert [h.name for h in env] == ["translate", "ticker"]
    assert all(h.known for h in env)


def test_a_defk_builder_that_forgets_the_clock_leaves_a_gap(pkg: str) -> None:
    program = analyze_program(f"{pkg}.programs:translated")
    env = [_scheduler(), *analyze_env(f"{pkg}.envs:forgetful_handlers")]

    coverage = check_coverage(program, env, include=_spawn)

    assert [gap.effect.__name__ for gap in coverage.gaps] == ["DelayEffect"]


# --------------------------------------------------------------------------- 3. Python handler factories


def test_doeff_time_clock_factories_are_read_from_their_clauses() -> None:
    for factory in ("sync_time_handler", "async_time_handler", "sim_time_handler"):
        handler = analyze_handler(f"doeff_time:{factory}")
        assert handler.basis is Basis.CLAUSES, handler.to_dict()
        assert {"DelayEffect", "GetTimeEffect", "ScheduleAtEffect"} <= _types(handler.handled)


def test_a_factory_around_an_object_method_and_an_init_attribute(pkg: str) -> None:
    for factory in ("method_tick_handler", "attribute_tick_handler"):
        handler = analyze_handler(f"{pkg}.runtimes:{factory}")
        [clause] = handler.clauses
        assert clause.handles.__name__ == "Tick"
        # self._advance() is followed as the instance's method.
        assert _short(clause.emits.effect_names) == {"Nap"}, factory


def test_a_factory_whose_clauses_cannot_be_read_uses_its_declaration(pkg: str) -> None:
    unread = analyze_handler(f"{pkg}.runtimes:table_handler")
    declared = analyze_handler(f"{pkg}.runtimes:declared_table_handler")
    half = analyze_handler(f"{pkg}.runtimes:half_declared_table_handler")

    assert unread.basis is Basis.UNREAD
    assert not unread.known
    assert declared.basis is Basis.DECLARED
    assert _types(declared.handled) == {"Unseen"}
    assert declared.clauses[0].emits.effect_names == []
    # Declaring what it answers without what it performs is not enough.
    assert half.basis is Basis.UNREAD
    assert any("__doeff_effects__" in u.reason for u in half.unresolved)


def test_a_body_wrapper_that_answers_nothing_declares_what_it_performs(pkg: str) -> None:
    wrapper = analyze_handler(f"{pkg}.runtimes:opening_wrapper")
    undeclared = analyze_handler(f"{pkg}.runtimes:undeclared_opening_wrapper")

    # Counter-example: an empty __doeff_handles__ used to leave the wrapper unread (unknown).
    assert wrapper.basis is Basis.DECLARED
    assert wrapper.handled == frozenset()
    assert wrapper.performs is not None
    assert _short(wrapper.performs.effect_names) == {"Tick"}
    assert undeclared.basis is Basis.UNREAD
    # What it performs goes to the handlers outside it: a gap without one, closed with one.
    assert _types(gap.effect for gap in check_coverage([], [wrapper]).gaps) == {"Tick"}
    closed = check_coverage([], [analyze_handler(f"{pkg}.handlers:ticker"), wrapper])
    assert closed.complete, closed


def test_a_supplied_declaration_reads_an_unreadable_handler_where_it_is_placed(pkg: str) -> None:
    # The caller knows what the unreadable table_handler() answers (Nap) and performs when it
    # answers (Ping): the handler is read from that, so what it performs goes outward — to a
    # handler that answers it, or a gap named after the handler — and it is not named unknown.
    effects = importlib.import_module(f"{pkg}.effects")
    report = analyze_program(f"{pkg}.programs:unreadable_scoped")
    supplied = (SuppliedDeclaration("table_handler(", (effects.Nap,), (effects.Ping,)),)

    bare = check_coverage(report, [], supplied=supplied)
    assert bare.unknown_handlers == ()
    assert {(gap.effect.__name__, gap.origin) for gap in bare.gaps} == {
        ("Tick", report.target),
        ("Ping", "table_handler()"),
    }
    env = [
        analyze_handler(f"{pkg}.handlers:raw_world"),
        analyze_handler(f"{pkg}.handlers:translate"),
        analyze_handler(f"{pkg}.handlers:ticker"),
    ]
    answered = check_coverage(report, env, supplied=supplied)
    assert answered.complete, answered
    # Counter-example: without the declaration the handler stays unknown and absorbs nothing.
    unsupplied = check_coverage(report, env)
    assert unsupplied.unknown_handlers == ("table_handler()",)
    assert _types(gap.effect for gap in unsupplied.gaps) == {"Nap"}
    # A declaration for another name leaves it unknown.
    other = (SuppliedDeclaration("other_handler(", (effects.Nap,), (effects.Ping,)),)
    assert check_coverage(report, env, supplied=other).unknown_handlers == ("table_handler()",)


def test_an_exact_declaration_reads_only_the_handler_of_that_name(pkg: str) -> None:
    # ExactDeclaration.name is the whole name of the handler, where SuppliedDeclaration.part
    # is a part of it: a handler whose name only contains the text is not declared.
    effects = importlib.import_module(f"{pkg}.effects")
    report = analyze_program(f"{pkg}.programs:unreadable_scoped")
    env = [
        analyze_handler(f"{pkg}.handlers:raw_world"),
        analyze_handler(f"{pkg}.handlers:translate"),
        analyze_handler(f"{pkg}.handlers:ticker"),
    ]
    handler_name = "table_handler()"

    exact = (ExactDeclaration(handler_name, (effects.Nap,), (effects.Ping,)),)
    answered = check_coverage(report, env, supplied=exact)
    assert answered.unknown_handlers == ()
    assert answered.complete, answered

    # Counter-example: the same text as a part of the name declares it (the old meaning kept) ...
    contained = (SuppliedDeclaration("table_handler", (effects.Nap,), (effects.Ping,)),)
    assert check_coverage(report, env, supplied=contained).unknown_handlers == ()
    # ... but as a whole name, a text the handler's name only contains declares nothing.
    for text in ("table_handler", "able_handler()", f"wrapped({handler_name})"):
        partial = (ExactDeclaration(text, (effects.Nap,), (effects.Ping,)),)
        unread = check_coverage(report, env, supplied=partial)
        assert unread.unknown_handlers == (handler_name,), text
        assert _types(gap.effect for gap in unread.gaps) == {"Nap"}, text


def test_a_kept_answer_for_one_kind_of_declaration_does_not_answer_the_other(
    pkg: str, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # The same text as a part of the name (``SuppliedDeclaration``) declares the unreadable
    # table_handler(); as the whole name (``ExactDeclaration``) it declares nothing.  An answer
    # kept in the result cache for one must not be given for the other.
    from doeff import run

    monkeypatch.setenv("DOEFF_EFFECT_ANALYZER_CACHE", str(tmp_path / "cache"))
    monkeypatch.delenv("DOEFF_EFFECT_ANALYZER_RESULT_CACHE", raising=False)
    effects = importlib.import_module(f"{pkg}.effects")
    target = f"{pkg}.programs:unreadable_scoped"
    handles, performs = (effects.Nap,), (effects.Ping,)

    def checked(declaration: SuppliedDeclaration | ExactDeclaration):
        asked = CheckCoverage(target, supplied=(declaration,))
        return run(effect_analysis(result_cache=True)(asked))

    reads = mock.Mock(wraps=analyze_program)
    monkeypatch.setattr("doeff_effect_analyzer._effects.analyze_program", reads)

    part = SuppliedDeclaration("table_handler", handles, performs)
    exact = ExactDeclaration("table_handler", handles, performs)
    declared = checked(part)
    assert declared.unknown_handlers == ()
    assert checked(part) == declared
    assert reads.call_count == 1  # the second answer was kept
    # Counter-example: the same text as a whole name must read the Program again and leave the
    # handler unknown, not answer from what was kept for the part.
    undeclared = checked(exact)
    assert reads.call_count == 2
    assert undeclared.unknown_handlers == ("table_handler()",)
    assert undeclared != declared
    assert checked(exact) == undeclared
    assert reads.call_count == 2


def test_a_declaration_that_disagrees_with_the_clauses_is_reported(pkg: str) -> None:
    handler = analyze_handler(f"{pkg}.runtimes:mislabelled_tick_handler")

    assert handler.basis is Basis.CLAUSES
    assert _types(handler.handled) == {"Tick"}
    assert any("differs from the clauses" in u.reason for u in handler.unresolved)


# --------------------------------------------------------------------------- 4. a foundation taken as a parameter


def test_an_unbound_foundation_is_unresolved_not_closed(pkg: str) -> None:
    report = analyze_program(f"{pkg}.programs:job")

    assert any(u.text == "foundation" for u in report.unresolved)
    assert report.residual.unknown_handlers == ("foundation()",)
    assert not check_coverage(report, [_scheduler()], include=_spawn).complete
    # (foundation (translated)) unbound: the body is not followed, so not complete either.
    wrapped = check_coverage(
        analyze_program(f"{pkg}.programs:wrapped_job"), [_scheduler()], include=_spawn
    )
    assert wrapped.gaps == ()
    assert [u.text for u in wrapped.unresolved] == ["foundation"]
    assert not wrapped.complete


def test_a_bound_foundation_is_folded_in(pkg: str) -> None:
    from importlib import import_module

    envs = import_module(f"{pkg}.envs")
    closed = analyze_program(
        f"{pkg}.programs:job", bindings={"foundation": envs.production_handlers}
    )
    forgetful = analyze_program(
        f"{pkg}.programs:job", bindings={"foundation": envs.forgetful_handlers}
    )

    assert closed.unresolved == ()
    coverage = check_coverage(closed, [_scheduler()], include=_spawn)
    assert coverage.complete, (coverage.gaps, coverage.unknown_handlers)
    assert [
        g.effect.__name__ for g in check_coverage(forgetful, [_scheduler()], include=_spawn).gaps
    ] == ["DelayEffect"]
    with pytest.raises(ValueError, match="no parameter"):
        analyze_program(f"{pkg}.programs:job", bindings={"fundation": envs.production_handlers})


def test_the_callers_argument_binds_the_foundation(pkg: str) -> None:
    # (job production-handlers) inside launcher: followed with foundation bound.
    report = analyze_program(f"{pkg}.programs:launcher")

    assert report.unresolved == ()
    assert check_coverage(report, [_scheduler()], include=_spawn).complete


def test_a_foundation_that_wraps_the_program_it_is_given(pkg: str) -> None:
    from importlib import import_module

    envs = import_module(f"{pkg}.envs")
    handlers = import_module(f"{pkg}.handlers")
    wrapped = analyze_program(
        f"{pkg}.programs:wrapped_job", bindings={"foundation": envs.production_foundation}
    )
    installer = analyze_program(
        f"{pkg}.programs:wrapped_job", bindings={"foundation": handlers.raw_world}
    )

    # (foundation (translated)) with a function that returns (with-handlers [...] program):
    # the Program is read inside the foundation's handlers, not also carried.
    assert check_coverage(wrapped, [_scheduler()], include=_spawn).complete
    assert wrapped.carried == ()
    # ... and with a handler value: only raw-world answers.
    assert "Raw" not in _types(installer.effect_types)
    assert {"DelayEffect", "Ask"} <= _types(installer.effect_types)


def test_a_foundation_that_runs_the_program_under_its_handlers_and_the_scheduler(
    pkg: str,
) -> None:
    from importlib import import_module

    envs = import_module(f"{pkg}.envs")
    report = analyze_program(
        f"{pkg}.programs:wrapped_job", bindings={"foundation": envs.scheduled_foundation}
    )

    # scheduled(...) is read as the scheduler's handler around the with-handlers scope;
    # nothing is left for an outer env, and the body is not carried.
    coverage = check_coverage(report, [], include=_spawn)
    assert coverage.complete, (coverage.gaps, coverage.unknown_handlers, coverage.unresolved)
    assert report.carried == ()
    [outer] = report.handled
    assert [h.name for h in outer.handlers] == ["scheduled"]


def test_cli_binds_a_foundation(pkg: str, capsys: pytest.CaptureFixture[str]) -> None:
    target = f"{pkg}.programs:job"
    common = [
        "--env",
        f"{pkg}.envs:no_handlers",
        "--outer",
        "doeff_core_effects._scheduler:scheduled",
    ]
    fold = ["--fold-carried", "Spawn"]

    assert main(["coverage", target, *common, *fold]) == 1
    bind = ["--bind", f"foundation={pkg}.envs:production_handlers"]
    assert main(["coverage", target, *common, *fold, *bind]) == 0
    assert main(["program", target, *bind]) == 0
    assert "under [state()" in capsys.readouterr().out


# --------------------------------------------------------------------------- 5. a lone (resume v) clause


def test_a_handler_value_whose_only_clause_is_a_resume(pkg: str) -> None:
    for name in ("raw_world", "ticker"):
        handler = analyze_handler(f"{pkg}.handlers:{name}")
        assert handler.basis is Basis.CLAUSES, handler.to_dict()
        assert len(handler.clauses) == 1


def test_a_lone_resume_handler_closes_the_foundation(pkg: str) -> None:
    program = analyze_program(f"{pkg}.programs:translated")
    env = [_scheduler(), *analyze_env(f"{pkg}.envs:production_handlers")]

    coverage = check_coverage(program, env, include=_spawn)

    assert coverage.gaps == ()
    assert coverage.unknown_handlers == ()


# --------------------------------------------------------------------------- left after the five
# Found after the five were closed (2026-09-28): a reading that
# drops what it cannot follow answers "closed" for a Program that is not.


def test_the_body_of_absent_as_still_runs(pkg: str) -> None:
    # absent-as answers Absent only; the body's Tick leaves (it used to vanish, and
    # coverage answered complete).
    report = analyze_program(f"{pkg}.outcomes:defaulted")

    assert _types(report.effect_types) == {"Tick"}
    [scope] = report.handled
    assert _types(scope.program.effect_types) == {"Tick", "Absent"}
    assert not check_coverage(report, []).complete
    assert check_coverage(report, [analyze_handler(f"{pkg}.handlers:ticker")]).complete


def test_what_a_clause_cannot_follow_is_not_closed(pkg: str) -> None:
    # pinged-by answers Ping by running a Program it was given: whatever that performs
    # is unseen.  It used to be dropped (neither the handler's reading nor the scope's
    # residual kept it) and coverage answered complete.
    report = analyze_program(f"{pkg}.programs:pinged")

    assert report.effect_types == frozenset()
    [place] = report.residual.unresolved
    assert place.text == "make"
    assert place.via[0] == "pinged_by(make)"
    assert not check_coverage(report, []).complete
    # A clause that answers nothing here adds nothing to follow.
    quiet = analyze_program(f"{pkg}.programs:not_pinged")
    assert quiet.residual.unresolved == ()


def test_a_bind_opens_a_declared_answer_into_absent_and_raise(pkg: str) -> None:
    # ADR-DOE-CORE-EFFECTS-003 R13: the inferred set shows Absent / Raise.  <- on an
    # effect declaring :absent / :failure performs them in the binder's scope; they
    # used to be invisible (a written (<- (Raise …)) was counted, the declared one not).
    assert _types(analyze_program(f"{pkg}.outcomes:looking").effect_types) == {
        "Lookup",
        "Absent",
        "Raise",
    }
    assert _types(analyze_program(f"{pkg}.outcomes:peeking").effect_types) == {"Peek"}
    refused = analyze_program(f"{pkg}.outcomes:looking_or_refused")
    assert _types(refused.effect_types) == {"Lookup", "Raise"}
    folded = analyze_program(f"{pkg}.outcomes:looked_up")  # result answers Raise
    assert _types(folded.effect_types) == {"Lookup", "Absent"}


def test_a_builder_is_read_on_every_path_it_can_return(pkg: str) -> None:
    # Only the last return used to be read: early_return_handlers answered
    # [ticker, nap_clock] although the early path installs ticker alone (Nap leaves).
    same = analyze_env(f"{pkg}.envs:chosen_handlers", bindings={"flag": True})
    assert [h.name for h in same] == ["translate", "ticker"]
    for builder in (f"{pkg}.envs:branching_handlers", f"{pkg}.runtimes:early_return_handlers"):
        [entry] = analyze_env(builder, bindings={"flag": True})
        assert entry.basis is Basis.UNREAD, builder
        assert entry.unresolved[0].reason == "builder returns different handler lists on its paths"
    napping = analyze_program(f"{pkg}.programs:napping")
    env = analyze_env(f"{pkg}.runtimes:early_return_handlers", bindings={"flag": True})
    assert not check_coverage(napping, env).complete


def test_a_do_block_written_as_an_expression_is_read(pkg: str) -> None:
    # (do! …) written where a Program goes expands to _install_guard_globals(
    # _doeff_do(<local def>))(): its body runs there.  It used to be an unfollowed place.
    inline = analyze_program(f"{pkg}.outcomes:defaulted_inline")

    assert _types(inline.effect_types) == {"Tick", "Ping"}
    assert inline.residual.unresolved == ()
    [scope] = inline.handled
    assert {"Tick", "Ping", "Absent"} <= _types(scope.program.effect_types)


def test_a_do_block_handed_to_on_raise_is_read(pkg: str) -> None:
    # (on-raise (do! …) …) expands to on_raise(case …)(<local def>()): the call of the
    # local def is the Program the handler on_raise returns is applied to.  It used to be
    # left unbound, and on_raise's body yielded "a value that is not a call program".
    recovered = analyze_program(f"{pkg}.outcomes:recovered_inline")

    assert recovered.residual.unresolved == ()
    [scope] = recovered.handled
    assert {"Ping", "Lookup", "Raise"} <= _types(scope.program.effect_types)
    # absent_as takes its body the same way when no macro marks it.
    defaulted = analyze_program(f"{pkg}.outcomes:defaulted_unmarked")

    assert defaulted.residual.unresolved == ()
    assert _types(defaulted.effect_types) == {"Tick", "Ping"}


def test_a_match_handed_to_on_raise_is_read_inline_and_through_an_alias(pkg: str) -> None:
    # Hy's match as an expression binds its value to an anonymous local once per branch; the
    # name is what on_raise(…)(name) is applied to, directly or through (val ask (match …)).
    # The name used to be read as no Program, so the handler was not an install and the call
    # yielded "a call whose target is not a module-level name: _doeff_on_raise(…)".
    for name in ("recovered_match", "recovered_aliased"):
        recovered = analyze_program(f"{pkg}.outcomes:{name}")

        assert recovered.residual.unresolved == (), name
        [scope] = recovered.handled
        # Both branches are read, and the Raise the on-raise receives stays inside it.
        assert {"Lookup", "Raise"} <= _types(scope.program.effect_types), name
        assert "Raise" not in _types(recovered.effect_types), name


def test_an_effect_without_answer_in_a_branch_handed_to_on_raise_is_a_gap(pkg: str) -> None:
    # Counter-example: the branch performing Tick has no answer in the handlers, so the gap
    # must show whichever form the match is handed in.
    env = analyze_env(f"{pkg}.envs:production_handlers")
    for name in ("recovered_match_ticking", "recovered_aliased_ticking"):
        report = analyze_program(f"{pkg}.outcomes:{name}")

        assert report.residual.unresolved == (), name
        assert "Tick" in _types(report.effect_types), name
        assert "Tick" in _types(gap.effect for gap in check_coverage(report, env).gaps), name


def test_functions_a_match_chooses_between_are_read_where_the_callee_calls_them(pkg: str) -> None:
    # (val ask-of (match … (fn …) (fn …))) handed to a callee that calls it inside on-raise: the
    # call is the call of either function, so the on-raise installs its handler on the Program it
    # is handed.  The name used to be read as no function, so the on-raise was no install and the
    # call yielded "a call whose target is not a module-level name: _doeff_on_raise(…)".
    chosen = analyze_program(f"{pkg}.outcomes:asked_by_match")

    assert chosen.residual.unresolved == ()
    [scope] = chosen.handled
    assert {"Lookup", "Raise"} <= _types(scope.program.effect_types)
    assert "Raise" not in _types(chosen.effect_types)


def test_an_effect_without_answer_in_a_chosen_function_is_a_gap(pkg: str) -> None:
    # Counter-example: the branch performing Tick has no answer in the handlers: it stays in the
    # report as the effect of the call, not dropped with the choice.
    env = analyze_env(f"{pkg}.envs:production_handlers")
    report = analyze_program(f"{pkg}.outcomes:asked_by_match_ticking")

    assert "Tick" in _types(report.effect_types)
    assert "Tick" in _types(gap.effect for gap in check_coverage(report, env).gaps)


def test_a_match_with_a_function_the_reader_cannot_read_stays_unresolved(pkg: str) -> None:
    # Counter-example: one branch hands a function the reader cannot read (a parameter): the name
    # is not read as the functions written here alone — the unreadable place still shows.
    report = analyze_program(f"{pkg}.outcomes:asked_by_match_unreadable")

    assert report.residual.unresolved != ()


def test_a_slotted_instance_field_call_is_unbound_not_a_descriptor(
    tmp_path, monkeypatch: pytest.MonkeyPatch
) -> None:
    # On a slotted class (defrecord / dataclass(slots=True)), getattr_static returns a
    # MemberDescriptorType for each slot.  Returning that descriptor made calling ``s.readiness()``
    # report "neither an effect nor a Program function" instead of "not a module-level name", and
    # kept __slots__ classes with ``self._handler = self.handle`` from reading __init__.
    # ``Serving()`` leaves the field to its default, so it is read from the class (the slot), not
    # from what a construction wrote (``test_constructed_record_fields``).
    pkg = tmp_path / "slotted_probe"
    pkg.mkdir()
    (pkg / "__init__.py").write_text("", encoding="utf-8")
    (pkg / "mods.py").write_text(
        """\
from collections.abc import Callable
from dataclasses import dataclass
from doeff import EffectBase, Program, do

class Ping(EffectBase):
    pass

@dataclass(frozen=True, slots=True)
class Serving:
    readiness: Callable[[], Program] | None = None

class SlottedRuntime:
    __slots__ = ("_run",)
    def __init__(self) -> None:
        self._run = self.step
    @do
    def step(self):
        yield Ping()

@do
def probe(serving: Serving):
    if serving.readiness is None:
        return True
    return (yield serving.readiness())

@do
def call_field():
    serving = Serving()
    return (yield probe(serving))

@do
def call_init_slot():
    rt = SlottedRuntime()
    return (yield rt._run())
""",
        encoding="utf-8",
    )
    monkeypatch.syspath_prepend(str(tmp_path))
    importlib.invalidate_caches()
    field_report = analyze_program("slotted_probe.mods:call_field")
    assert [u.reason for u in field_report.residual.unresolved] == [
        "yielded a call whose target is not a module-level name"
    ], field_report.residual.unresolved
    init_report = analyze_program("slotted_probe.mods:call_init_slot")
    assert init_report.residual.unresolved == (), init_report.residual.unresolved
    assert _types(init_report.effect_types) == {"Ping"}
