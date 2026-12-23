"""A subscriber whose event loop stood still does not count its own standstill as the server's silence.

The answer the subscription waits for (the ``PONG`` of its ``PING``, the entries of its ``XREAD BLOCK``) reaches the
kernel while the loop runs nothing; when the loop runs again, the answer and the timer of the silence are due in the
same turn of the loop. Before this the timer won, so a subscriber that had stopped for some seconds dropped a healthy
connection and every Pub/Sub notice until it had subscribed again (agora 2026-12-23: a turn host stopped for 4.9 s
beside a broker that answered within 0.1 s, and the order announced in that gap waited for minutes).

No redis-server is needed: a fake server on a local port sends the answer only once the loop has begun to stand still.
No time is slept: the loop is held until the answer has been sent, and then finds its clock past the end of the silence
(the clock is set forward), as a loop that stood still that long does.

No ``from __future__ import annotations`` here: the VM reads a handler's effect types from the annotation of its
first parameter.
"""

import asyncio
import contextlib
import json
import socket
import threading
import time
from collections.abc import Iterator
from typing import TYPE_CHECKING, BinaryIO, Final

import pytest
from doeff_core_effects import Await, Spawn, await_handler, scheduled
from doeff_events import (
    Announcement,
    BrokerUnreachable,
    NextAnnouncement,
    SubscribeChannels,
    redis_notice_handler,
)
from doeff_time import async_time_handler

from doeff import do, run

if TYPE_CHECKING:
    from doeff import EffectGenerator

TIMEOUT_SECONDS: Final = 5.0
# Half of it is waited before the ``PING``, and half is the room the loop has to begin its standstill in.
SILENCE_SECONDS: Final = 4.0
# The silence of the server that answers nothing: waited to its end.
SHORT_SILENCE_SECONDS: Final = 0.6
# Past the end of every wait of the silence (``XREAD`` waits longest: its block — half the silence — and the silence).
STANDSTILL_SECONDS: Final = 60.0
CHANNEL: Final = "standstill:one"
NOTICE: Final = json.dumps({"name": "said", "body": "hello"}).encode()
PONG: Final = b"*2\r\n$4\r\npong\r\n$0\r\n\r\n"


def _bulk(text: bytes) -> bytes:
    return b"$%d\r\n%s\r\n" % (len(text), text)


def _array(*items: bytes) -> bytes:
    return b"*%d\r\n" % len(items) + b"".join(items)


def _commands(connection: socket.socket) -> Iterator[list[bytes]]:
    """The RESP command arrays a client sends on ``connection``, until it closes."""
    reader = connection.makefile("rb")
    while head := reader.readline():
        yield [_read_bulk(reader) for _ in range(int(head[1:].strip()))]


def _read_bulk(reader: "BinaryIO") -> bytes:
    size = int(reader.readline()[1:].strip())
    return reader.read(size + 2)[:size]


class _Server:
    """A local RESP2 server that holds its answer to the command ``held`` until the reader's loop stands still, and
    then sends ``answer`` (``None`` = never answers it)."""

    def __init__(self, held: bytes, answer: bytes | None) -> None:
        self.held = held
        self.answer = answer
        self.asked = threading.Event()
        self.standing_still = threading.Event()
        self.answered = threading.Event()
        self.listener = socket.socket()
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen()

    @property
    def url(self) -> str:
        return f"redis://127.0.0.1:{self.listener.getsockname()[1]}/0?protocol=2"

    def accept(self) -> None:
        with contextlib.suppress(OSError):
            while True:
                connection, _ = self.listener.accept()
                threading.Thread(target=self._serve, args=(connection,), daemon=True).start()

    def _serve(self, connection: socket.socket) -> None:
        with connection, contextlib.suppress(OSError, ValueError):
            for command in _commands(connection):
                name = command[0].upper()
                if name == self.held:
                    self.asked.set()
                    if self.answer is None:
                        continue
                    self.standing_still.wait()
                    connection.sendall(self.answer)
                    self.answered.set()
                elif name == b"SUBSCRIBE":
                    for count, channel in enumerate(command[1:], start=1):
                        connection.sendall(_array(_bulk(b"subscribe"), _bulk(channel), b":%d\r\n" % count))
                elif name == b"PING":
                    connection.sendall(PONG)
                elif name == b"XREVRANGE":
                    connection.sendall(_array())
                elif name != b"XREAD":
                    connection.sendall(b"+OK\r\n")


