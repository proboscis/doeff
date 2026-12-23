"""The delivery laws of the notice broker on a real Redis server — the same law programs
the in-memory broker passes in ``test_notice_laws_memory.py`` — and what a real server does to a subscriber that
does not read.

The server: the fixture asks the root conftest for ``redis-server`` (``machine_tool`` — on ``PATH`` and answering
``--version``), starts it in a temporary directory on a free port with ``--save "" --appendonly no`` and stops it
at the end of the module. Without one every test here is skipped as an unmet machine premise and named
``tool-absent`` (not executed) with the PATH that was searched, so the daily run does not read the skip as
measured; the in-memory tests run regardless. The daily run puts the declared redis-server on ``PATH`` first
(the daily verification job prepares it before every stage).

The kept channels' tests at the end keep the promises of ``test_kept_notices_memory.py`` on the real server.

An outage is made by killing every client connection on the server (``CLIENT KILL``): a subscriber's wait ends
with a lost connection. ``AwaitBrokerBack`` is answered by the test (the composition's part) when the law
restores the broker.

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

import contextlib
import logging
import os
import signal
import socket
import subprocess
import threading
import time
import uuid
from collections.abc import Callable, Iterator
from dataclasses import dataclass
from pathlib import Path
from types import SimpleNamespace
from typing import TYPE_CHECKING, Final, final

import pytest
import redis
import redis.asyncio
from doeff_core_effects import (
    Await,
    Cancel,
    CompletePromise,
    CreatePromise,
    Promise,
    Spawn,
    Task,
    TaskCancelledError,
    TaskPriority,
    Wait,
    await_handler,
    scheduled,
)
from doeff_events import (
    AckAnnouncement,
    Announce,
    Announcement,
    AwaitBrokerBack,
    BrokerConnectionsExhausted,
    BrokerUnreachable,
    ChannelSubscription,
    CloseSubscription,
    EventBus,
    NextAnnouncement,
    NoticeGapMarked,
    NoticeRoute,
    NoticeSent,
    ProbeBroker,
    Publish,
    SourceMissed,
    SourceStalled,
    SourceStarted,
    SubscribeChannels,
    WaitForEvent,
    broker_back_by_retry,
    notice_events_handler,
    redis_notice_handler,
    subscribed_event_handler,
)
from doeff_events._handlers.redis_notices import SUBSCRIPTION_SILENCE_SECONDS
from doeff_events._notice_laws import (
    BROKER_LAWS,
    EVENT_LAWS,
    GAP_LAWS,
    EventLawHarness,
    LawNote,
    law_routes,
)
from doeff_time import Delay, async_time_handler
from events_test_support import patient_notice_events
from notice_law_support import PATIENCE_SECONDS, PREFIX, Layer, PartyUnder, gap_harness_over
from test_kept_notices_memory import _drops_the_first_kept_notice, kept_routes

from doeff import K, Pass, Program, Pure, Resume, do, run
from doeff import handler as program_handler

if TYPE_CHECKING:
    from doeff import EffectGenerator
    from doeff.program import ProgramHandler

READY_LINE: Final = "Ready to accept connections"
# How long a connection may take and a send may take to be answered (the composition names it — no default).
TIMEOUT_SECONDS: Final = 1.0


def _free_port() -> int:
    """A TCP port nobody listens on right now."""
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


@pytest.fixture(scope="module")
def redis_server(machine_tool: Callable[..., str]) -> str:
    """The redis-server this machine starts, or skip named tool-absent with the searched PATH (root conftest)."""
    return machine_tool("redis-server")


@pytest.fixture(scope="module")
def redis_url(tmp_path_factory: pytest.TempPathFactory, redis_server: str) -> Iterator[str]:
    """A redis-server of this module's own, without persistence."""
    executable = redis_server
    port = _free_port()
    arguments = [
        executable,
        "--port",
        str(port),
        "--bind",
        "127.0.0.1",
        "--save",
        "",
        "--appendonly",
        "no",
    ]
    server = subprocess.Popen(
        arguments, cwd=tmp_path_factory.mktemp("redis"), stdout=subprocess.PIPE, text=True
    )
    try:
        # The server says when it listens; reading its output until then waits for that event (no sleep).
        assert server.stdout is not None
        started = False
        for line in server.stdout:
            if READY_LINE in line:
                started = True
                break
        assert started, f"redis-server ended before it was ready (exit {server.poll()})"
        yield f"redis://127.0.0.1:{port}/0"
    finally:
        server.terminate()
        server.wait(timeout=20)


@final
class _Outage:
    """The test's knowledge of the outage it made: the promise the wait for the broker's return hangs on."""

    __slots__ = ("gate",)

    def __init__(self) -> None:
        """Start with the broker reachable."""
        self.gate: Promise[object] | None = None


def _answers_broker_back(outage: _Outage) -> "ProgramHandler":
    """The composition's part: answer ``AwaitBrokerBack`` when the test restores the broker."""

    @do
    def handler(effect: AwaitBrokerBack, k: K) -> "EffectGenerator[object]":
        """Wait for the restore if an outage is on."""
        if outage.gate is not None:
            yield Wait(outage.gate.future)
        return (yield Resume(k, None))

    return program_handler(handler)


def _redis_harness(url: str, prefix: str) -> EventLawHarness:
    """The harness of the real server: every party is a process of its own (own queue, own connections)."""
    outage = _Outage()

    def as_party(
        source: str, event_types: tuple[type, ...], body: Program[object]
    ) -> Program[object]:
        events = patient_notice_events(source, law_routes(prefix), PATIENCE_SECONDS)
        queue = subscribed_event_handler(EventBus(), source, event_types)
        return queue(
            _answers_broker_back(outage)(redis_notice_handler(url, TIMEOUT_SECONDS)(events(body)))
        )

    @do
    def cut() -> "EffectGenerator[None]":
        """Break every client connection of the server (the admin connection that asks is spared)."""
        outage.gate = yield CreatePromise()
        with redis.Redis.from_url(url) as admin:
            admin.client_kill_filter(_type="normal", skipme=True)
            admin.client_kill_filter(_type="pubsub", skipme=True)

    @do
    def restore() -> "EffectGenerator[None]":
        """Tell everyone waiting that the broker is back (the server itself never stopped)."""
        gate, outage.gate = outage.gate, None
        if gate is not None:
            yield CompletePromise(gate, None)

    return EventLawHarness(as_party=as_party, cut=cut, restore=restore)


