//! The sample binary reads the context a worker gives a job that is a Rust binary, and ends with a named error when the context cannot be used.

use std::process::{Command, Output};

use doeff_job::context::{var, RuntimeEnvContext, WorkerContext};

fn context() -> WorkerContext {
    WorkerContext {
        coordinator: "http://coordinator:8080".to_string(),
        worker: "w-1".to_string(),
        job: "toolset-sync".to_string(),
        revision: "rev1".to_string(),
        attempt: 3,
        instance: "3-0123456789ab".to_string(),
        spec_hash: "94f50811d9bce4fd".to_string(),
        placement: Some(2),
        worker_pid: 42,
        program: None,
        runtime_env: None,
        task_memory_mib: None,
    }
}

/// Runs the sample with exactly these variables (the process's own `DOEFF_*` never leak in).
fn run(vars: &std::collections::BTreeMap<String, String>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-job-sample"));
    command.args(args).env_clear().envs(vars);
    command.output().expect("the sample binary starts")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

#[test]
fn it_prints_the_context_it_read_as_one_json_line() {
    let output = run(&context().to_environ(), &[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let text = stdout(&output);
    assert_eq!(text.lines().count(), 1, "{text}");
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["coordinator"], "http://coordinator:8080");
    assert_eq!((json["worker"].as_str(), json["job"].as_str()), (Some("w-1"), Some("toolset-sync")));
    assert_eq!((json["attempt"].as_u64(), json["placement"].as_i64(), json["worker_pid"].as_u64()), (Some(3), Some(2), Some(42)));
    assert!(json["program"].is_null() && json["runtime_env"].is_null() && json["task_memory_mib"].is_null());
}

#[test]
fn it_reads_the_optional_variables_when_the_worker_gave_them() {
    let full = WorkerContext {
        placement: None,
        program: Some("/state/programs/ab/cd.json".to_string()),
        runtime_env: Some(RuntimeEnvContext { declaration: "{\"k\":1}".to_string(), key: Some("k1".to_string()) }),
        task_memory_mib: Some(512),
        ..context()
    };
    let output = run(&full.to_environ(), &[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(json["placement"].is_null());
    assert_eq!(json["program"], "/state/programs/ab/cd.json");
    assert_eq!((json["runtime_env"].as_str(), json["runtime_env_key"].as_str()), (Some("{\"k\":1}"), Some("k1")));
    assert_eq!(json["task_memory_mib"], 512);
}

#[test]
fn a_missing_variable_ends_with_code_2_and_its_name_and_prints_nothing() {
    let mut vars = context().to_environ();
    vars.remove(var::JOB);
    vars.remove(var::COORDINATOR);
    let output = run(&vars, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let message = stderr(&output);
    assert!(message.contains(var::JOB) && message.contains(var::COORDINATOR), "{message}");
}

#[test]
fn a_variable_of_the_wrong_type_ends_with_code_2_and_its_name_and_value() {
    let mut vars = context().to_environ();
    vars.insert(var::ATTEMPT.to_string(), "three".to_string());
    let output = run(&vars, &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    let message = stderr(&output);
    assert!(message.contains(var::ATTEMPT) && message.contains("three"), "{message}");
}

#[test]
fn an_empty_environment_is_refused_not_defaulted() {
    let output = run(&Default::default(), &[]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(stdout(&output), "");
    for name in [
        var::COORDINATOR,
        var::NAME,
        var::JOB,
        var::REVISION,
        var::ATTEMPT,
        var::INSTANCE,
        var::SPEC_HASH,
        var::PLACEMENT,
        var::PID,
    ] {
        assert!(stderr(&output).contains(name), "{name}");
    }
}

#[test]
fn exit_ends_with_the_code_after_the_context_was_read() {
    let output = run(&context().to_environ(), &["--exit", "7"]);
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(stdout(&output).lines().count(), 1);
    // the code is checked after the context: a bad context still ends with 2
    assert_eq!(run(&Default::default(), &["--exit", "7"]).status.code(), Some(2));
}

#[test]
fn stay_waits_then_ends() {
    let started = std::time::Instant::now();
    let output = run(&context().to_environ(), &["--stay", "0.2"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(started.elapsed() >= std::time::Duration::from_millis(200));
}

#[test]
fn an_argument_that_cannot_be_used_ends_with_code_64() {
    for args in [vec!["--exit"], vec!["--exit", "300"], vec!["--stay", "soon"], vec!["--stay", "-1"], vec!["--nope"]] {
        let output = run(&context().to_environ(), &args);
        assert_eq!(output.status.code(), Some(64), "{args:?}: {}", stderr(&output));
        assert_eq!(stdout(&output), "", "{args:?}");
    }
}

// ---- a job that stays: the notice pipe, the retirement lease and the stop signal ----

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::fd::FromRawFd;
use std::process::{Child, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use doeff_job::stop::STOP_GRACE;

/// A running sample whose stdout is read line by line.
struct Running {
    child: Child,
    lines: BufReader<std::process::ChildStdout>,
}

fn start(vars: &std::collections::BTreeMap<String, String>, args: &[&str]) -> Running {
    let mut command = Command::new(env!("CARGO_BIN_EXE_doeff-job-sample"));
    command.args(args).env_clear().envs(vars).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("the sample binary starts");
    let lines = BufReader::new(child.stdout.take().unwrap());
    Running { child, lines }
}

impl Running {
    fn line(&mut self) -> serde_json::Value {
        let mut text = String::new();
        let count = self.lines.read_line(&mut text).unwrap();
        assert!(count > 0, "the sample ended before printing a line");
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{text:?}: {error}"))
    }

    fn term(&self) {
        // SAFETY: sending a signal to the child this test started.
        assert_eq!(unsafe { libc::kill(i32::try_from(self.child.id()).unwrap(), libc::SIGTERM) }, 0);
    }

    /// Ends the sample's wait and says how long it took to end and with what code; the rest of its stdout and its stderr.
    fn ended(mut self) -> (Option<i32>, Duration, String, String) {
        let started = Instant::now();
        let status = self.child.wait().unwrap();
        let took = started.elapsed();
        let (mut out, mut err) = (String::new(), String::new());
        self.lines.read_to_string(&mut out).unwrap();
        self.child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
        (status.code(), took, out, err)
    }
}

/// A pipe like the one the watcher makes: (read fd, write end, the read end's `<fd>:<inode>`). The read end is inherited by the sample (no CLOEXEC).
fn notice_pipe() -> (i32, std::fs::File, String) {
    let mut fds = [0; 2];
    // SAFETY: `fds` has room for the two fds pipe fills.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: plain data that fstat fills.
    let mut seen: libc::stat = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::fstat(fds[0], &mut seen) }, 0);
    // SAFETY: the write end is owned by this test.
    let writer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
    (fds[0], writer, format!("{}:{}", fds[0], seen.st_ino))
}

fn with_notice(value: &str) -> std::collections::BTreeMap<String, String> {
    let mut vars = context().to_environ();
    vars.insert(var::NOTICE_FD.to_string(), value.to_string());
    vars
}

#[test]
fn a_term_ends_a_job_that_stays_within_the_stop_grace() {
    let mut running = start(&context().to_environ(), &["--serve"]);
    assert_eq!(running.line()["job"], "toolset-sync");
    running.term();
    let (code, took, out, err) = running.ended();
    assert_eq!(code, Some(0), "{err}");
    assert!(took < STOP_GRACE, "{took:?}");
    let stop: serde_json::Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(stop["stop"], "term");
    assert!(stop["after_ms"].as_u64().unwrap() < STOP_GRACE.as_millis() as u64);
}

#[test]
fn a_term_that_comes_at_once_is_still_a_stop_not_a_kill() {
    // the first line is printed after the handler is installed: a caller that waits for it may send TERM the moment it appears
    for _ in 0..5 {
        let mut running = start(&context().to_environ(), &["--stay", "30"]);
        running.line();
        running.term();
        assert_eq!(running.ended().0, Some(0));
    }
}

#[test]
fn a_stay_that_is_not_stopped_ends_by_itself_with_its_exit_code() {
    let mut running = start(&context().to_environ(), &["--stay", "0.2", "--exit", "5"]);
    running.line();
    let (code, _took, out, _err) = running.ended();
    assert_eq!(code, Some(5));
    assert_eq!(out, "");
}

#[test]
fn the_notices_of_its_own_pipe_are_read_in_order_and_the_stay_goes_on() {
    let (_fd, mut writer, given) = notice_pipe();
    let mut running = start(&with_notice(&given), &["--serve"]);
    running.line();
    writer.write_all(b"retired\n").unwrap();
    assert_eq!(running.line(), serde_json::json!({"notice": "retired"}));
    writer.write_all(b"handoff-abandoned\n").unwrap();
    assert_eq!(running.line(), serde_json::json!({"notice": "handoff-abandoned"}));
    writer.write_all(b"retired\n").unwrap();
    assert_eq!(running.line(), serde_json::json!({"notice": "retired"}));
    running.term();
    assert_eq!(running.ended().0, Some(0));
}

#[test]
fn a_pipe_that_is_not_the_one_the_worker_named_is_not_read() {
    let (fd, mut writer, given) = notice_pipe();
    let wrong_inode = format!("{fd}:{}", given.split(':').nth(1).unwrap().parse::<u64>().unwrap() + 1);
    let mut running = start(&with_notice(&wrong_inode), &["--serve"]);
    running.line();
    writer.write_all(b"retired\n").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    running.term();
    let (code, _took, out, err) = running.ended();
    assert_eq!(code, Some(0), "{err}");
    assert!(!out.contains("notice"), "{out}");
}

#[test]
fn a_notice_variable_that_cannot_be_read_ends_with_code_3_and_its_name() {
    let output = run(&with_notice("seven"), &["--serve"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(stdout(&output), "");
    assert!(stderr(&output).contains(var::NOTICE_FD) && stderr(&output).contains("seven"), "{}", stderr(&output));
}

#[test]
fn a_word_that_is_not_a_notice_ends_with_code_3_and_the_word() {
    let (_fd, mut writer, given) = notice_pipe();
    let mut running = start(&with_notice(&given), &["--serve"]);
    running.line();
    writer.write_all(b"spec-changed\n").unwrap();
    let (code, _took, _out, err) = running.ended();
    assert_eq!(code, Some(3));
    assert!(err.contains("spec-changed"), "{err}");
}

/// A coordinator that answers every lease request with ok and reports each request body.
fn coordinator() -> (String, Receiver<serde_json::Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            body["request"] = request_line.trim().into();
            let _ = sender.send(body);
            let answer = r#"{"ok":true,"reason":null,"ttlMs":15000,"dropped":0}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        }
    });
    (url, receiver)
}

#[test]
fn a_retired_job_takes_the_retirement_lease_keeps_it_and_releases_it() {
    let (url, requests) = coordinator();
    let (_fd, mut writer, given) = notice_pipe();
    let mut vars = with_notice(&given);
    vars.insert(var::COORDINATOR.to_string(), url);
    let mut running = start(&vars, &["--serve", "--hold-on-retire", "0.3"]);
    running.line();
    writer.write_all(b"retired\n").unwrap();
    assert_eq!(running.line(), serde_json::json!({"notice": "retired"}));
    assert_eq!(running.line(), serde_json::json!({"hold": "claimed"}));
    assert_eq!(running.line(), serde_json::json!({"hold": "released"}));
    let (code, _took, _out, err) = running.ended();
    assert_eq!(code, Some(0), "{err}");
    let seen: Vec<serde_json::Value> = requests.try_iter().collect();
    let ops: Vec<&str> = seen.iter().map(|body| body["op"].as_str().unwrap()).collect();
    assert_eq!((ops.first(), ops.last()), (Some(&"claim"), Some(&"release")), "{ops:?}");
    for body in &seen {
        assert_eq!(body["request"], "POST /leases/retirement-hold HTTP/1.1");
        assert_eq!(body["token"], "toolset-sync/3-0123456789ab/1");
        assert_eq!(body["permits"], 1024);
    }
}

#[test]
fn a_term_while_the_lease_is_held_releases_it_before_the_job_ends() {
    let (url, requests) = coordinator();
    let (_fd, mut writer, given) = notice_pipe();
    let mut vars = with_notice(&given);
    vars.insert(var::COORDINATOR.to_string(), url);
    let mut running = start(&vars, &["--serve", "--hold-on-retire", "60"]);
    running.line();
    writer.write_all(b"retired\n").unwrap();
    running.line();
    assert_eq!(running.line(), serde_json::json!({"hold": "claimed"}));
    running.term();
    let (code, took, out, err) = running.ended();
    assert_eq!(code, Some(0), "{err}");
    assert!(took < STOP_GRACE, "{took:?}");
    assert!(out.contains("\"stop\""), "{out}");
    let ops: Vec<String> = requests.try_iter().map(|body| body["op"].as_str().unwrap().to_string()).collect();
    assert_eq!(ops.last().map(String::as_str), Some("release"), "{ops:?}");
}

#[test]
fn a_refused_retirement_lease_ends_with_code_4_and_the_reason() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let answer = r#"{"ok":false,"reason":"no room","ttlMs":15000,"dropped":0}"#;
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        }
    });
    let (_fd, mut writer, given) = notice_pipe();
    let mut vars = with_notice(&given);
    vars.insert(var::COORDINATOR.to_string(), url);
    let mut running = start(&vars, &["--serve", "--hold-on-retire", "5"]);
    running.line();
    writer.write_all(b"retired\n").unwrap();
    let (code, _took, _out, err) = running.ended();
    assert_eq!(code, Some(4));
    assert!(err.contains("no room"), "{err}");
}

#[test]
fn hold_on_retire_without_a_stay_is_an_argument_the_sample_refuses() {
    let output = run(&context().to_environ(), &["--hold-on-retire", "1"]);
    assert_eq!(output.status.code(), Some(64));
}
