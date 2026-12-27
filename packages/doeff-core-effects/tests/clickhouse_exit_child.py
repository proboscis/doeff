"""Child process that exits via SIGTERM while a ClickHouse round trip is in flight (raised by the process-exit check in tests/test_sql_effects.hy).

Arguments: url (the fake ClickHouse endpoint) and shape.
  * shape = stop  -- the production service shape: installs os-signal-stop-handler (first StopRequested), fires a query in a separate task, and on the stop
                    signal exits without waiting for the query (the Program returns a value and Python ends normally -- the round-trip thread keeps running as a daemon).
  * shape = plain -- no SIGTERM receiver installed: receives the default SIGTERM while waiting for the query's answer.
  * shape = insert -- the same as stop, but the round trip left running is an insert (SqlInsertRows -- keep-going: the drain lets it end by itself).
  * shape = lingering -- the same as stop, but the round-trip thread stays inside its VM run after it raised its end marker, until the drain returned (the drain waits
                    only for the marker, so the interpreter used to finalize while the thread was still inside Rust frames).
After the Program returns, the child writes one line "program-ended <time.monotonic()>" to stderr (the system-wide monotonic clock -- the parent compares it
with the moment it reaped the child, to measure the tail from the end of the Program to the end of the process).
In both, when the process exits leaving the running round trip behind, the fake server sees the connection close before it writes its answer (the failure path from before the fix).
"""

from __future__ import annotations

import sys
import threading
import time

import hy  # noqa: F401  - to load doeff_core_effects' Hy modules
from doeff_core_effects import _clickhouse_http_sql as sql
from doeff_core_effects import (
    AwaitStop,
    ClickHouseDatabase,
    Spawn,
    SqlInsertRows,
    SqlQuery,
    StopRequested,
    clickhouse_http_sql_handler,
    os_signal_stop_handler,
    scheduled,
    state,
)

from doeff import do, run, with_handlers


@do
def ask():
    """Send one query to the cold store and return the answer."""
    answer = yield SqlQuery("cold", "SELECT 1", ())
    return answer


@do
def write():
    """Insert one row into the cold store and return the answer."""
    answer = yield SqlInsertRows("cold", "events", ("id",), ((1,),))
    return answer


@do
def serve_until_stop(work):
    """Install the stop receiver, fire work in a separate task, and exit on the stop signal (without waiting for the work) -- how the production service stops."""
    yield StopRequested()
    yield Spawn(work, daemon=True)
    reason = yield AwaitStop()
    return reason


def linger_after_the_end_marker() -> None:
    """Keep every round-trip thread inside its VM run after it left the ledger, until the drain of the exit has returned: the thread then wakes just as the interpreter goes on to finalize."""
    leave, settle = sql.RoundTrips.leave, sql.settle_round_trips
    drained = threading.Event()

    def leave_then_linger(ledger, request, done) -> None:
        leave(ledger, request, done)
        drained.wait()

    def settle_then_wake(settle_seconds, grace):
        left = settle(settle_seconds, grace)
        drained.set()
        return left

    sql.RoundTrips.leave = leave_then_linger
    sql.settle_round_trips = settle_then_wake


def main() -> int:
    url, shape = sys.argv[1], sys.argv[2]
    if shape == "lingering":
        linger_after_the_end_marker()
    database = ClickHouseDatabase(name="cold", url=url, database="default", user="default", password="", deadline=60.0)
    handlers = [state(), os_signal_stop_handler, clickhouse_http_sql_handler((database,))]
    programs = {"stop": lambda: serve_until_stop(ask()), "lingering": lambda: serve_until_stop(ask()), "insert": lambda: serve_until_stop(write()), "plain": ask}
    run(scheduled(with_handlers(handlers, programs[shape]())))
    print(f"program-ended {time.monotonic()}", file=sys.stderr, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