def _run_on_wall_clock(program: Program[object]) -> object:
    """Run under the scheduler with the asyncio bridge and the wall clock (what a real process uses)."""
    return run(scheduled(await_handler(async_time_handler()(program))))


def _prefix() -> str:
    """Names of a test's own on the shared server."""
    return f"law-{uuid.uuid4().hex[:12]}"


@pytest.mark.parametrize("law", EVENT_LAWS, ids=lambda law: law.__name__)
def test_event_law_holds_on_redis(law, redis_url: str) -> None:
    _run_on_wall_clock(law(_redis_harness(redis_url, _prefix())))


@pytest.mark.parametrize("law", BROKER_LAWS, ids=lambda law: law.__name__)
def test_broker_law_holds_on_redis(law, redis_url: str) -> None:
    _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(law(_prefix())))


def test_cancel_ends_the_blocked_wait_on_redis(redis_url: str) -> None:
    """A reader that waits for a notice that never comes is stopped by ``Cancel`` alone: the wait has no time
    limit of its own, and the test would hit pytest's timeout if the cancel did not end it."""
    harness = _redis_harness(redis_url, _prefix())

    @do
    def waits_forever(started: Promise[object]) -> "EffectGenerator[object]":
        yield WaitForEvent(SourceStarted)
        yield CompletePromise(started, None)
        return (yield WaitForEvent(LawNote))

    @do
    def cancels() -> "EffectGenerator[str]":
        started: Promise[object] = yield CreatePromise()
        reader = yield Spawn(
            harness.as_party("law-idle", (SourceStarted, LawNote), waits_forever(started))
        )
        yield Wait(started.future)
        yield Cancel(reader)
        try:
            yield Wait(reader)
        except TaskCancelledError:
            return "cancelled"
        return "ended"

    assert _run_on_wall_clock(cancels()) == "cancelled"


# --- the subscriptions of one process that re-makes its readers -----------------------------
# The screen server is one process (one redis_notice_handler) that cancels the reader of the followed turn and makes
# a new one each time the turn changes. Each reader's subscription holds one connection of the client's pool.


def _pool_size(url: str) -> int:
    """How many connections the pool of a client made from ``url`` holds (redis-py's default — the handler names
    none). Making the pool connects nothing."""
    return redis.asyncio.ConnectionPool.from_url(url).max_connections


@do
def _ready_or_failed(ready: Promise[object], reader: Program[object]) -> "EffectGenerator[object]":
    """Run ``reader``, whose body completes ``ready`` with ``None`` once it runs. A reader that fails before that
    completes ``ready`` with its error, so the test is told instead of waiting for a body that never runs."""
    try:
        return (yield reader)
    except TaskCancelledError:
        raise
    except Exception as error:
        yield CompletePromise(ready, error)
        raise


def test_a_reader_remade_more_times_than_the_pool_holds_still_subscribes_on_redis(
    redis_url: str,
) -> None:
    """Every cancelled reader gives its subscription back, so a reader made after more readers than the client's
    pool holds still subscribes and receives its own note (each used to keep its connection, and the pool refused
    the one past its size)."""
    prefix = _prefix()

    def reader(source: str, body: Program[object]) -> Program[object]:
        """A reader of the process: its own subscriber queue and wrapper, on the process's broker handler."""
        events = patient_notice_events(source, law_routes(prefix), PATIENCE_SECONDS)
        return subscribed_event_handler(EventBus(), source, (LawNote,))(events(body))

    @do
    def follows(ready: Promise[object]) -> "EffectGenerator[object]":
        yield CompletePromise(ready, None)
        return (yield WaitForEvent(LawNote))

    @do
    def hears_its_own_note() -> "EffectGenerator[object]":
        yield Publish(LawNote("last"))
        return (yield WaitForEvent(LawNote))

    @do
    def remade() -> "EffectGenerator[object]":
        for round_ in range(_pool_size(redis_url) + 1):
            ready: Promise[object] = yield CreatePromise()
            task = yield Spawn(
                _ready_or_failed(ready, reader(f"law-followed-{round_}", follows(ready)))
            )
            failed = yield Wait(ready.future)
            if failed is not None:
                raise AssertionError(f"reader {round_} did not start") from failed
            yield Cancel(task)
            try:
                yield Wait(task)
            except TaskCancelledError:
                continue
            raise AssertionError(f"reader {round_} ended by itself, not by the cancel")
        return (yield reader("law-last", hears_its_own_note()))

    process = _answers_broker_back(_Outage())(
        redis_notice_handler(redis_url, TIMEOUT_SECONDS)(remade())
    )
    assert _run_on_wall_clock(process) == LawNote("last")


