//! A sample of a job that is a Rust binary: it reads the context its worker gave it, with types, and says what it read.
//!
//! It needs no Python (`cargo build --no-default-features --bin doeff-job-sample`). A job that declares a `binary` is started by `doeff-watch --fetch`, which
//! puts the worker's variables (`DOEFF_WORKER_*`) in the environment; this binary is what a contract test of such a job starts.
//!
//! - It prints one line of JSON on stdout (the context it read) and ends with 0.
//! - A variable that is missing or has the wrong type is never defaulted: the error names every one of them on stderr and the exit code is 2.
//! - `--exit <code>` ends with that code after reading the context; `--stay <seconds>` waits that long first (the job stays running).
//!
//! It does not handle SIGTERM and does not read the retirement notice (the notice's fd is a later card).

use std::process::ExitCode;
use std::time::Duration;

use doeff_job::context::WorkerContext;

/// The exit code when the context cannot be used.
const CONTEXT_REFUSED: u8 = 2;
/// The exit code when the arguments cannot be used.
const ARGUMENTS_REFUSED: u8 = 64;

struct Options {
    exit: u8,
    stay: Duration,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options { exit: 0, stay: Duration::ZERO };
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let mut value = |what: &str| rest.next().ok_or_else(|| format!("{flag} needs {what}"));
        match flag.as_str() {
            "--exit" => {
                let text = value("an exit code")?;
                options.exit = text.parse().map_err(|_| format!("--exit {text:?} is not an exit code (0..255)"))?;
            }
            "--stay" => {
                let text = value("seconds")?;
                options.stay = text
                    .parse::<f64>()
                    .ok()
                    .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                    .map(Duration::from_secs_f64)
                    .ok_or_else(|| format!("--stay {text:?} is not a number of seconds"))?;
            }
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(options)
}

fn json_text(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

fn optional(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_string(), json_text)
}

fn line(context: &WorkerContext) -> String {
    let number = |value: Option<i64>| value.map_or_else(|| "null".to_string(), |n| n.to_string());
    let (env, env_key) = match &context.runtime_env {
        Some(env) => (Some(env.declaration.as_str()), env.key.as_deref()),
        None => (None, None),
    };
    format!(
        "{{\"coordinator\":{},\"worker\":{},\"job\":{},\"revision\":{},\"attempt\":{},\"instance\":{},\"spec_hash\":{},\"placement\":{},\"worker_pid\":{},\"program\":{},\"runtime_env\":{},\"runtime_env_key\":{},\"task_memory_mib\":{}}}",
        json_text(&context.coordinator),
        json_text(&context.worker),
        json_text(&context.job),
        json_text(&context.revision),
        context.attempt,
        json_text(&context.instance),
        json_text(&context.spec_hash),
        number(context.placement),
        context.worker_pid,
        optional(context.program.as_deref()),
        optional(env),
        optional(env_key),
        number(context.task_memory_mib),
    )
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match options(&args) {
        Ok(options) => options,
        Err(refusal) => {
            eprintln!("doeff-job-sample: {refusal}");
            return ExitCode::from(ARGUMENTS_REFUSED);
        }
    };
    let context = match WorkerContext::from_process() {
        Ok(context) => context,
        Err(error) => {
            eprintln!("doeff-job-sample: {error}");
            return ExitCode::from(CONTEXT_REFUSED);
        }
    };
    println!("{}", line(&context));
    if !options.stay.is_zero() {
        std::thread::sleep(options.stay);
    }
    ExitCode::from(options.exit)
}
