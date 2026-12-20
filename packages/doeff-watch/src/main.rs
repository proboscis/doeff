//! doeff-watch: the native watcher between the doeff-cluster worker and one job — the same contract as
//! `python -m doeff_cluster._worker.entry.shim` (doeff-agent-tools packages/doeff-cluster/src/doeff_cluster/_worker/entry/shim.py), in a small
//! process (the Python watcher held about 20 MB of private heap per job).
//!
//! It adopts the job's descendants (PR_SET_CHILD_SUBREAPER), starts the job in its own process group, and ends only after one clean-up that
//! leaves no descendant it can stop, with the job's exit code (a signal becomes 128 + its number). Three paths reach the clean-up:
//!   (a) the stop signal (TERM to the group): deadline = signal + grace; wait for the job or the deadline;
//!   (b) the owner vanished (end of file on stdin, or on the input pipe of the generation that took the job over the owner socket): TERM to the
//!       group — or with --orphan-seconds, relay `retired` to the job and send TERM only after that many seconds;
//!   (c) the job ended by itself.
//! With --stamp-lines the job's stdout and stderr (the same log file) go through a pipe; each line gets a wall-clock stamp, and the lines are
//! also shipped as OTLP/HTTP logs when DOEFF_JOB_LOG_OTLP names a collector. With --notice-env the job gets the read end of a notice pipe and
//! the owner's lines are relayed there. With --exit-path the job's exit code is written to that file by replacement.
//! With --adopt the job is not started: it is the given child pid, and the stamped output pipe and the notice pipe are the inherited fds
//! named by --writer-fds and --relay-fd (the forked child of the warm child execs this form — flags.rs).

mod feed;
mod fetch;
mod flags;
mod job;
mod owner;
mod reap;
mod registry;
mod sha256;
mod ship;
mod stamp;
mod sweep;
mod sys;

use std::collections::HashMap;
use std::time::Instant;

use feed::{OutputLines, WriterEnds};
use ship::{job_log_plan, Shipping, SHIP_LIMITS};

const JOB_LOG_ENV_NAMES: [&str; 6] = [
    "DOEFF_JOB_LOG_OTLP",
    "DOEFF_JOB_LOG_ATTRIBUTES",
    "DOEFF_WORKER_NAME",
    "DOEFF_WORKER_JOB",
    "DOEFF_WORKER_ATTEMPT",
    "DOEFF_WORKER_INSTANCE",
];

extern "C" {
    /// Reads TZ (or the zone file) into the C library once (not every libc crate version exposes it).
    fn tzset();
}

/// The head of the exit-path stage lines (the same words as shim.py's EXIT_STAGE_LINE — the tests of both watchers read this shape): after it
/// come the stage, wall-ms (the epoch milliseconds of the wall clock, to set beside the job log's stamps and the worker's stop timing) and ms
/// (milliseconds since the job was reaped or its deadline passed). Stages: job-ended / deadline-passed, swept (the clean-up of descendants
/// ended), drained (the output lines were read to the end and shipped within the end limit).
const EXIT_STAGE_LINE: &str = "shim: exit stage";

/// Writes one exit-path stage line to stderr, so the tail from the job's end to the watcher's end can be read stage by stage.
fn exit_stage(stage: &str, since: Instant) {
    eprintln!("{EXIT_STAGE_LINE} stage={stage} wall-ms={} ms={}", stamp::now_ns() / 1_000_000, since.elapsed().as_millis());
}

fn named_environ() -> HashMap<String, String> {
    JOB_LOG_ENV_NAMES.iter().filter_map(|name| Some((name.to_string(), std::env::var(name).ok()?))).collect()
}

