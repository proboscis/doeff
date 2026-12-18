//! One span around a whole call of the gate: it goes to stderr as one JSON line with the trace id, its parent is the environment's `TRACEPARENT`, and stdout keeps the
//! answer of the call alone.

use std::process::{Command, Output};

use serde_json::Value;

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT_SPAN: &str = "00f067aa0ba902b7";

fn gate(args: &[&str], traceparent: Option<&str>, dir: &std::path::Path) -> Output {
    let mut call = Command::new(env!("CARGO_BIN_EXE_doeff-design-gate"));
    call.args(args).current_dir(dir).env_remove("TRACEPARENT");
    if let Some(value) = traceparent {
        call.env("TRACEPARENT", value);
    }
    call.output().unwrap()
}

/// The spans on stderr: the lines that are JSON with an `otel_span` key.
fn spans_of(output: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|line| line.get("otel_span").cloned())
        .collect()
}

fn repo_with_a_module() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("a.py"), "def f():\n    return 1\n").unwrap();
    dir
}

#[test]
fn a_call_writes_one_span_to_stderr_with_the_subcommand_and_the_parent_trace_and_stdout_is_the_answer_alone() {
    let dir = repo_with_a_module();
    let traceparent = format!("00-{}-{}-01", TRACE, PARENT_SPAN);
    let output = gate(&["cohesion", "--files", "a.py"], Some(&traceparent), dir.path());
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("stdout is not one JSON value ({}): {}", error, String::from_utf8_lossy(&output.stdout)));
    assert!(answer.get("modules").is_some(), "{}", answer);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("otel_span"), "the span is not on stdout");
    let spans = spans_of(&output);
    assert_eq!(spans.len(), 1, "{}", String::from_utf8_lossy(&output.stderr));
    let span = &spans[0];
    assert_eq!(span["trace_id"], TRACE);
    assert_eq!(span["parent_span_id"], PARENT_SPAN);
    assert_eq!(span["name"], "doeff-design-gate cohesion");
    assert_eq!(span["attributes"]["cli.subcommand"], "cohesion");
    assert_eq!(span["span_id"].as_str().map(str::len), Some(16));
    assert!(span["end_unix_nano"].as_u64() >= span["start_unix_nano"].as_u64());
}

#[test]
fn a_call_without_a_traceparent_starts_a_new_trace() {
    let dir = repo_with_a_module();
    let first = spans_of(&gate(&["cohesion", "--files", "a.py"], None, dir.path()));
    let second = spans_of(&gate(&["cohesion", "--files", "a.py"], None, dir.path()));
    assert_eq!((first.len(), second.len()), (1, 1));
    let trace = first[0]["trace_id"].as_str().unwrap();
    assert_eq!(trace.len(), 32);
    assert!(trace.bytes().any(|byte| byte != b'0'), "a valid trace id");
    assert_eq!(first[0]["parent_span_id"], Value::Null);
    assert_ne!(first[0]["trace_id"], second[0]["trace_id"], "each call is its own trace");
}

#[test]
fn a_call_that_names_no_subcommand_is_the_gate_and_a_refused_call_still_writes_its_span() {
    let dir = repo_with_a_module();
    let output = gate(&[], None, dir.path());
    assert_eq!(output.status.code(), Some(2), "no --base cannot be judged");
    let spans = spans_of(&output);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["name"], "doeff-design-gate gate");
    assert!(output.stdout.is_empty(), "{}", String::from_utf8_lossy(&output.stdout));
}
