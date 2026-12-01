"""A notice source that stops for any reason stops its wrapped body immediately.

Previously, ``notice_events_handler._run`` only propagated a dead source to its body when the body's
``WaitForEvent``/``WaitForEvents`` passed through ``_body_handler`` and popped ``SourceFailed`` from the outer
``SubscriberQueue``. That silently failed in four ways:

- A body whose ``subscribed_event_handler`` sits inside ``notice_events_handler`` (multi-lane workers sharing
  one ``EventBus``) intercepts ``WaitForEvent`` before ``_body_handler`` ever sees it.
- A body busy inside a long operation (a slow batch or an HTTP server) does not call ``WaitForEvent`` until
  long after the source died.
- ``SubscriberQueue._place`` put ``TimerFired`` ahead of ``SourceFailed`` and appended ``SourceFailed`` behind
  queued events, so a busy loop kept waking on old events and timers while ``SourceFailed`` sat at the tail.
- A source task that returned normally or was cancelled externally never published ``SourceFailed``.

These tests verify every exit path of the source task (``NoticeSourceUnreachable``, ``UnroutedNotice``, other
exceptions, unexpected normal return, external cancel) and the 960 s bound (900 s patience + 60 s).
"""

from datetime import datetime, timedelta
from types import SimpleNamespace

import pytest
from doeff_core_effects import Cancel, Spawn, Task, TaskCancelledError, Wait, scheduled
from doeff_events import (
    Announce,
    ArmTimer,
    BrokerPatience,
    EventBus,
    MarkGap,
    MemoryBroker,
    NoticeRoute,
    NoticeSourceStopped,
    NoticeSourceUnreachable,
    Publish,
    SourceFailed,
    TimerFired,
    UnroutedNotice,
    WaitForEvent,
    broker_patience_handler,
    cut_broker,
    memory_notice_handler,
    notice_events_handler,
    subscribed_event_handler,
    timer_handler,
)
from doeff_events._notice_laws import LawNote, law_routes
from doeff_time import Delay, GetTime, sim_time_handler
from notice_law_support import PREFIX, T0, run_on_virtual_clock

from doeff import EffectGenerator, K, Resume, do, run
from doeff import handler as program_handler

PATIENCE_900 = 900.0
LIMIT_960 = 960.0
CHANNEL = f"{PREFIX}:note"


def test_source_failed_jumps_ahead_of_timer_fired_and_backlog_in_subscriber_queue() -> None:
    """SubscriberQueue delivers SourceFailed ahead of both TimerFired and queued regular events."""

    @do
    def scenario() -> EffectGenerator[object]:
        bus = EventBus()

        @do
        def body() -> EffectGenerator[object]:
            for i in range(5):
                yield Publish(LawNote(f"ev-{i}"))
            yield Publish(TimerFired(tag="retry"))
            yield Publish(SourceFailed(source="s", error=NoticeSourceUnreachable("away")))
            return (yield WaitForEvent(LawNote, TimerFired, SourceFailed))

        return (yield subscribed_event_handler(bus, "sub", (LawNote, TimerFired))(body()))

    got = run(scheduled(sim_time_handler(start_time=T0)(scenario())))
    assert isinstance(got, SourceFailed)
    assert got.source == "s"
    assert isinstance(got.error, NoticeSourceUnreachable)


def test_outage_past_900s_stops_multi_lane_body_with_inner_subscriber_within_960s() -> None:
    """A body whose lane puts subscribed_event_handler inside notice_events_handler still exits <= 960 s."""
    broker = MemoryBroker()
    bus = EventBus()
    lane_events = subscribed_event_handler(bus, "lane", (LawNote, TimerFired))
    seen = SimpleNamespace(ticks=0, elapsed=None, cut_at=None)

    @do
    def lane() -> EffectGenerator[str]:
        now: datetime = yield GetTime()
        yield ArmTimer("end", now + timedelta(seconds=3600.0))
        while True:
            t: datetime = yield GetTime()
            yield ArmTimer("tick", t + timedelta(seconds=30.0))
            ev = yield WaitForEvent(LawNote, TimerFired)
            if isinstance(ev, TimerFired) and ev.tag == "end":
                return "survived-without-source"
            seen.ticks += 1

    @do
    def body() -> EffectGenerator[str]:
        t: Task[str] = yield Spawn(lane_events(lane()))
        try:
            return (yield Wait(t))
        except Exception:
            yield Cancel(t)
            try:
                from doeff_core_effects import shielded

                yield shielded(Wait(t))
            except Exception:
                pass
            raise

    @do
    def scenario() -> EffectGenerator[object]:
        @do
        def cutter() -> EffectGenerator[None]:
            yield Delay(10.0)
            seen.cut_at = yield GetTime()
            yield cut_broker(broker, "broker down")

        cut_task: Task[None] = yield Spawn(cutter())
        try:
            wrapped = subscribed_event_handler(bus, "sender")(
                timer_handler()(
                    broker_patience_handler(BrokerPatience(PATIENCE_900))(
                        memory_notice_handler(broker)(
                            notice_events_handler("multi-lane-src", law_routes(PREFIX))(body())
                        )
                    )
                )
            )
            return (yield wrapped)
        except NoticeSourceUnreachable:
            now: datetime = yield GetTime()
            assert seen.cut_at is not None
            seen.elapsed = (now - seen.cut_at).total_seconds()
            raise
        finally:
            yield Cancel(cut_task)

    with pytest.raises(NoticeSourceUnreachable, match="multi-lane-src"):
        run_on_virtual_clock(scenario())
    assert seen.elapsed is not None
    assert PATIENCE_900 <= seen.elapsed <= LIMIT_960, f"elapsed={seen.elapsed}"