def test_a_cancel_before_the_reader_holds_its_source_leaves_no_source_and_no_stall_on_redis(
    redis_url: str, caplog: pytest.LogCaptureFixture
) -> None:
    """A reader cancelled from outside (not waited for) while its resume from ``Spawn`` of the source task is still
    queued never learns the source task's handle (the cancel drops the answer), so it cannot stop the source. The
    source must end by itself: it must not read the subscription its reader closed as a broker that went away
    (a false "stalled" line), subscribe again, and live on beside a reader that is gone. The window is made on
    purpose: a canceller of higher priority is woken by the reader's own Spawn, so it runs before the reader's resume
    (the screen server's reader runs at a lower priority than its busy loop, which cancels it without waiting)."""
    prefix = _prefix()
    channel = f"{prefix}:note"
    source = "law-cancelled-early"

    def woken_at_the_source(woken: Promise[None]) -> "ProgramHandler":
        """The layer under the wrapper that wakes the canceller at the wrapper's first ``Spawn`` (the source task)."""
        armed = True

        @do
        def handler(effect: Spawn, k: K) -> "EffectGenerator[object]":
            """Wake the canceller without giving the reader's turn to it yet, then let the Spawn go on."""
            nonlocal armed
            if armed:
                armed = False
                yield CompletePromise(woken, None, yield_to_woken=False)
            yield Pass(effect, k)
            return None

        return program_handler(handler)

    @do
    def follows_forever() -> "EffectGenerator[object]":
        return (yield WaitForEvent(LawNote))

    @do
    def subscriptions_left() -> "EffectGenerator[int]":
        """The most subscriptions the server held on the channel over the half second after the reader was gone: a
        source that survives subscribes again within milliseconds, so one look right after the cancel would miss it
        (nothing appears to wait for — "nothing is left" can only be seen by looking for a while)."""
        most = 0
        for _ in range(10):
            with redis.Redis.from_url(redis_url, decode_responses=True) as admin:
                most = max(most, int(dict(admin.pubsub_numsub(channel)).get(channel, 0)))
            yield Delay(0.05)
        return most

    @do
    def cancelled_early() -> "EffectGenerator[int]":
        woken: Promise[None] = yield CreatePromise()
        reader_made: Promise[Task[object]] = yield CreatePromise()

        @do
        def cancels() -> "EffectGenerator[None]":
            yield Wait(woken.future)
            yield Cancel((yield Wait(reader_made.future)))

        yield Spawn(cancels(), priority=TaskPriority.HIGH)
        events = patient_notice_events(source, law_routes(prefix), PATIENCE_SECONDS)
        party = subscribed_event_handler(EventBus(), source, (LawNote,))(
            broker_back_by_retry(RETRY_SECONDS)(woken_at_the_source(woken)(events(follows_forever())))
        )
        reader = yield Spawn(party, priority=TaskPriority.NORMAL - 1)
        yield CompletePromise(reader_made, reader, yield_to_woken=False)
        try:
            yield Wait(reader)
        except TaskCancelledError:
            return (yield subscriptions_left())
        raise AssertionError("the reader ended by itself, not by the cancel")

    with caplog.at_level(logging.WARNING, logger="doeff_events._handlers.notice_events"):
        left = _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(cancelled_early()))
    stalls = [record.getMessage() for record in caplog.records if record.name == "doeff_events._handlers.notice_events"]
    assert left == 0, f"{left} subscription(s) still open after the reader was gone"
    assert stalls == [], stalls


def test_a_subscription_past_the_pool_fails_by_name_at_once_on_redis(redis_url: str) -> None:
    """A process that holds every connection its client's pool allows is refused the next subscription by name
    (``BrokerConnectionsExhausted``), not answered ``BrokerUnreachable``: the server answers, and waiting gives no
    connection back (the source used to wait out its whole patience for a broker that was never away)."""
    channel = f"{_prefix()}:held"

    @do
    def holds_too_many() -> "EffectGenerator[object]":
        for _ in range(_pool_size(redis_url)):
            held = yield SubscribeChannels((channel,))
            assert isinstance(held, ChannelSubscription), held
        return (yield SubscribeChannels((channel,)))

    with pytest.raises(BrokerConnectionsExhausted, match="pool"):
        _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(holds_too_many()))


SLOW_LIMIT: Final = "pubsub 1048576 1048576 0"
DEFAULT_LIMIT: Final = "pubsub 33554432 8388608 60"
NOTICE_BYTES: Final = 256 * 1024
NOTICES: Final = 160


def test_subscriber_that_does_not_read_is_disconnected_on_redis(redis_url: str) -> None:
    """Can notices be dropped while the connection stays alive? Not by the server's output buffer limit: a
    subscriber that does not read is disconnected when the notices waiting for it pass
    ``client-output-buffer-limit pubsub`` (set to 1 MB here; 40 MB are announced). The subscriber reads what was
    already on its way and then learns of the loss as ``BrokerUnreachable`` — never as a silent skip — and the
    announcer sees the receivers drop to 0."""
    channel = f"{_prefix()}:slow"

    @do
    def floods_a_subscriber_that_does_not_read() -> (
        "EffectGenerator[tuple[tuple[int, ...], int, object]]"
    ):
        subscription = yield SubscribeChannels((channel,))
        receivers: tuple[int, ...] = ()
        for index in range(NOTICES):
            count = yield Announce(channel, "flood", f"{index:06d}" + "x" * NOTICE_BYTES)
            receivers = (*receivers, count)
        read = 0
        while read <= NOTICES:
            notice = yield NextAnnouncement(subscription)
            if not isinstance(notice, Announcement):
                return (receivers, read, notice)
            # Nothing is skipped in the middle: what arrives is the unbroken beginning of what was announced.
            assert notice.body.startswith(f"{read:06d}"), (read, notice.body[:6])
            read += 1
        return (receivers, read, None)

    with redis.Redis.from_url(redis_url) as admin:
        admin.config_set("client-output-buffer-limit", SLOW_LIMIT)
        try:
            receivers, read, end = _run_on_wall_clock(
                redis_notice_handler(redis_url, TIMEOUT_SECONDS)(
                    floods_a_subscriber_that_does_not_read()
                )
            )
        finally:
            admin.config_set("client-output-buffer-limit", DEFAULT_LIMIT)
    assert receivers[0] == 1, receivers[:3]
    assert receivers[-1] == 0, receivers[-3:]
    assert isinstance(end, BrokerUnreachable), end
    assert read < receivers.count(1), (read, receivers.count(1))


# --- a sender the broker could not take a notice from, on a real server ---------------------
# The production path of a missed notice: the gap mark, broker_back_by_retry trying a connection (PING) at its
# interval only while a gap is held, the gap notice once the server answers again, and the trying stopping after.

RETRY_SECONDS: Final = 0.2


