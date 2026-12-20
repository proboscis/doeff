//! The exit-path stage lines through the real binary: a job that ends by itself names job-ended, swept and drained in that order with
//! milliseconds that do not decrease, and a job that ignores TERM past its grace names deadline-passed first (the same contract as shim.py).

use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};

const WATCH: &str = env!("CARGO_BIN_EXE_doeff-watch");
const HEAD: &str = "shim: exit stage stage=";

/// Reads (stage, ms) from the watcher's stderr.
fn stages(stderr: &str) -> Vec<(String, u64)> {
    stderr
        .lines()
        .filter_map(|line| line.strip_prefix(HEAD))
        .map(|rest| {
            let words: Vec<&str> = rest.split_whitespace().collect();
            assert!(words[1].starts_with("wall-ms="), "{rest}");
            (words[0].to_string(), words[2].trim_start_matches("ms=").parse().unwrap())
        })
        .collect()
}

#[test]
fn a_job_that_ends_by_itself_names_three_stages_in_order() {
    // The worker's pipe stays open (its end of file would be the owner vanishing — a different path).
    let mut child = Command::new(WATCH).args(["5", "--", "true"]).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let _owner = child.stdin.take();
    let mut stderr = String::new();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0), "{stderr}");
    let seen = stages(&stderr);
    assert_eq!(seen.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["job-ended", "swept", "drained"], "{stderr}");
    assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1), "{stderr}");
}

#[test]
fn a_job_past_its_deadline_names_the_deadline() {
    let mut child = Command::new(WATCH)
        .args(["0.3", "--", "sh", "-c", "trap '' TERM; echo ignoring >&2; sleep 30"])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _owner = child.stdin.take();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    stderr.read_line(&mut first).unwrap();
    assert_eq!(first.trim(), "ignoring");
    // SAFETY: kill sends TERM to the watcher, which carries it to the job as the stop signal.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).unwrap();
    child.wait().unwrap();
    let seen = stages(&rest);
    assert_eq!(seen.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["deadline-passed", "swept", "drained"], "{rest}");
}