/// Watches the job until the clean-up and answers its exit code (the output lines are ended by the caller in every case). ended = set to the
/// moment the job was reaped or its deadline passed (the origin of the exit-path stage lines).
fn watched(invocation: &flags::Invocation, lines: &mut OutputLines, ended: &mut Option<Instant>) -> Result<i32, String> {
    let flags = &invocation.flags;
    let adopting = match reap::become_subreaper() {
        Ok(()) => true,
        Err(reason) => {
            eprintln!("shim: 子孫の引き取りを使えないので、process group への合図だけで止めます({reason})");
            false
        }
    };
    let leads_group = sys::leads_group();
    let wake = reap::signal_wakeups(invocation.grace).map_err(|e| format!("shim: 起こしの pipe を作れない: {e}"))?;
    let (job, relay) = match &invocation.job {
        flags::Job::Command(command) => {
            let relay = match &flags.notice_env {
                None => None,
                Some(name) => Some(job::NoticeRelay::open(name).map_err(|e| format!("shim: 知らせの pipe を作れない: {e}"))?),
            };
            (job::spawn(command, relay.as_ref())?, relay)
        }
        // The caller forked the job with TERM blocked and exec'd this watcher with TERM still blocked: a stop that arrived in the exec window is
        // pending and is taken now as the stop deadline (the handler is in place), like warm_watch.py's Adopted.
        flags::Job::Adopted(pid) => {
            reap::unblock_term();
            (*pid, flags.relay_fd.map(job::NoticeRelay::given))
        }
    };
    lines.begin();
    let loss = owner::OwnerLoss::new(leads_group, relay, flags.orphan_seconds);
    owner::watch_stdin(&loss);
    if let Some(path) = &flags.owner_socket {
        owner::listen(path, &loss).map_err(|e| format!("shim: 持ち主の socket を開けない {path}: {e}"))?;
    }
    let code = reap::awaited(job, wake, leads_group)?;
    let since = Instant::now();
    *ended = Some(since);
    exit_stage(if code.is_some() { "job-ended" } else { "deadline-passed" }, since);
    let settled = reap::settled(job, code, adopting, leads_group);
    exit_stage("swept", since);
    settled
}

/// With `--fetch`: places the binary (fetch.rs) and makes it the job's program, its path first and the words after `--` as its arguments.
fn fetched(invocation: &mut flags::Invocation) -> Result<(), fetch::FetchError> {
    let (Some(blob), Some(dir)) = (&invocation.flags.fetch, &invocation.flags.binaries_dir) else { return Ok(()) };
    let path = fetch::placed(std::path::Path::new(dir), blob, &mut registry::HttpRegistry, fetch::LIMITS)?;
    // Older versions are swept before the job starts; an entry that cannot go is told on stderr and the job still starts.
    for (entry, why) in sweep::swept(std::path::Path::new(dir), &path, &mut |entry| std::fs::remove_file(entry)).refused {
        eprintln!("shim: cannot remove the older binary {}: {why}", entry.display());
    }
    if let flags::Job::Command(command) = &mut invocation.job {
        command.insert(0, path.to_string_lossy().into_owned());
    }
    Ok(())
}

fn main() {
    // SAFETY: tzset reads the zone once before any thread stamps a line.
    unsafe { tzset() };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut invocation = match flags::parse(&args) {
        Ok(invocation) => invocation,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    if let Err(message) = fetched(&mut invocation) {
        // Nothing was started: the reason line goes to this process's stderr (the job's log) and the watcher ends with a status the worker reads
        // as "the watcher failed", never as the job's own exit.
        eprintln!("{message}");
        std::process::exit(1);
    }
    let shipping = || Shipping::of(job_log_plan(&named_environ()), SHIP_LIMITS);
    let mut lines = match (invocation.flags.writer_fds, invocation.flags.stamp_lines) {
        (Some(fds), _) => OutputLines::stamped(WriterEnds::given(fds), shipping()),
        (None, true) => match WriterEnds::take_over_output() {
            Ok(ends) => OutputLines::stamped(ends, shipping()),
            Err(message) => {
                eprintln!("shim: {message}");
                std::process::exit(1);
            }
        },
        (None, false) => OutputLines::Raw,
    };
    let mut ended = None;
    let outcome = watched(&invocation, &mut lines, &mut ended);
    if let Err(message) = &outcome {
        eprintln!("{message}");
    }
    lines.end();
    if let Some(since) = ended {
        exit_stage("drained", since);
    }
    if let Some(path) = &invocation.flags.owner_socket {
        let _ = std::fs::remove_file(path);
    }
    let status = match outcome {
        Ok(code) => {
            if let Some(path) = &invocation.flags.exit_path {
                if let Err(error) = sys::replaced_file(path, &code.to_string()) {
                    eprintln!("shim: 終了コードの file を書けない {path}: {error}");
                }
            }
            reap::exit_status(code)
        }
        Err(_) => 1,
    };
    // Leave without running destructors: helper threads (stdin reader, owner socket) are still blocked in reads.
    // SAFETY: _exit ends the process at once.
    unsafe { libc::_exit(status) };
}
