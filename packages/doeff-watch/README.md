# doeff-watch

Small native watcher that sits between the doeff-cluster worker and one job. It keeps the command-line contract of
`python -m doeff_cluster._worker.entry.shim` (doeff-agent-tools) — adopting the job's descendants, the stop grace, the
owner's end of file, stamped and shipped log lines, the notice relay, the owner socket and the exit file — in a process
whose private memory is far below the Python watcher's (about 20 MB per job).

```
doeff-watch <grace seconds> [--stamp-lines] [--notice-env <name>] [--orphan-seconds <s>] [--owner-socket <path>] [--exit-path <path>] -- <job command...>
```

Only plain `http` collectors are shipped to (no TLS stack in this process); an `https` collector is refused with a reason line and the log file still
gets every line.

## The threads that carry the output

With `--stamp-lines` a thread reads the job's pipe until the end signal the watcher gives after the job ended. A signal that interrupts a wait is
not the end: `sys::poll_readable` answers `Ready`, `TimedOut`, `Interrupted` or `Failed`, and the reader waits again on the middle two. Every
helper thread starts with `helper::helper_thread`, which blocks SIGCHLD and SIGTERM, so those reach the main thread only.

If a thread that carries the output cannot start or ends while the job still runs, the log file and the collector get one line at once:

```
line_stamp: output thread lost while the job runs -- <why>
```

Count the lines with this head to alert on it (the watcher has no metrics endpoint of its own). A job whose output nobody reads blocks as soon
as the pipe is full.

## `--fetch`: run a binary taken from a registry by its digest

```
doeff-watch <grace seconds> --fetch <registry>/<repo>@sha256:<digest> --binaries-dir <dir> [flags] -- [<argument>...]
```

The blob is taken from the plain-http OCI registry (`GET /v2/<repo>/blobs/sha256:<digest>`, at most 3 redirects), checked against the digest,
and placed at `<dir>/<digest>` (executable; ELF on Linux, a one-cpu 64-bit Mach-O on macOS, or `#!` on both); the placed file is then the job's program and the words after `--` are its arguments.
A file already at `<dir>/<digest>` that still has the digest is used without calling the registry. One fetch takes at most 120 seconds and
accepts at most 256 MiB (`FETCH_SECONDS_LIMIT` and `FETCH_BYTES_LIMIT` in `src/fetch.rs`).

There is no fallback: a failed fetch, a digest that does not match, a file that cannot be executed, a limit that was passed and a store that
cannot be written each print one reason line and end with status 1 without starting a job (no older file, no other source). The partial file
is removed; a failed fetch leaves the files of other digests in `<dir>` alone.

After a successful fetch and before the job starts, `<dir>` is swept (`src/sweep.rs`): of the entries named by a digest, the one being started
and the newest other one (by modification time) stay, and every older one is removed. Names that are not a 64-digit digest (such as the
`<digest>.part.<pid>` file of another fetch) are never touched. An entry that cannot be removed prints one line on stderr and the job still starts.
