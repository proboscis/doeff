"""Whether doeff-effect-analyzer can read ``notice_events_handler`` when a job places it in its handler list.

A job writes the factory as a call in its ``with_handlers`` list. The analyzer cannot read inside the factory, so
the factory declares what it closes and what it performs (``__doeff_handles__ = ()`` and
``__doeff_effects__ = NOTICE_EVENTS_EFFECTS``). Without the declaration a closure check of the job reports an
unreadable handler (agora-controllers listed it as known-unreadable until this landed).

- The analyzer reads the declaration: the wrapper closes nothing and performs ``NOTICE_EVENTS_EFFECTS``.
- The declared effects are what the wrapper performs around a body (changing either side fails).
- A job that places the factory leaves no unreadable handler.
"""

import importlib.util
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import TypeVar

from doeff_events import (
    Announce,
    BrokerPatience,
    EventBus,
    MarkGap,
    NoticeRoute,
    Publish,
    SubscribeChannels,
    WaitForEvent,
    broker_patience_handler,
    notice_events_handler,
    subscribed_event_handler,
)
from doeff_events._handlers.notice_events import (
    NOTICE_EVENTS_EFFECTS,
    SENDS_AT_ONCE,
    _checked_plan,
    _run,
)

from doeff import EffectBase, EffectGenerator, do, run, with_handlers

# The Python front end of doeff-effect-analyzer is a development tool, not a runtime dependency of doeff-events
# (same treatment as doeff-records' closure test).
if importlib.util.find_spec("doeff_effect_analyzer") is None:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "doeff-effect-analyzer" / "python"))

from doeff_effect_analyzer import (
    AnalyzeHandler,
    AnalyzeProgram,
    Basis,
    CheckCoverage,
    FoldCarried,
    effect_analysis,
)

#: Carried Programs counted where they are performed when their carrier declares it (Try, Spawn …).
FOLD = FoldCarried(declared=True)
_Answer = TypeVar("_Answer")


def _answered(effect: EffectBase[_Answer]) -> _Answer:
    """Read one analysis effect under the analyzer's handler (the analyzer reads the sources; nothing is run)."""
    return run(effect_analysis()(effect))


@dataclass(frozen=True)
class Rang:
    """The event the test routes through the broker."""

    room: str


def _channel(event: Rang) -> str:
    return "rooms"


def _encoded(event: Rang) -> str:
    return event.room


def _decoded(text: str) -> Rang:
    return Rang(room=text)


ROUTES = (
    NoticeRoute(
        event_type=Rang,
        wire_name="rang",
        channel=_channel,
        encode=_encoded,
        decode=_decoded,
        when_unsent=MarkGap(),
        reads=("rooms",),
    ),
)
# The same route for a wrapper that only sends (nothing to read) and tells a gap on its channel when it starts.
SENDER_ROUTES = (
    NoticeRoute(
        event_type=Rang,
        wire_name="rang",
        channel=_channel,
        encode=_encoded,
        decode=_decoded,
        when_unsent=MarkGap(start_channels=("rooms",)),
    ),
)
BUS = EventBus()


@do
def _waits() -> EffectGenerator[Rang]:
    """The body: wait for one event and answer it."""
    came: Rang = yield WaitForEvent(Rang)
    return came


@do
def _wrapped() -> EffectGenerator[Rang]:
    """The wrapper running the body ``_waits`` — the target for reading what it performs around the body."""
    answer: Rang = yield _run(_checked_plan("rooms-source", ROUTES), SENDS_AT_ONCE, _waits())
    return answer


@do
def _publishes() -> EffectGenerator[object]:
    """The body of a wrapper that only sends: publish one event and answer what Publish answered."""
    answer: object = yield Publish(Rang(room="hall"))
    return answer


@do
def _wrapped_sender() -> EffectGenerator[object]:
    """The wrapper that only sends, running the body ``_publishes`` — the target for reading what it performs."""
    answer: object = yield _run(_checked_plan("rooms-sender", SENDER_ROUTES), SENDS_AT_ONCE, _publishes())
    return answer


@do
def _job() -> EffectGenerator[Rang]:
    """The shape a job uses: the factory written as a call inside the subscriber queue's handler."""
    answer: Rang = yield with_handlers(
        [
            subscribed_event_handler(BUS, "listener", (Rang,)),
            broker_patience_handler(BrokerPatience(30.0)),
            notice_events_handler("rooms-source", ROUTES),
        ],
        _waits(),
    )
    return answer


def test_the_analyzer_reads_the_factory_from_its_declaration() -> None:
    handler = _answered(AnalyzeHandler("doeff_events._handlers.notice_events:notice_events_handler"))
    assert handler.basis is Basis.DECLARED, handler.unresolved
    assert handler.handled == frozenset()
    assert handler.performs is not None
    assert handler.performs.effect_types == frozenset(NOTICE_EVENTS_EFFECTS)


def test_the_declared_effects_are_what_the_wrapper_performs_around_the_body() -> None:
    declared = _answered(AnalyzeHandler("doeff_events._handlers.notice_events:notice_events_handler")).performs
    assert declared is not None
    around = _answered(AnalyzeProgram(_wrapped)).residual_with(FOLD).effect_types
    body = _answered(AnalyzeProgram(_waits)).residual_with(FOLD).effect_types
    # ``Announce`` is performed around the body (the start gaps) and inside the clause that sends a routed
    # ``Publish`` (``_sent``), which the reading of the run around the body does not enter — it is declared.
    # ``SubscribeChannels`` is yielded as ``plan.reads.subscribing(...)`` (a method that builds the effect), which the
    # reading does not follow — the wrapper does perform it before the body, so it is declared too.
    assert declared.effect_types == (around - body) | {Announce, SubscribeChannels}


def test_a_job_placing_the_factory_leaves_no_unreadable_handler() -> None:
    scheduler = _answered(AnalyzeHandler("doeff_core_effects._scheduler:scheduled", name="scheduled"))
    coverage = _answered(CheckCoverage(_job, env=(scheduler,), fold=FOLD))
    assert coverage.unknown_handlers == (), coverage.unknown_handlers


def test_the_declared_effects_are_what_a_wrapper_that_only_sends_performs_around_the_body() -> None:
    # A wrapper with no channel to read has no source task, but tells a gap when it starts and waits for the
    # broker's return while it holds one: what it performs around the body is still inside the declaration.
    declared = _answered(AnalyzeHandler("doeff_events._handlers.notice_events:notice_events_handler")).performs
    assert declared is not None
    around = _answered(AnalyzeProgram(_wrapped_sender)).residual_with(FOLD).effect_types
    body = _answered(AnalyzeProgram(_publishes)).residual_with(FOLD).effect_types
    assert (around - body) <= declared.effect_types, (around - body) - declared.effect_types
    assert Announce in declared.effect_types