@contextlib.contextmanager
def _serving(held: bytes, answer: bytes | None) -> Iterator[_Server]:
    server = _Server(held, answer)
    threading.Thread(target=server.accept, daemon=True).start()
    try:
        yield server
    finally:
        server.standing_still.set()
        server.listener.close()


async def _stand_still(server: _Server, monkeypatch: pytest.MonkeyPatch) -> None:
    """Hold the event loop (the reader's own) from just after the server was asked until its answer has been sent, and
    leave the loop's clock ``STANDSTILL_SECONDS`` later."""
    await asyncio.to_thread(server.asked.wait)
    loop = asyncio.get_running_loop()
    clock = loop.time
    server.standing_still.set()
    server.answered.wait()
    monkeypatch.setattr(loop, "time", lambda: clock() + STANDSTILL_SECONDS)


@do
def _hold_the_loop(server: _Server, monkeypatch: pytest.MonkeyPatch) -> "EffectGenerator[None]":
    yield Await(_stand_still(server, monkeypatch))


@do
def _heard(server: _Server, kept: bool, holds: pytest.MonkeyPatch | None) -> "EffectGenerator[object]":
    """Subscribe, let the loop stand still while the answer comes (when ``holds``), and answer what was heard."""
    channels = (CHANNEL,)
    subscription = yield (
        SubscribeChannels(channels, kept=channels, reader="standstill") if kept else SubscribeChannels(channels)
    )
    if holds is not None:
        yield Spawn(_hold_the_loop(server, holds))
    return (yield NextAnnouncement(subscription))


def _run(server: _Server, silence_seconds: float, *, kept: bool, holds: pytest.MonkeyPatch | None) -> object:
    handler = redis_notice_handler(server.url, TIMEOUT_SECONDS, silence_seconds)
    return run(scheduled(await_handler(async_time_handler()(handler(_heard(server, kept, holds))))))


def test_an_answer_to_ping_that_came_while_the_loop_stood_still_keeps_the_subscription(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    notice = _array(_bulk(b"message"), _bulk(CHANNEL.encode()), _bulk(NOTICE))
    with _serving(b"PING", PONG + notice) as server:
        heard = _run(server, SILENCE_SECONDS, kept=False, holds=monkeypatch)
    assert isinstance(heard, Announcement), heard
    assert (heard.channel, heard.name, heard.body) == (CHANNEL, "said", "hello")


def test_kept_entries_that_came_while_the_loop_stood_still_are_taken(monkeypatch: pytest.MonkeyPatch) -> None:
    entry = _array(_bulk(b"1-0"), _array(_bulk(b"name"), _bulk(b"said"), _bulk(b"body"), _bulk(b"hello")))
    answer = _array(_array(_bulk(b"doeff-events:kept:" + CHANNEL.encode()), _array(entry)))
    with _serving(b"XREAD", answer) as server:
        heard = _run(server, SILENCE_SECONDS, kept=True, holds=monkeypatch)
    assert isinstance(heard, Announcement), heard
    assert (heard.channel, heard.name, heard.body, heard.receipt) == (CHANNEL, "said", "hello", "1-0")


def test_a_server_that_does_not_answer_ping_is_still_lost_within_the_silence() -> None:
    with _serving(b"PING", None) as server:
        started = time.monotonic()
        heard = _run(server, SHORT_SILENCE_SECONDS, kept=False, holds=None)
        seconds = time.monotonic() - started
    assert isinstance(heard, BrokerUnreachable), heard
    assert "answered nothing for 0.6 s" in heard.detail, heard.detail
    assert seconds < SHORT_SILENCE_SECONDS + 3.0, f"the lost connection was told after {seconds:.2f} s"