@final
class _SenderLink:
    """A TCP relay between one sender and the server, which the test can make refuse: while it refuses, every
    connection the sender makes is closed at once (and counted) and the connections it had are cut. The receivers
    connect to the server directly, so they stay subscribed and connected."""

    def __init__(self, server_port: int) -> None:
        """Listen on a free port and relay every accepted connection to ``server_port``."""
        self._server_port = server_port
        self._listener = socket.create_server(("127.0.0.1", 0))
        self.port = int(self._listener.getsockname()[1])
        self._mut_refusing = False
        self._mut_opened = 0
        self._mut_live: tuple[socket.socket, ...] = ()
        threading.Thread(target=self._accepting, daemon=True).start()

    @property
    def url(self) -> str:
        """The URL the sender uses instead of the server's."""
        return f"redis://127.0.0.1:{self.port}/0"

    def refuse(self) -> None:
        """From now on, close every connection the sender makes, and cut the ones it has."""
        self._mut_refusing = True
        live, self._mut_live = self._mut_live, ()
        for end in live:
            with contextlib.suppress(OSError):
                end.close()

    def accept(self) -> None:
        """Relay the sender's connections again."""
        self._mut_refusing = False

    def _accepting(self) -> None:
        """Accept connections for as long as the process runs (the thread is a daemon)."""
        while True:
            client, _ = self._listener.accept()
            self._mut_opened += 1
            if self._mut_refusing:
                client.close()
                continue
            server = socket.create_connection(("127.0.0.1", self._server_port))
            self._mut_live = (*self._mut_live, client, server)
            threading.Thread(target=_pumped, args=(client, server), daemon=True).start()
            threading.Thread(target=_pumped, args=(server, client), daemon=True).start()


def _pumped(source: socket.socket, target: socket.socket) -> None:
    """Copy bytes from ``source`` to ``target`` until either end is closed, then close both."""
    with contextlib.suppress(OSError):
        while chunk := source.recv(65536):
            target.sendall(chunk)
    for end in (source, target):
        with contextlib.suppress(OSError):
            end.close()


def _port_of(url: str) -> int:
    """The port of a ``redis://host:port/db`` URL."""
    return int(url.rsplit(":", 1)[1].split("/", 1)[0])


def _sender_routes(prefix: str) -> "tuple[NoticeRoute[object], ...]":
    """``law_routes`` without the channels they read (a process that only sends)."""
    return tuple(
        NoticeRoute(r.event_type, r.wire_name, r.channel, r.encode, r.decode, r.when_unsent)
        for r in law_routes(prefix)
    )


def test_a_sender_cut_off_alone_tells_its_gap_to_a_connected_reader_when_it_reaches_the_server_on_redis(
    redis_url: str,
) -> None:
    """Red 11 of the review: only the sender loses the server; the reader stays subscribed and connected. The
    sender's Publish answers NoticeGapMarked, a connection is tried every interval while the gap is held, the gap
    reaches the reader as SourceMissed once the sender's connection works again, and then nothing more is tried."""
    prefix = _prefix()
    link = _SenderLink(_port_of(redis_url))

    @do
    def reads(started: Promise[object]) -> "EffectGenerator[object]":
        yield WaitForEvent(SourceStarted)
        yield CompletePromise(started, None)
        return (yield WaitForEvent(SourceMissed, LawNote))

    @do
    def sends() -> "EffectGenerator[tuple[object, int, int, int]]":
        link.refuse()
        answer = yield Publish(LawNote("lost"))
        yield Delay(1.0)
        during = link._mut_opened
        link.accept()
        yield Delay(1.0)
        told = link._mut_opened
        yield Delay(1.0)
        return (answer, during, told, link._mut_opened)

    @do
    def both() -> "EffectGenerator[tuple[object, ...]]":
        started: Promise[object] = yield CreatePromise()
        reader_events = patient_notice_events("law-connected", law_routes(prefix), PATIENCE_SECONDS)
        reader = yield Spawn(
            subscribed_event_handler(
                EventBus(), "law-connected", (SourceStarted, SourceMissed, LawNote)
            )(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(reader_events(reads(started))))
        )
        yield Wait(started.future)
        sender_events = notice_events_handler("law-cut-off", _sender_routes(prefix))
        sent = yield subscribed_event_handler(EventBus(), "law-cut-off")(
            redis_notice_handler(link.url, TIMEOUT_SECONDS)(
                broker_back_by_retry(RETRY_SECONDS)(sender_events(sends()))
            )
        )
        heard = yield Wait(reader)
        return (*sent, heard)

    answer, during, told, later, heard = _run_on_wall_clock(both())
    assert isinstance(answer, NoticeGapMarked), answer
    assert during >= 3, (
        f"a connection is tried every {RETRY_SECONDS} s while the gap is held: {during}"
    )
    assert heard == SourceMissed("law-connected", f"{prefix}:note"), heard
    assert later == told, f"nothing is tried once the gap was told: {told} → {later}"


def _started_server(executable: str, port: int, directory: str) -> "subprocess.Popen[str]":
    """Start ``executable`` (a redis-server) of a test's own on ``port`` and wait for it to say it listens."""
    arguments = [
        executable,
        "--port",
        str(port),
        "--bind",
        "127.0.0.1",
        "--save",
        "",
        "--appendonly",
        "no",
    ]
    server = subprocess.Popen(arguments, cwd=directory, stdout=subprocess.PIPE, text=True)
    assert server.stdout is not None
    for line in server.stdout:
        if READY_LINE in line:
            return server
    raise AssertionError(f"redis-server ended before it was ready (exit {server.poll()})")


@final
class _Tries:
    """What the recording layer saw on the sender's side: how many connection tries and how many gap notices."""

    __slots__ = ("_mut_gaps", "_mut_probes")

    def __init__(self) -> None:
        """Start having seen nothing."""
        self._mut_probes = 0
        self._mut_gaps = 0


def _counting(tries: _Tries) -> "ProgramHandler":
    """The layer between ``broker_back_by_retry`` and the Redis handler that counts the tries and the gap notices
    and passes everything on."""

    @do
    def handler(effect: ProbeBroker | Announce, k: K) -> "EffectGenerator[object]":
        """Count a try or a gap notice; pass the effect on."""
        if isinstance(effect, ProbeBroker):
            tries._mut_probes += 1
        elif effect.is_gap:
            tries._mut_gaps += 1
        yield Pass(effect, k)
        return None

    return program_handler(handler)


