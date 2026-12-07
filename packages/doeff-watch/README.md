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