def test_outage_past_900s_stops_busy_body_not_calling_wait_for_event_within_960s() -> None:
    """A body busy inside a long operation is cancelled and exits <= 960 s."""
    broker = MemoryBroker()
    bus = EventBus()
    seen = SimpleNamespace(elapsed=None, cut_at=None, body_cancelled=False)

    @do
    def long_busy_body() -> EffectGenerator[str]:
        try:
            yield Delay(3600.0)
        except TaskCancelledError:
            seen.body_cancelled = True
            raise
        return "survived-busy"

    @do
    def scenario() -> EffectGenerator[object]:
        @do
        def cutter() -> EffectGenerator[None]:
            yield Delay(10.0)
            seen.cut_at = yield GetTime()
            yield cut_broker(broker, "broker down")

        cut_task: Task[None] = yield Spawn(cutter())
        try:
            wrapped = subscribed_event_handler(bus, "busy", (LawNote,))(
                broker_patience_handler(BrokerPatience(PATIENCE_900))(
                    memory_notice_handler(broker)(
                        notice_events_handler("busy-src", law_routes(PREFIX))(long_busy_body())
                    )
                )
            )
            return (yield wrapped)
        except NoticeSourceUnreachable:
            now: datetime = yield GetTime()
            assert seen.cut_at is not None
            seen.elapsed = (now - seen.cut_at).total_seconds()
            raise
        finally:
            yield Cancel(cut_task)

    with pytest.raises(NoticeSourceUnreachable, match="busy-src"):
        run_on_virtual_clock(scenario())
    assert seen.body_cancelled is True
    assert seen.elapsed is not None
    assert PATIENCE_900 <= seen.elapsed <= LIMIT_960, f"elapsed={seen.elapsed}"


def test_unrouted_notice_stops_busy_body_at_once() -> None:
    """An UnroutedNotice in the source stops a body that is not in WaitForEvent."""
    broker = MemoryBroker()
    bus = EventBus()
    seen = SimpleNamespace(elapsed=None)

    @do
    def body() -> EffectGenerator[str]:
        yield Announce(CHANNEL, "unknown-wire-name", "{}")
        yield Delay(3600.0)
        return "survived-unrouted"

    @do
    def scenario() -> EffectGenerator[object]:
        try:
            return (
                yield subscribed_event_handler(bus, "sub", (LawNote,))(
                    broker_patience_handler(BrokerPatience(PATIENCE_900))(
                        memory_notice_handler(broker)(
                            notice_events_handler("unrouted-src", law_routes(PREFIX))(body())
                        )
                    )
                )
            )
        except UnroutedNotice:
            now: datetime = yield GetTime()
            seen.elapsed = (now - T0).total_seconds()
            raise

    with pytest.raises(UnroutedNotice, match="unknown-wire-name"):
        run_on_virtual_clock(scenario())
    assert seen.elapsed is not None
    assert seen.elapsed < 10.0, f"elapsed={seen.elapsed}"


def test_decode_error_in_source_stops_busy_body_at_once() -> None:
    """Any other exception in the source (such as a decode failure) stops the body."""
    broker = MemoryBroker()
    bus = EventBus()
    seen = SimpleNamespace(elapsed=None)

    def bad_decode(raw: str) -> LawNote:
        raise ValueError(f"corrupt payload: {raw}")

    def encode_note(event: object) -> str:
        assert isinstance(event, LawNote)
        return event.text

    routes: tuple[NoticeRoute[object], ...] = (
        NoticeRoute(
            event_type=LawNote,
            wire_name="note",
            channel=lambda _e: CHANNEL,
            encode=encode_note,
            decode=bad_decode,
            when_unsent=MarkGap(),
            reads=(CHANNEL,),
        ),
    )

    @do
    def body() -> EffectGenerator[str]:
        yield Announce(CHANNEL, "note", "bad-json")
        yield Delay(3600.0)
        return "survived-decode-error"

    @do
    def scenario() -> EffectGenerator[object]:
        try:
            return (
                yield subscribed_event_handler(bus, "sub", (LawNote,))(
                    broker_patience_handler(BrokerPatience(PATIENCE_900))(
                        memory_notice_handler(broker)(
                            notice_events_handler("decode-src", routes)(body())
                        )
                    )
                )
            )
        except ValueError:
            now: datetime = yield GetTime()
            seen.elapsed = (now - T0).total_seconds()
            raise

    with pytest.raises(ValueError, match="corrupt payload"):
        run_on_virtual_clock(scenario())
    assert seen.elapsed is not None
    assert seen.elapsed < 10.0, f"elapsed={seen.elapsed}"