def test_a_restarted_server_is_tried_only_while_a_gap_is_held_and_told_one_gap_on_redis(
    tmp_path: Path, redis_server: str
) -> None:
    """The server itself stops and starts again on the same port. Nothing is tried before the outage; while the gap
    is held a connection is tried every interval; once the server answers, exactly one gap notice goes out and
    the trying stops; the next Publish is sent as usual."""
    port = _free_port()
    url = f"redis://127.0.0.1:{port}/0"
    tries = _Tries()
    server = _started_server(redis_server, port, str(tmp_path))
    try:

        @do
        def rides_a_restart() -> "EffectGenerator[tuple[object, ...]]":
            nonlocal server
            first = yield Publish(LawNote("before"))
            yield Delay(0.5)
            before = tries._mut_probes
            server.terminate()
            server.wait(timeout=20)
            missed = yield Publish(LawNote("lost"))
            yield Delay(1.0)
            during = tries._mut_probes
            server = _started_server(redis_server, port, str(tmp_path))
            yield Delay(1.0)
            told = (tries._mut_probes, tries._mut_gaps)
            yield Delay(1.0)
            later = (tries._mut_probes, tries._mut_gaps)
            after = yield Publish(LawNote("after"))
            return (first, before, missed, during, told, later, after)

        events = notice_events_handler("law-restart", _sender_routes(_prefix()))
        program = subscribed_event_handler(EventBus(), "law-restart")(
            redis_notice_handler(url, TIMEOUT_SECONDS)(
                _counting(tries)(broker_back_by_retry(RETRY_SECONDS)(events(rides_a_restart())))
            )
        )
        first, before, missed, during, told, later, after = _run_on_wall_clock(program)
    finally:
        server.terminate()
        server.wait(timeout=20)
    assert isinstance(first, NoticeSent), first
    assert before == 0, "nothing is tried while no gap is held"
    assert isinstance(missed, NoticeGapMarked), missed
    assert during >= 3, (
        f"a connection is tried every {RETRY_SECONDS} s while the gap is held: {during}"
    )
    assert told[1] == 1, f"one gap notice once the server answers: {told}"
    assert later == told, f"nothing more is tried or told: {told} → {later}"
    assert isinstance(after, NoticeSent), after


def _redis_party_under(url: str) -> PartyUnder:
    """Parties on the real server with a given layer under ``notice_events_handler`` (each its own process — own
    queue, own connections), with the routes ``GAP_LAWS`` name their channel by."""

    def party_under(layer: Layer):
        def as_party(
            source: str, event_types: tuple[type, ...], body: Program[object]
        ) -> Program[object]:
            events = patient_notice_events(source, law_routes(PREFIX), PATIENCE_SECONDS)
            queue = subscribed_event_handler(EventBus(), source, event_types)
            return queue(redis_notice_handler(url, TIMEOUT_SECONDS)(layer(events(body))))

        return as_party

    return party_under


@pytest.mark.parametrize("law", GAP_LAWS, ids=lambda law: law.__name__)
def test_gap_law_holds_on_redis(law, redis_url: str) -> None:
    """The gap laws with the real server underneath: only the senders' side is refused (by the same layer as on the
    in-memory broker); the receivers stay subscribed to the real server."""
    _run_on_wall_clock(law(gap_harness_over(_redis_party_under(redis_url))))


def test_sends_of_many_tasks_reach_the_server_beside_each_other_on_redis(redis_url: str) -> None:
    """35 tasks publish together through one wrapper: every notice reaches the reader once, more than one is on its way
    at a time, and never more than the wrapper's 16 (each holds a connection of the client's pool)."""
    inside = 0
    peak = 0

    @do
    def counting(effect: Announce, k: K) -> "EffectGenerator[object]":
        """Count the notices on their way to the server."""
        nonlocal inside, peak
        inside += 1
        peak = max(peak, inside)
        answer = yield effect
        inside -= 1
        return (yield Resume(k, answer))

    names = frozenset(f"note-{number}" for number in range(35))
    party = _redis_party_under(redis_url)(program_handler(counting))

    @do
    def publishes(name: str) -> "EffectGenerator[object]":
        return (yield Publish(LawNote(name)))

    @do
    def sends_and_hears() -> "EffectGenerator[object]":
        tasks: tuple[Task[object], ...] = ()
        for name in sorted(names):
            tasks = (*tasks, (yield Spawn(publishes(name))))
        answers: tuple[object, ...] = ()
        for task in tasks:
            answers = (*answers, (yield Wait(task)))
        heard: tuple[LawNote, ...] = ()
        while len(heard) < len(names):
            heard = (*heard, (yield WaitForEvent(LawNote)))
        return (answers, heard)

    answers, heard = _run_on_wall_clock(party("law-many-sends", (LawNote,), sends_and_hears()))
    assert all(answer == NoticeSent(1) for answer in answers), answers
    assert sorted(note.text for note in heard) == sorted(names), heard
    assert 1 < peak <= 16, peak
    assert inside == 0


def test_a_server_that_stops_answering_cannot_hold_a_publish_past_the_timeout_on_redis(
    tmp_path: Path, redis_server: str
) -> None:
    """Fix A of the review: the server keeps its connections but answers nothing (SIGSTOP). The Publish is answered
    NoticeGapMarked within the timeout (one call and its one repeat on a fresh connection), instead of waiting
    for an answer that does not come."""
    port = _free_port()
    url = f"redis://127.0.0.1:{port}/0"
    server = _started_server(redis_server, port, str(tmp_path))
    try:

        @do
        def publishes_into_a_stopped_server() -> "EffectGenerator[tuple[object, object, float]]":
            first = yield Publish(LawNote("before"))
            os.kill(server.pid, signal.SIGSTOP)
            started = time.monotonic()
            stopped = yield Publish(LawNote("into the stop"))
            return (first, stopped, time.monotonic() - started)

        events = notice_events_handler("law-stopped", _sender_routes(_prefix()))
        program = subscribed_event_handler(EventBus(), "law-stopped")(
            redis_notice_handler(url, TIMEOUT_SECONDS)(
                broker_back_by_retry(RETRY_SECONDS)(events(publishes_into_a_stopped_server()))
            )
        )
        first, stopped, seconds = _run_on_wall_clock(program)
    finally:
        os.kill(server.pid, signal.SIGCONT)
        server.terminate()
        server.wait(timeout=20)
    assert isinstance(first, NoticeSent), first
    assert isinstance(stopped, NoticeGapMarked), stopped
    assert seconds < 2 * TIMEOUT_SECONDS + 1.0, f"the Publish was held {seconds:.2f} s"


