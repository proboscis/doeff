//! The end of the output through the real binary: when the log collector does not answer or refuses the connection, shipping stops by its end
//! limit instead of waiting for the collector, and the watcher writes one line with the limit and the lines left unsent to the job's log file
//! (never a silent wait).

use std::io::Read;
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const WATCH: &str = env!("CARGO_BIN_EXE_doeff-watch");
const CUT: &str = "line_stamp: shipping cut at the end limit of 500 ms -- ";

/// Runs `echo one; echo two` under the watcher with --stamp-lines, shipping to the collector on `port`, and answers the job's log file and how
/// long the watcher took.
fn watched_with_collector(port: u16, name: &str) -> (String, Duration) {
    let path = std::env::temp_dir().join(format!("doeff-watch-{name}-{}", std::process::id()));
    let log = std::fs::File::create(&path).unwrap();
    let started = Instant::now();
    let mut child = Command::new(WATCH)
        .args(["5", "--stamp-lines", "--", "sh", "-c", "echo one; echo two"])
        .env("DOEFF_JOB_LOG_OTLP", format!("http://127.0.0.1:{port}"))
        .env("DOEFF_WORKER_NAME", "w")
        .env("DOEFF_WORKER_JOB", "j")
        .env("DOEFF_WORKER_ATTEMPT", "1")
        .env("DOEFF_WORKER_INSTANCE", "i")
        .stdin(Stdio::piped())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let _owner = child.stdin.take();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    let took = started.elapsed();
    let mut text = String::new();
    std::fs::File::open(&path).unwrap().read_to_string(&mut text).unwrap();
    let _ = std::fs::remove_file(&path);
    (text, took)
}

/// The lines-left-unsent count of the one cut line in the log (asserting there is exactly one).
fn unsent_of_the_cut(text: &str) -> usize {
    let cut: Vec<&str> = text.lines().filter_map(|line| line.split_once(CUT).map(|(_, rest)| rest)).collect();
    assert_eq!(cut.len(), 1, "{text}");
    cut[0].split_whitespace().next().unwrap().parse().unwrap()
}

#[test]
fn shipping_to_a_collector_that_never_answers_is_cut_at_the_end_limit_and_says_so() {
    // The kernel completes the connection into the backlog, the request is written, and no answer ever comes.
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let (text, took) = watched_with_collector(silent.local_addr().unwrap().port(), "ship-silent");
    // The post would wait 5 s for an answer; the end limit (0.5 s) is what bounds the watcher's end.
    assert!(took < Duration::from_secs(4), "{took:?}\n{text}");
    assert!(unsent_of_the_cut(&text) >= 2, "{text}");
    assert!(text.contains("one") && text.contains("two"), "{text}");
    drop(silent);
}

#[test]
fn shipping_to_a_collector_that_refuses_the_connection_says_what_it_left_unsent() {
    // A port nobody listens on: the post at the end fails at once, before the end limit, and the lines it carried are still told as unsent.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (text, took) = watched_with_collector(port, "ship-refused");
    assert!(took < Duration::from_secs(4), "{took:?}\n{text}");
    assert!(unsent_of_the_cut(&text) >= 2, "{text}");
}
