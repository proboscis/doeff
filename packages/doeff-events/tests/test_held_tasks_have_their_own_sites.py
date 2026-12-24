"""The tasks a wrapper of ``notice_events_handler`` spawns are counted apart in the step tally.

Every one of them is spawned from the same line (``spawn_held``). Until 2026-12-24 they carried no site of their own, so
the tally summed the bodies of all wrappers and their small waiting tasks under that line, and a body that held the
thread for a second could not be named.
"""

import time
from dataclasses import dataclass
from typing import TYPE_CHECKING, Final

import pytest
from doeff_core_effects import (
    CloseStepTally,
    OpenStepTally,
    Spawn,
    StepTally,
    Wait,
    program_qualname,
    scheduled,
    step_tally_handler,
)
from doeff_events import (
    BrokerPatience,
    Drop,
    EventBus,
    MemoryBroker,
    NoticeRoute,
    broker_patience_handler,
    memory_notice_handler,
    notice_events_handler,
    subscribed_event_handler,
)

from doeff import Program, do, run, with_handlers

if TYPE_CHECKING:
    from doeff import EffectGenerator

BUSY_CPU_MS: Final = 20


@dataclass(frozen=True)
class Told:
    """The event the wrappers read."""


def _reads(channel: str) -> "tuple[NoticeRoute[object], ...]":
    return (
        NoticeRoute(
            event_type=Told,
            wire_name="told",
            channel=lambda _event: channel,
            encode=lambda _event: "",
            decode=lambda _body: Told(),
            when_unsent=Drop(),
            reads=(channel,),
        ),
    )


@do
def _nothing() -> "EffectGenerator[None]":
    return None
    yield  # a generator: @do takes a generator function


@do
def _busy_body() -> "EffectGenerator[None]":
    """A body that computes in one step."""
    end = time.thread_time_ns() + BUSY_CPU_MS * 1_000_000
    while time.thread_time_ns() < end:
        pass
    yield Wait((yield Spawn(_nothing())))


@do
def _tallied(body: "Program[None]") -> "EffectGenerator[StepTally]":
    yield OpenStepTally("sites")
    yield body
    tally: StepTally = yield CloseStepTally("sites")
    return tally


@pytest.mark.parametrize("implementation", ["python", "rust"])
def test_the_body_is_counted_under_its_own_name(implementation: str) -> None:
    """With two wrappers nested, the innermost task runs the body: its site has the body's name and that wrapper's
    source. The outer wrapper's task runs the inner wrapper: its site has the name of the program the inner wrapper
    answers, and the outer source. The heavy step belongs to the first."""
    inner = with_handlers([notice_events_handler("inner", _reads("inner-channel"))], _busy_body())
    body = with_handlers(
        [
            step_tally_handler,
            memory_notice_handler(MemoryBroker()),
            broker_patience_handler(BrokerPatience(30.0)),
        ],
        _tallied(
            with_handlers(
                [
                    subscribed_event_handler(EventBus(), "body", (Told,)),
                    notice_events_handler("outer", _reads("outer-channel")),
                ],
                inner,
            )
        ),
    )
    tally: StepTally = run(scheduled(body, implementation=implementation))
    named = {row.site for row in tally.sites if row.site is not None and "  notice:" in row.site}
    assert named == {"_busy_body  notice:inner", f"{program_qualname(inner)}  notice:outer"}, (
        tally.sites
    )
    assert not any("_busy_body" in site for site in named if site.endswith("  notice:outer")), (
        tally.sites
    )
    assert tally.longest_site == "_busy_body  notice:inner", tally


def test_a_program_is_named_by_its_function_else_by_its_type() -> None:
    assert program_qualname(_busy_body()) == "_busy_body"
    wrapped = with_handlers([step_tally_handler], _busy_body())
    assert program_qualname(wrapped) == type(wrapped).__qualname__
