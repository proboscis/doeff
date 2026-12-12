//! A sample of a job that is a Rust binary, which reads the context its worker gave it with types.
//!
//! It shows what the worker's rules ask of such a job. It needs no Python (`cargo build --no-default-features --bin doeff-job-sample`). A job that declares a `binary` is started by `doeff-watch --fetch`, which
//! puts the worker's variables (`DOEFF_WORKER_*`) in the environment; this binary is what a contract test of such a job starts.
//!
//! - It prints one line of JSON on stdout (the context it read) and ends with 0.
//! - A variable that is missing or has the wrong type is never defaulted: the error names every one of them on stderr and the exit code is 2.
//! - `--exit <code>` ends with that code in the end.
//! - `--stay <seconds>` / `--serve` stay running (for that long / until stopped). While it stays it prints one JSON line for each retirement notice it
//!   reads from the notice pipe (`{"notice":"retired"}`), and on SIGTERM it prints `{"stop":"term","after_ms":N}` and ends with 0 within the stop grace.
//! - `--hold-on-retire <seconds>` takes the retirement lease when the notice `retired` comes, keeps it that many seconds (or until it is stopped), releases
//!   it and ends (`{"hold":"claimed"}`, `{"hold":"released"}`). It needs `--stay` or `--serve`.
//!
//! Exit codes: 2 the context cannot be used · 3 the notice pipe or the stop signal cannot be used · 4 the retirement lease was refused or lost · 64 the
//! arguments cannot be used.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use doeff_job::context::WorkerContext;
use doeff_job::lease::{LeaseClient, RetirementHold, DEFAULT_TTL};
use doeff_job::notice::{Notices, Retirement};
use doeff_job::stop::StopSignal;

/// The exit code when the context cannot be used.
const CONTEXT_REFUSED: u8 = 2;
/// The exit code when the notice pipe or the stop signal cannot be used.
const SIGNALS_REFUSED: u8 = 3;
/// The exit code when the retirement lease was refused or lost.
const LEASE_FAILED: u8 = 4;
/// The exit code when the arguments cannot be used.
const ARGUMENTS_REFUSED: u8 = 64;
/// How often the loop looks at the stop signal and the notices.
const TICK: Duration = Duration::from_millis(25);

/// How long the job stays running after it has printed its context.
enum Stay {
    No,
    For(Duration),
    Forever,
}

/// What the command line asked for.
struct Options {
    exit: u8,
    stay: Stay,
    hold_on_retire: Option<Duration>,
}

/// The number of seconds a flag was given, as a duration (a finite number that is not negative).
fn seconds(flag: &str, text: &str) -> Result<Duration, String> {
    text.parse::<f64>()
        .ok()
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
        .ok_or_else(|| format!("{flag} {text:?} is not a number of seconds"))
}

/// The command line read into [`Options`], refusing with the reason a flag that is unknown, lacks its value or is out of range.
fn options(args: &[String]) -> Result<Options, String> {
    let mut options = Options { exit: 0, stay: Stay::No, hold_on_retire: None };
    let mut rest = args.iter();
    while let Some(flag) = rest.next() {
        let mut value = |what: &str| rest.next().ok_or_else(|| format!("{flag} needs {what}"));
        match flag.as_str() {
            "--exit" => {
                let text = value("an exit code")?;
                options.exit = text.parse().map_err(|_| format!("--exit {text:?} is not an exit code (0..255)"))?;
            }
            "--stay" => options.stay = Stay::For(seconds("--stay", value("seconds")?)?),
            "--serve" => options.stay = Stay::Forever,
            "--hold-on-retire" => options.hold_on_retire = Some(seconds("--hold-on-retire", value("seconds")?)?),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    if options.hold_on_retire.is_some() && matches!(options.stay, Stay::No) {
        return Err("--hold-on-retire needs --stay or --serve".to_string());
    }
    Ok(options)
}

/// The text as a JSON string.
fn json_text(text: &str) -> String {
    serde_json::Value::String(text.to_string()).to_string()
}

/// The text as a JSON string, or `null` when there is none.
fn optional(text: Option<&str>) -> String {
    text.map_or_else(|| "null".to_string(), json_text)
}

/// The one line of JSON that shows the context.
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

/// The loop a job runs while it stays, until TERM, its own time or the end of its hold. It reads the notices and takes the lease when it is asked to.
fn stay(options: &Options, context: &WorkerContext, stop: &StopSignal, notices: &Notices) -> ExitCode {
    let until = match options.stay {
        Stay::For(time) => Some(Instant::now() + time),
        Stay::Forever | Stay::No => None,
    };
    // The hold and when it ends.
    let mut hold: Option<(RetirementHold, Instant)> = None;
    loop {
        if stop.is_set() {
            let after_ms = stop.since_signal().map_or(0, |since| since.as_millis());
            println!("{}", serde_json::json!({"stop": "term", "after_ms": after_ms}));
            drop(hold); // a hold that is dropped is released
            return ExitCode::from(0);
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            return ExitCode::from(options.exit);
        }
        if let Some((held, ends)) = hold.take() {
            if !held.is_held() {
                eprintln!("doeff-job-sample: the retirement lease was lost");
                return ExitCode::from(LEASE_FAILED);
            }
            if Instant::now() >= ends {
                return match held.release() {
                    Ok(()) => {
                        println!("{}", serde_json::json!({"hold": "released"}));
                        ExitCode::from(options.exit)
                    }
                    Err(error) => {
                        eprintln!("doeff-job-sample: {error}");
                        ExitCode::from(LEASE_FAILED)
                    }
                };
            }
            hold = Some((held, ends));
        }
        match notices.recv_timeout(TICK) {
            None => {}
            Some(Err(error)) => {
                eprintln!("doeff-job-sample: {error}");
                return ExitCode::from(SIGNALS_REFUSED);
            }
            Some(Ok(notice)) => {
                println!("{}", serde_json::json!({"notice": notice.word()}));
                if let (Retirement::Retired, Some(keep), None) = (notice, options.hold_on_retire, &hold) {
                    let taken = LeaseClient::new(&context.coordinator)
                        .and_then(|client| RetirementHold::acquire(client, &context.job, &context.instance, DEFAULT_TTL));
                    match taken {
                        Ok(held) => {
                            println!("{}", serde_json::json!({"hold": "claimed"}));
                            hold = Some((held, Instant::now() + keep));
                        }
                        Err(error) => {
                            eprintln!("doeff-job-sample: {error}");
                            return ExitCode::from(LEASE_FAILED);
                        }
                    }
                }
            }
        }
    }
}

/// The sample's whole run, from its arguments to its exit code.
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
    if matches!(options.stay, Stay::No) {
        println!("{}", line(&context));
        return ExitCode::from(options.exit);
    }
    // The stop signal is handled before the first line is printed: a caller that waits for the line may send TERM at once.
    let stop = match StopSignal::install() {
        Ok(stop) => stop,
        Err(error) => {
            eprintln!("doeff-job-sample: {error}");
            return ExitCode::from(SIGNALS_REFUSED);
        }
    };
    let notices = match Notices::from_process() {
        Ok(notices) => notices,
        Err(error) => {
            eprintln!("doeff-job-sample: {error}");
            return ExitCode::from(SIGNALS_REFUSED);
        }
    };
    println!("{}", line(&context));
    stay(&options, &context, &stop, &notices)
}
