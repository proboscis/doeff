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