# --- a subscription's connection that went half-open -----------------------------------------
# A subscriber hears nothing from a silent server, so a connection whose peer stopped answering (the network cut, the
# host gone, the process stopped) looked alive until TCP keep-alive's OS defaults gave up (Linux: about 2 h 11 min).
# The subscriptions' connection now asks PING while it is quiet; no answer within the silence makes it lost.


def test_a_half_open_subscription_is_told_as_stalled_within_the_default_silence_on_redis(
    tmp_path: Path, redis_server: str
) -> None:
    """The server keeps the reader's connection but answers nothing (SIGSTOP — the peer's kernel still holds the TCP
    connection, so TCP keep-alive would not tell it). The reader's source publishes SourceStalled within the
    handler's default silence (7 s — the target of the read replica's keeper in agora), instead of waiting without
    a limit for a notice that cannot come."""
    port = _free_port()
    url = f"redis://127.0.0.1:{port}/0"
    server = _started_server(redis_server, port, str(tmp_path))
    stopped = False
    try:

        @do
        def stalls_when_the_server_stops() -> "EffectGenerator[tuple[object, float]]":
            nonlocal stopped
            yield WaitForEvent(SourceStarted)
            os.kill(server.pid, signal.SIGSTOP)
            stopped = True
            started = time.monotonic()
            stalled = yield WaitForEvent(SourceStalled)
            return (stalled, time.monotonic() - started)

        events = patient_notice_events("law-half-open", law_routes(_prefix()), PATIENCE_SECONDS)
        program = subscribed_event_handler(EventBus(), "law-half-open", (SourceStarted, SourceStalled))(
            redis_notice_handler(url, TIMEOUT_SECONDS)(
                broker_back_by_retry(RETRY_SECONDS)(events(stalls_when_the_server_stops()))
            )
        )
        stalled, seconds = _run_on_wall_clock(program)
    finally:
        if stopped:
            os.kill(server.pid, signal.SIGCONT)
        server.terminate()
        server.wait(timeout=20)
    assert isinstance(stalled, SourceStalled), stalled
    assert stalled.source == "law-half-open", stalled
    assert seconds <= SUBSCRIPTION_SILENCE_SECONDS + 1.0, f"the half-open connection was told after {seconds:.2f} s"


QUIET_SILENCE_SECONDS: Final = 0.5
QUIET_SECONDS: Final = 3.0


def _pings_answered(url: str) -> int:
    """How many PING the server has answered since it started (``INFO commandstats``)."""
    with redis.Redis.from_url(url) as admin:
        stats = admin.info("commandstats")
    return int(stats.get("cmdstat_ping", {}).get("calls", 0))


@pytest.mark.parametrize("protocol", [2, 3], ids=["resp2", "resp3"])
def test_a_quiet_subscription_that_answers_its_pings_stays_subscribed_on_redis(redis_url: str, protocol: int) -> None:
    """A subscription that hears no notice for many times its silence, on a server that answers, is not dropped:
    each quiet stretch ends with a PING the server answers, no SourceStalled is published, and the next notice
    arrives on the same subscription. Under both protocols: the answer to PING on a subscribed connection is
    ``["pong", ""]`` under RESP2 and ``PONG`` under RESP3 (redis-py's default since 8)."""
    prefix = _prefix()
    url = f"{redis_url}?protocol={protocol}"
    pings_before = _pings_answered(redis_url)

    @do
    def stays_quiet() -> "EffectGenerator[object]":
        yield WaitForEvent(SourceStarted)
        yield Delay(QUIET_SECONDS)
        yield Publish(LawNote("after the quiet"))
        return (yield WaitForEvent(SourceStalled, LawNote))

    events = patient_notice_events("law-quiet", law_routes(prefix), PATIENCE_SECONDS)
    program = subscribed_event_handler(EventBus(), "law-quiet", (SourceStarted, SourceStalled, LawNote))(
        redis_notice_handler(url, TIMEOUT_SECONDS, QUIET_SILENCE_SECONDS)(
            broker_back_by_retry(RETRY_SECONDS)(events(stays_quiet()))
        )
    )
    heard = _run_on_wall_clock(program)
    pings = _pings_answered(redis_url) - pings_before
    assert heard == LawNote("after the quiet"), heard
    # One PING per quiet stretch of half the silence (answered at once), so about QUIET_SECONDS / (silence / 2).
    assert pings >= QUIET_SECONDS / QUIET_SILENCE_SECONDS, f"the quiet subscription asked {pings} PING"


@pytest.mark.parametrize("silence", [0, -1.0, True, "7"], ids=["zero", "negative", "bool", "text"])
def test_the_silence_must_be_a_positive_number(silence: object) -> None:
    with pytest.raises(ValueError, match="silence_seconds"):
        redis_notice_handler("redis://127.0.0.1:9/0", TIMEOUT_SECONDS, silence)  # type: ignore[arg-type]


# --- kept channels (the same promises as test_kept_notices_memory.py) ------------------
# Short, so the tests wait little on the wall clock.
REDELIVER_SECONDS = 0.5


def _kept_channel() -> str:
    """A kept channel of a test's own on the shared server."""
    return f"{_prefix()}:kept"


def test_a_kept_notice_is_handed_out_again_until_it_is_acknowledged_on_redis(redis_url: str) -> None:
    channel = _kept_channel()

    @do
    def reads_without_acknowledging() -> "EffectGenerator[object]":
        subscription = yield SubscribeChannels((channel,), kept=(channel,), reader="reader")
        kept = yield Announce(channel, "law-note", "one", kept=True)
        first: Announcement = yield NextAnnouncement(subscription)
        handed = time.monotonic()
        again: Announcement = yield NextAnnouncement(subscription)
        waited = time.monotonic() - handed
        yield AckAnnouncement(subscription, again)
        yield Announce(channel, "law-note", "two", kept=True)
        after: Announcement = yield NextAnnouncement(subscription)
        return kept, first, again, waited, after

    handler = redis_notice_handler(redis_url, TIMEOUT_SECONDS, redeliver_seconds=REDELIVER_SECONDS)
    kept, first, again, waited, after = _run_on_wall_clock(handler(reads_without_acknowledging()))
    assert kept == 1, kept
    assert (first.channel, first.name, first.body) == (channel, "law-note", "one"), first
    assert first.receipt, first
    assert again == first, again
    assert waited >= REDELIVER_SECONDS, waited
    assert (after.body, after.receipt != first.receipt) == ("two", True), after