def test_external_cancel_of_source_task_stops_body_with_notice_source_stopped() -> None:
    """If the source task is cancelled externally while the body is still running, the body is stopped."""
    broker = MemoryBroker()
    bus = EventBus()
    captured: SimpleNamespace = SimpleNamespace(source_task=None, elapsed=None)

    @program_handler
    def capture_first_spawn(effect: Spawn, k: K) -> EffectGenerator[object]:
        task = yield effect
        if captured.source_task is None:
            captured.source_task = task
        return (yield Resume(k, task))

    @do
    def body() -> EffectGenerator[str]:
        yield Delay(1.0)
        assert captured.source_task is not None
        yield Cancel(captured.source_task)
        yield Delay(3600.0)
        return "survived-cancel"

    @do
    def scenario() -> EffectGenerator[object]:
        try:
            return (
                yield subscribed_event_handler(bus, "sub", (LawNote,))(
                    broker_patience_handler(BrokerPatience(PATIENCE_900))(
                        memory_notice_handler(broker)(
                            capture_first_spawn(
                                notice_events_handler("cancelled-src", law_routes(PREFIX))(body())
                            )
                        )
                    )
                )
            )
        except NoticeSourceStopped:
            now: datetime = yield GetTime()
            captured.elapsed = (now - T0).total_seconds()
            raise

    with pytest.raises(NoticeSourceStopped, match="cancelled-src"):
        run_on_virtual_clock(scenario())
    assert captured.elapsed is not None
    assert captured.elapsed < 10.0, f"elapsed={captured.elapsed}"


def test_unexpected_normal_return_of_source_task_stops_body(monkeypatch: pytest.MonkeyPatch) -> None:
    """If the source task unexpectedly returns normally while the body runs, NoticeSourceStopped stops the body."""
    from doeff_events._handlers import notice_events as notice_events_mod

    @do
    def early_read_notices(_plan: object, _subscription: object, _reading: object) -> EffectGenerator[None]:
        yield Delay(1.0)
        return None

    monkeypatch.setattr(notice_events_mod, "_read_notices", early_read_notices)
    broker = MemoryBroker()
    bus = EventBus()
    seen = SimpleNamespace(elapsed=None, body_cancelled=False)

    @do
    def body() -> EffectGenerator[str]:
        try:
            yield Delay(3600.0)
        except TaskCancelledError:
            seen.body_cancelled = True
            raise
        return "survived-early-return"

    @do
    def scenario() -> EffectGenerator[object]:
        try:
            return (
                yield subscribed_event_handler(bus, "sub", (LawNote,))(
                    broker_patience_handler(BrokerPatience(PATIENCE_900))(
                        memory_notice_handler(broker)(
                            notice_events_handler("early-return-src", law_routes(PREFIX))(body())
                        )
                    )
                )
            )
        except NoticeSourceStopped:
            now: datetime = yield GetTime()
            seen.elapsed = (now - T0).total_seconds()
            raise

    with pytest.raises(NoticeSourceStopped, match="early-return-src"):
        run_on_virtual_clock(scenario())
    assert seen.body_cancelled is True
    assert seen.elapsed is not None
    assert seen.elapsed < 10.0, f"elapsed={seen.elapsed}"


def test_normal_body_return_and_external_wrapper_cancel_do_not_raise_notice_source_stopped() -> None:
    """Wrapper's own shutdown (normal body return or external cancel) stops the source cleanly."""
    broker = MemoryBroker()
    bus = EventBus()

    @do
    def quick_body() -> EffectGenerator[str]:
        yield Delay(1.0)
        return "ok"

    got = run_on_virtual_clock(
        subscribed_event_handler(bus, "sub", (LawNote,))(
            broker_patience_handler(BrokerPatience(PATIENCE_900))(
                memory_notice_handler(broker)(
                    notice_events_handler("clean-src", law_routes(PREFIX))(quick_body())
                )
            )
        )
    )
    assert got == "ok"

    seen = SimpleNamespace(body_cancelled=False)

    @do
    def waiting_body() -> EffectGenerator[str]:
        try:
            yield Delay(3600.0)
        except TaskCancelledError:
            seen.body_cancelled = True
            raise
        return "never"

    @do
    def cancel_wrapper() -> EffectGenerator[object]:
        t: Task[object] = yield Spawn(
            subscribed_event_handler(EventBus(), "sub2", (LawNote,))(
                broker_patience_handler(BrokerPatience(PATIENCE_900))(
                    memory_notice_handler(MemoryBroker())(
                        notice_events_handler("wrapper-cancel-src", law_routes(PREFIX))(waiting_body())
                    )
                )
            )
        )
        yield Delay(2.0)
        yield Cancel(t)
        return (yield Wait(t))

    with pytest.raises(TaskCancelledError):
        run_on_virtual_clock(cancel_wrapper())
    assert seen.body_cancelled is True
