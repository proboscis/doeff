//! The decision of which jobs the worker probes at their entry before it starts them.
//!
//! The same module holds the reasons the probe refuses a probed job without running it.
//! The entry probe (`ProbeEntry`) asks "can the worker's environment import this tree's entry module?". Only a service job of the Program form has such a
//! module: its `args` start with `service` and it runs `job_entry`. A job that declares a Rust executable (`binary`) has no entry module, so there is
//! nothing to import and it is never probed — even when its `args` happen to start with `service`. A `once` job (a task) and a bare entry are not probed.
//!
//! The decisions are here (not in the worker's Hy) so the worker only asks and carries the answer out (rule rust-port-moves-the-blocker-to-rust).

use pyo3::prelude::*;

use crate::job_spec::JobSpec;

/// The arguments that make a probed job's entry run only its probe (the `probe` subcommand of `job_entry`).
pub const PROBE_ARGS: [&str; 1] = ["probe"];

/// The arguments of the old service form (before 2026-09-27: a factory reference, a handler-set import path and a config). A current service job
/// carries the key of its packed Program instead.
const OLD_SERVICE_FLAGS: [&str; 3] = ["--factory", "--env", "--config"];

/// Whether a job with these parts gets the entry probe: a service entry (`args[0] == "service"`) that is not a task and declares no executable.
#[must_use]
pub fn probed_of(once: bool, declares_binary: bool, args: &[String]) -> bool {
    !once && !declares_binary && args.first().is_some_and(|first| first == "service")
}

/// The reason a job that carries the old service form is refused (`None` when it carries none of its flags). An old coordinator's reply carries that form,
/// which an import-only probe would pass and the child's argument parser would then reject over and over.
fn old_form_refusal_of(args: &[String]) -> Option<String> {
    let old: Vec<&str> = OLD_SERVICE_FLAGS.iter().copied().filter(|flag| args.iter().any(|arg| arg == flag)).collect();
    (!old.is_empty()).then(|| format!("旧い service の spec の引数 {} は受け付けない — Program の job(service --identity と詰めた Program)で宣言し直す", old.join("・")))
}

/// The reason a service job with no packed Program key is refused (`None` when the key is there).
fn missing_program_refusal_of(program: &str) -> Option<String> {
    program.is_empty().then(|| "service の spec に詰めた Program の置き場のキー(program)が無い — Program の job で宣言し直す".to_string())
}

/// Why a probed job is refused before the probe runs (`None` when it is let through). The caller asks only about a job it probes: a binary row or a task is
/// outside the probe and is never refused by it. An empty `program` is a missing key.
#[must_use]
pub fn probe_refusal_of(args: &[String], program: &str) -> Option<String> {
    old_form_refusal_of(args).or_else(|| missing_program_refusal_of(program))
}

/// Why a job with these parts is refused by the probe stage (`None` when it is not probed or is let through).
#[must_use]
pub fn row_refusal_of(once: bool, declares_binary: bool, args: &[String], program: &str) -> Option<String> {
    probed_of(once, declares_binary, args).then(|| probe_refusal_of(args, program)).flatten()
}

/// [`probed_of`] for a [`JobSpec`].
#[pyfunction]
#[must_use]
pub fn probed_job(spec: &JobSpec) -> bool {
    probed_of(spec.once, spec.binary.is_some(), &spec.args)
}

/// [`row_refusal_of`] for a [`JobSpec`].
#[pyfunction]
#[must_use]
pub fn probe_refusal(spec: &JobSpec) -> Option<String> {
    row_refusal_of(spec.once, spec.binary.is_some(), &spec.args, spec.program.as_deref().unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::{probe_refusal_of, probed_of, row_refusal_of, PROBE_ARGS};

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_string()).collect()
    }

    #[test]
    fn a_binary_row_is_not_probed_even_when_its_args_start_with_service() {
        assert!(!probed_of(false, true, &args(&["service", "--serve"])));
    }

    #[test]
    fn a_service_row_without_a_binary_is_probed() {
        assert!(probed_of(false, false, &args(&["service", "--identity", "x"])));
        assert!(!probed_of(false, false, &args(&["serve"])), "only a first argument of exactly `service` is a service entry");
    }

    #[test]
    fn a_once_row_is_not_probed() {
        assert!(!probed_of(true, false, &args(&["service", "--identity", "x"])));
    }

    #[test]
    fn a_row_with_no_args_is_not_probed() {
        assert!(!probed_of(false, false, &[]));
        assert!(!probed_of(false, true, &[]));
    }

    #[test]
    fn the_probe_refuses_the_old_service_form_and_names_every_old_flag_it_carries() {
        let old = args(&["service", "--factory", "m.f:program", "--env", "m.e:handlers", "--config", "{}"]);
        let reason = probe_refusal_of(&old, "p").unwrap();
        assert!(reason.contains("--factory・--env・--config"), "{reason}");
    }

    #[test]
    fn the_probe_refuses_a_service_row_with_no_program_key() {
        let service = args(&["service", "--identity", "x"]);
        assert!(probe_refusal_of(&service, "").unwrap().contains("置き場のキー"));
    }

    #[test]
    fn the_probe_lets_a_current_service_row_through() {
        assert_eq!(probe_refusal_of(&args(&["service", "--identity", "x"]), "abc"), None);
    }

    #[test]
    fn a_row_that_is_not_probed_is_never_refused_by_the_probe() {
        let old = args(&["service", "--factory", "m.f:program"]);
        assert_eq!(row_refusal_of(false, true, &old, ""), None, "a binary row is outside the probe");
        assert_eq!(row_refusal_of(true, false, &old, ""), None, "a task is outside the probe");
        assert!(row_refusal_of(false, false, &old, "").is_some());
    }

    #[test]
    fn the_probe_arguments_are_the_probe_subcommand() {
        assert_eq!(PROBE_ARGS, ["probe"]);
    }
}