def test_a_notice_published_on_a_kept_channel_still_reaches_its_reader_on_redis(redis_url: str) -> None:
    # A sender of the old version announces with PUBLISH on the channel the new reader reads as kept.
    channel = _kept_channel()

    @do
    def hears_an_old_sender() -> "EffectGenerator[object]":
        subscription = yield SubscribeChannels((channel,), kept=(channel,), reader="reader")
        sent = yield Announce(channel, "law-note", "old")
        return sent, (yield NextAnnouncement(subscription))

    sent, heard = _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(hears_an_old_sender()))
    assert sent == 1, sent
    assert heard == Announcement(channel, "law-note", "old"), heard


def test_a_readers_first_subscription_starts_at_the_end_of_the_stream_on_redis(redis_url: str) -> None:
    channel = _kept_channel()

    @do
    def subscribes_late() -> "EffectGenerator[object]":
        yield Announce(channel, "law-note", "before", kept=True)
        subscription = yield SubscribeChannels((channel,), kept=(channel,), reader="reader")
        yield Announce(channel, "law-note", "after", kept=True)
        return (yield NextAnnouncement(subscription))

    heard = _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(subscribes_late()))
    assert heard.body == "after", heard


def test_a_reader_goes_on_from_where_it_was_after_its_connections_were_killed_on_redis(redis_url: str) -> None:
    channel = _kept_channel()

    @do
    def killed() -> "EffectGenerator[None]":
        """Break every client connection of the server (the admin connection that asks is spared)."""
        with redis.Redis.from_url(redis_url) as admin:
            admin.client_kill_filter(_type="normal", skipme=True)
            admin.client_kill_filter(_type="pubsub", skipme=True)
        yield Pure(None)

    @do
    def rides_a_kill() -> "EffectGenerator[object]":
        subscription = yield SubscribeChannels(("plain", channel), kept=(channel,), reader="reader")
        yield Announce(channel, "law-note", "held", kept=True)
        held: Announcement = yield NextAnnouncement(subscription)
        yield killed()
        lost = yield NextAnnouncement(subscription)
        yield CloseSubscription(subscription)
        yield Announce(channel, "law-note", "between", kept=True)
        again = yield SubscribeChannels(("plain", channel), kept=(channel,), reader="reader")
        between: Announcement = yield NextAnnouncement(again)
        yield AckAnnouncement(again, between)
        repeated: Announcement = yield NextAnnouncement(again)
        return held, lost, between, repeated

    # The default redelivery time: the killed connection must be told before the held notice is due again.
    held, lost, between, repeated = _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(rides_a_kill()))
    assert held.body == "held", held
    assert isinstance(lost, BrokerUnreachable), lost
    assert between.body == "between", between
    assert repeated == held, repeated


def test_a_kept_notice_lost_on_the_way_to_the_bus_is_received_on_redis(redis_url: str) -> None:
    state = SimpleNamespace(dropped=False)
    routes = kept_routes()

    @do
    def sends_and_waits() -> "EffectGenerator[object]":
        yield WaitForEvent(SourceStarted)
        yield Publish(LawNote("lost"))
        first = yield WaitForEvent(LawNote)
        yield Publish(LawNote("next"))
        second = yield WaitForEvent(LawNote)
        return first, second

    events = patient_notice_events("law-kept-redis", routes, PATIENCE_SECONDS)
    queue = subscribed_event_handler(EventBus(), "law-kept-redis", (SourceStarted, LawNote))
    broker = redis_notice_handler(redis_url, TIMEOUT_SECONDS, redeliver_seconds=REDELIVER_SECONDS)
    party = queue(broker(_drops_the_first_kept_notice(state)(events(sends_and_waits()))))
    first, second = _run_on_wall_clock(party)
    assert state.dropped
    assert (first, second) == (LawNote("lost"), LawNote("next")), (first, second)


# --- one read takes what has already come -----------------------------------------------
# A source publishes each notice's event on its bus; when every NextAnnouncement is one Await, the source's task parks
# per notice, and a subscriber whose reaction is long takes one event per reaction. One read must take the crowd.

CROWD: Final = 200


@final
class _Awaits:
    """How many ``Await`` the Redis handler performed (counted by ``_awaits_counted``)."""

    def __init__(self) -> None:
        """Start at none."""
        self._mut_count = 0

    def add(self) -> None:
        """Count one more."""
        self._mut_count += 1

    @property
    def count(self) -> int:
        """How many were counted."""
        return self._mut_count


def _awaits_counted(awaits: _Awaits) -> "ProgramHandler":
    """The layer between the Redis handler and the asyncio bridge that counts every ``Await`` and passes it on."""

    @do
    def handler(effect: Await, k: K) -> "EffectGenerator[object]":
        awaits.add()
        yield Pass(effect, k)

    return program_handler(handler)


def test_a_crowd_that_came_is_handed_out_with_a_few_reads_on_redis(redis_url: str) -> None:
    plain = f"{_prefix()}:plain"
    channel = _kept_channel()
    awaits = _Awaits()

    @do
    def reads_a_crowd() -> "EffectGenerator[object]":
        subscription = yield SubscribeChannels((plain, channel), kept=(channel,), reader="reader")
        for index in range(CROWD):
            yield Announce(plain, "law-note", f"p{index:03d}")
            yield Announce(channel, "law-note", f"k{index:03d}", kept=True)
        # Let the Pub/Sub notices reach the subscription's connection.
        yield Delay(0.3)
        before = awaits.count
        heard: tuple[str, ...] = ()
        for _ in range(2 * CROWD):
            notice: Announcement = yield NextAnnouncement(subscription)
            if notice.receipt:
                yield AckAnnouncement(subscription, notice)
            heard = (*heard, notice.body)
        return heard, awaits.count - before

    handler = redis_notice_handler(redis_url, TIMEOUT_SECONDS)
    heard, reads = run(
        scheduled(await_handler(async_time_handler()(_awaits_counted(awaits)(handler(reads_a_crowd())))))
    )
    # Every notice, each channel's in the order announced.
    assert tuple(body for body in heard if body.startswith("p")) == tuple(f"p{i:03d}" for i in range(CROWD)), heard
    assert tuple(body for body in heard if body.startswith("k")) == tuple(f"k{i:03d}" for i in range(CROWD)), heard
    # One read per notice before (2 * CROWD Awaits); now the first read takes what came on both, a second at most
    # takes the side that had not answered yet.
    assert reads <= 3, reads


