"""The close of a subscription stops its reads, and waits for their end, before its connection goes back to the pool.

agora-screen (2026-12-10) fell with ``RuntimeError: readuntil() called while another coroutine is already waiting for
incoming data`` in ``SubscribeChannels`` (redis-py's handshake of the connection the pool gave it) when four
subscriptions were closed and made again within 130 ms. ``CloseSubscription`` cancelled the reads from the scheduler's
thread — ``Task.cancel`` is not thread-safe there and does not wait — and closed the Pub/Sub connection at once, which
gives it back to the pool. A read still running saw its connection closed under it, and redis-py's retry (its
failure callback reconnects even when no repeat is allowed) connected it again, while the next subscription took the
same connection from the pool and connected it too: two reads of one socket. A subscription without kept channels
had no handle on its read at all: only the cancel of its task could stop it.

No redis-server is needed: a fake server on a local port answers the handshake, ``SUBSCRIBE``, ``PING``, the kept
streams' ``XREVRANGE`` and holds every ``XREAD BLOCK``. It answers the first command of each connection late
(``HANDSHAKE_SECONDS``), so a reconnect of the closed subscription's read is still in its handshake when the next
subscription takes the connection — the window of the failure, made wide.

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

import asyncio
import contextlib
import socket
import threading
import time
from collections.abc import Iterator
from typing import TYPE_CHECKING, Final

import pytest

from doeff_core_effects import Cancel, Spawn, Wait, await_handler, scheduled
from doeff_events import (
    BrokerUnreachable,
    ChannelSubscription,
    CloseSubscription,
    NextAnnouncement,
    SubscribeChannels,
    redis_notice_handler,
)
from doeff_events._handlers.redis_notices import _Listening, _next_alone, _subscription_closed
from doeff_time import Delay, async_time_handler
from redis.exceptions import ConnectionError as RedisConnectionError
from test_redis_subscription_bounds import _commands

from doeff import do, run

if TYPE_CHECKING:
    from doeff import EffectGenerator

# The subject is real time: a real asyncio loop on another thread and a fake broker on a real socket that answers late.
pytestmark = pytest.mark.realtime

TIMEOUT_SECONDS: Final = 2.0
# Far above the test's run: no read ends by its silence, and no PING is due.
SILENCE_SECONDS: Final = 30.0
# How late the fake server answers the first command of each connection (the handshake).
HANDSHAKE_SECONDS: Final = 0.3
# How long a subscriber lets its read get to the server before the subscription is closed under it.
IN_FLIGHT_SECONDS: Final = 0.1
# Four closes and makes in a row, as in agora-screen's fall.
ROUNDS: Final = 4
CHANNEL: Final = "close:one"
KEPT: Final = "close:kept"


def _bulk(text: bytes) -> bytes:
    """One RESP bulk string."""
    return b"$%d\r\n%s\r\n" % (len(text), text)


def _serve(connection: socket.socket) -> None:
    """Answer one client as a Redis server would, the first command late: ``+OK`` to the handshake, the confirmations
    of ``SUBSCRIBE``, ``PING`` as a subscribed or plain connection, no entry for ``XREVRANGE``, and nothing for
    ``XREAD BLOCK`` (it blocks until the client goes)."""
    subscribed = 0
    first = True
    with connection, contextlib.suppress(OSError, ValueError):
        for command in _commands(connection):
            if first:
                time.sleep(HANDSHAKE_SECONDS)
                first = False
            name = command[0].upper()
            if name == b"SUBSCRIBE":
                for channel in command[1:]:
                    subscribed += 1
                    connection.sendall(b"*3\r\n" + _bulk(b"subscribe") + _bulk(channel) + b":%d\r\n" % subscribed)
            elif name == b"PING":
                connection.sendall(b"*2\r\n" + _bulk(b"pong") + _bulk(b"") if subscribed else b"+PONG\r\n")
            elif name == b"XREVRANGE":
                connection.sendall(b"*0\r\n")
            elif name != b"XREAD":
                connection.sendall(b"+OK\r\n")


@contextlib.contextmanager
def _fake_server() -> Iterator[int]:
    """A local server that answers every connection as ``_serve`` does; yields its port."""
    listener = socket.socket()
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    stopping = threading.Event()

    def accept() -> None:
        while not stopping.is_set():
            try:
                connection, _ = listener.accept()
            except OSError:
                return
            threading.Thread(target=_serve, args=(connection,), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()
    try:
        yield int(listener.getsockname()[1])
    finally:
        stopping.set()
        listener.close()


def _run_on_the_fake_server(program: "EffectGenerator[object]") -> object:
    """Run ``program`` under the Redis handler on a fake server (protocol 2, the default of a ``redis://`` URL)."""
    with _fake_server() as port:
        handler = redis_notice_handler(f"redis://127.0.0.1:{port}/0?protocol=2", TIMEOUT_SECONDS, SILENCE_SECONDS)
        return run(scheduled(await_handler(async_time_handler()(handler(program)))))


@do
def _next(subscription: ChannelSubscription) -> "EffectGenerator[object]":
    """One ``NextAnnouncement`` of ``subscription``, as a source task asks it."""
    return (yield NextAnnouncement(subscription))


@do
def _closes_under_live_reads(subscribing: SubscribeChannels) -> "EffectGenerator[tuple[tuple[object, ...], tuple[object, ...]]]":
    """Close a subscription while a task's read of it is in flight and make the next one at once, ``ROUNDS`` times:
    answer what each new subscription and each read under a close came back with."""
    made: tuple[object, ...] = ()
    read: tuple[object, ...] = ()
    current = yield subscribing
    for _ in range(ROUNDS):
        if not isinstance(current, ChannelSubscription):
            break
        reading = yield Spawn(_next(current))
        yield Delay(IN_FLIGHT_SECONDS)
        yield CloseSubscription(current)
        current = yield subscribing
        made = (*made, current)
        read = (*read, (yield Wait(reading)))
    if isinstance(current, ChannelSubscription):
        yield CloseSubscription(current)
    return made, read


def test_a_close_under_a_live_read_leaves_the_connection_to_the_next_subscription() -> None:
    """The read under the close ends as a closed subscription (``BrokerUnreachable``) before the connection goes back
    to the pool; every next subscription is made on it — none falls with two reads of one socket."""
    answer = _run_on_the_fake_server(_closes_under_live_reads(SubscribeChannels((CHANNEL,))))
    assert isinstance(answer, tuple), answer
    made, read = answer
    assert all(isinstance(one, ChannelSubscription) for one in made), made
    assert len(made) == ROUNDS, made
    assert all(isinstance(answer, BrokerUnreachable) and "closed" in answer.detail for answer in read), read


@do
def _closes_cancelled_sources(subscribing: SubscribeChannels) -> "EffectGenerator[tuple[object, ...]]":
    """The way ``notice_events_handler`` ends a source: cancel the task that waits in ``NextAnnouncement``, close its
    subscription, and make the next one at once — ``ROUNDS`` times; answer each new subscription."""
    made: tuple[object, ...] = ()
    current = yield subscribing
    for _ in range(ROUNDS):
        if not isinstance(current, ChannelSubscription):
            break
        reading = yield Spawn(_next(current))
        yield Delay(IN_FLIGHT_SECONDS)
        yield Cancel(reading)
        yield CloseSubscription(current)
        current = yield subscribing
        made = (*made, current)
    if isinstance(current, ChannelSubscription):
        yield CloseSubscription(current)
    return made


def test_sources_closed_and_made_again_in_a_row_each_get_a_subscription() -> None:
    """A subscription of kept channels (its Pub/Sub read and the kept streams' read ahead run on the bridge's
    loop) closed after its source's cancel, four times in a row: every next subscription is made."""
    subscribing = SubscribeChannels((CHANNEL, KEPT), kept=(KEPT,), reader="screen")
    made = _run_on_the_fake_server(_closes_cancelled_sources(subscribing))
    assert isinstance(made, tuple), made
    assert len(made) == ROUNDS, made
    assert all(isinstance(answer, ChannelSubscription) for answer in made), made


class _SlowToEndPubSub:
    """A Pub/Sub connection whose read waits forever and takes a while to end after its cancel (redis-py closes the
    connection on the way out); it notes whether it was closed while the read still ran."""

    def __init__(self) -> None:
        """Nothing read, nothing closed yet."""
        self.reading = threading.Event()
        self.read_ended = threading.Event()
        self.mut_closed_under_the_read: bool | None = None

    async def parse_response(self, block: bool, timeout: float) -> object:
        """Wait for a reply that never comes; after a cancel, end a few turns of the loop later."""
        del block, timeout
        self.reading.set()
        try:
            await asyncio.Event().wait()
        except asyncio.CancelledError:
            await asyncio.sleep(0.05)
            raise
        finally:
            self.read_ended.set()
        raise AssertionError("no reply comes")

    async def aclose(self) -> None:
        """Note whether the read was still running."""
        self.mut_closed_under_the_read = not self.read_ended.is_set()


def test_the_close_stops_a_read_on_another_threads_loop_and_waits_for_its_end() -> None:
    """The read runs on a loop of another thread (``await_handler``'s bridge); the close runs on this one. The read
    is cancelled on its own loop and the connection is closed only after the read has ended; the read answers as a
    closed subscription."""
    loop = asyncio.new_event_loop()
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    try:
        pubsub = _SlowToEndPubSub()
        listening = _Listening(ChannelSubscription((CHANNEL,)), pubsub, None)  # pyright: ignore[reportArgumentType] — the fake PubSub
        read = asyncio.run_coroutine_threadsafe(_next_alone(listening, SILENCE_SECONDS), loop)
        assert pubsub.reading.wait(TIMEOUT_SECONDS), "the read did not start"
        listening.dropped()
        asyncio.run(_subscription_closed(listening, TIMEOUT_SECONDS))
        assert pubsub.mut_closed_under_the_read is False, "the connection was closed while the read still ran"
        error = read.exception(TIMEOUT_SECONDS)
        assert isinstance(error, RedisConnectionError) and "closed" in str(error), error
    finally:
        loop.call_soon_threadsafe(loop.stop)
        thread.join(TIMEOUT_SECONDS)
        loop.close()
