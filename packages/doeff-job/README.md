# doeff-job

The native module that doeff-cluster's Python calls (`import doeff_job`): the job's types and the decisions that start a job, moved out of Hy into Rust
(design: the worker starts a declared binary directly; JobSpec, the reading of a declaration, the wire and the launch decision live here).

It is a PyO3 extension built through `doeff_cargo_backend.py` (ADR-DOE-BUILD-001), the same entry as doeff-watch, and loads on free-threaded Python 3.14t
without turning the GIL back on.

It also holds `LineProcess`, the child process that talks in lines (`src/line_child.rs`): the command-line agents of doeff-agent-tools are children of this
shape, and how one is started, read, capped and taken down is written here once.