# --- Holds kept by the Redis handler (KeepSending) and the wait for a word in the server (AwaitHandover) -------------
# ADR-DOE-EVENTS-002 R3 and R9: the one interval is the renewal of a process's own kept hold; a waiting start blocks
# on the server (BLPOP) and is woken by a word left or a hold released.


@dataclass(frozen=True)
class _HoldWindow:
    hold_seconds: float
    renew_seconds: float


@pytest.fixture
def short_holds(monkeypatch: pytest.MonkeyPatch) -> _HoldWindow:
    """Holds of 0.6 s renewed every 0.15 s on the Redis handler, so the tests see a hold outlive its seconds."""
    from doeff_events._handlers import redis_notices

    monkeypatch.setattr(redis_notices, "SENDING_HOLD_SECONDS", 0.6)
    monkeypatch.setattr(redis_notices, "SENDING_RENEW_SECONDS", 0.15)
    return _HoldWindow(hold_seconds=0.6, renew_seconds=0.15)


def test_a_kept_hold_outlives_its_seconds_until_it_is_released_on_redis(
    redis_url: str, short_holds: _HoldWindow
) -> None:
    from doeff_events import AwaitHandover, HandoverStillHeld, KeepSending, ReleaseSending

    channel = f"{_prefix()}:kept"

    @do
    def previous(ready: Promise[object], done: Promise[object]) -> "EffectGenerator[object]":
        yield KeepSending(channel, "sender", "previous", "", 1000)
        yield CompletePromise(ready, None)
        yield Wait(done.future)
        yield ReleaseSending(channel, "sender", "previous")
        return None

    @do
    def scene() -> "EffectGenerator[tuple[object, object]]":
        ready = yield CreatePromise()
        done = yield CreatePromise()
        task = yield Spawn(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(previous(ready, done)))
        yield Wait(ready.future)
        yield Delay(3 * short_holds.hold_seconds)
        held = yield redis_notice_handler(redis_url, TIMEOUT_SECONDS)(AwaitHandover(channel, "sender", "new", 0.0, "", 2000))
        yield CompletePromise(done, None)
        yield Wait(task)
        after = yield redis_notice_handler(redis_url, TIMEOUT_SECONDS)(AwaitHandover(channel, "sender", "new", 0.0, "", 2000))
        return (held, after)

    held, after = _run_on_wall_clock(scene())
    assert isinstance(held, HandoverStillHeld), held
    assert after is False, after


def test_a_start_waiting_behind_a_process_that_dies_goes_on_when_its_hold_runs_out_on_redis(
    redis_url: str, short_holds: _HoldWindow
) -> None:
    # The previous process's handler ends without releasing (its renewal stops — it died): the start waiting past its
    # seconds is answered once the hold ran out, by the hold's own deadline (no word: False).
    from doeff_events import AwaitHandover, KeepSending

    channel = f"{_prefix()}:died"

    @do
    def scene() -> "EffectGenerator[tuple[object, float]]":
        yield redis_notice_handler(redis_url, TIMEOUT_SECONDS)(KeepSending(channel, "sender", "previous", "", 1000))
        began = time.monotonic()
        answer = yield redis_notice_handler(redis_url, TIMEOUT_SECONDS)(
            AwaitHandover(channel, "sender", "new", 0.0, "", 2000, True)
        )
        return (answer, time.monotonic() - began)

    answer, waited = _run_on_wall_clock(scene())
    assert answer is False, answer
    assert waited <= short_holds.hold_seconds + 0.5, waited


def test_a_word_left_wakes_the_waiting_start_at_once_on_redis(redis_url: str) -> None:
    # A start that waits 30 s for the word is answered as soon as the previous process leaves it (BLPOP is woken).
    from doeff_events import AwaitHandover, KeepSending, LeaveHandover

    channel = f"{_prefix()}:woken"

    @do
    def previous() -> "EffectGenerator[None]":
        yield KeepSending(channel, "sender", "previous", "", 1000)
        yield Delay(0.5)
        yield LeaveHandover(channel, "sender", "", "previous")

    @do
    def scene() -> "EffectGenerator[tuple[object, float]]":
        task = yield Spawn(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(previous()))
        yield Delay(0.1)
        began = time.monotonic()
        answer = yield redis_notice_handler(redis_url, TIMEOUT_SECONDS)(
            AwaitHandover(channel, "sender", "new", 30.0, "", 2000)
        )
        waited = time.monotonic() - began
        yield Wait(task)
        return (answer, waited)

    answer, waited = _run_on_wall_clock(scene())
    assert answer is True, answer
    assert waited < 5.0, waited


def test_a_renewal_refused_by_a_full_pool_is_raised_at_the_release_on_redis(
    redis_url: str, short_holds: _HoldWindow, monkeypatch: pytest.MonkeyPatch
) -> None:
    # BrokerConnectionsExhausted is never swallowed: a renewal that meets a full pool stops, logs it, and the release
    # of the hold raises it.
    from doeff_events import KeepSending, ReleaseSending
    from doeff_events._handlers import redis_notices
    from redis.exceptions import MaxConnectionsError

    channel = f"{_prefix()}:full"
    real = redis_notices._sending_held
    calls = []

    async def full_after_first(client: object, effect: object) -> bool:
        calls.append(effect)
        if len(calls) > 1:
            raise MaxConnectionsError("Too many connections")
        return await real(client, effect)  # type: ignore[arg-type]

    monkeypatch.setattr(redis_notices, "_sending_held", full_after_first)

    @do
    def scene() -> "EffectGenerator[None]":
        yield KeepSending(channel, "sender", "previous", "", 1000)
        yield Delay(3 * short_holds.renew_seconds)
        yield ReleaseSending(channel, "sender", "previous")

    with pytest.raises(BrokerConnectionsExhausted):
        _run_on_wall_clock(redis_notice_handler(redis_url, TIMEOUT_SECONDS)(scene()))
