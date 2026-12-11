//! The context a worker hands to the process it starts (`DOEFF_WORKER_*` and `DOEFF_RUNTIME_ENV*`), read with types.
//!
//! A job that is a Rust binary has no Python host to ask, so it reads the variables itself. The names and the spelling of the values live here once: the
//! worker's launch decisions (`launch.rs`) write the variables through [`job_vars`], and a binary reads them through [`WorkerContext::from_lookup`], so the two
//! cannot drift apart. A variable that is missing or does not have the type it should have is never replaced by a default: the error names every such
//! variable at once ([`ContextError`]) and the caller ends.
//!
//! This module needs no Python: the sample binary (`src/bin/sample.rs`) is built with `--no-default-features`.

use std::collections::BTreeMap;
use std::fmt;

/// The names of the variables. `COORDINATOR` and `NAME` go to every child of a worker; the others are set per started process.
pub mod var {
    /// The coordinator's URL.
    pub const COORDINATOR: &str = "DOEFF_WORKER_COORDINATOR";
    /// The worker's name.
    pub const NAME: &str = "DOEFF_WORKER_NAME";
    /// The job's name.
    pub const JOB: &str = "DOEFF_WORKER_JOB";
    /// The job's revision (the version of its declaration).
    pub const REVISION: &str = "DOEFF_WORKER_REVISION";
    /// The attempt's number (decimal).
    pub const ATTEMPT: &str = "DOEFF_WORKER_ATTEMPT";
    /// The generation of the process: `<attempt>-<12 hex digits>`.
    pub const INSTANCE: &str = "DOEFF_WORKER_INSTANCE";
    /// The fingerprint of the declaration the process was started from.
    pub const SPEC_HASH: &str = "DOEFF_WORKER_SPEC_HASH";
    /// Where the job was placed (decimal; the empty text = not placed).
    pub const PLACEMENT: &str = "DOEFF_WORKER_PLACEMENT";
    /// The worker's process id (decimal).
    pub const PID: &str = "DOEFF_WORKER_PID";
    /// The packed Program's file (only a job that runs a Program).
    pub const PROGRAM: &str = "DOEFF_WORKER_PROGRAM";
    /// The declaration of the runtime environment (JSON text; only an environment-root job).
    pub const RUNTIME_ENV: &str = "DOEFF_RUNTIME_ENV";
    /// The key of the runtime environment (the empty text = none).
    pub const RUNTIME_ENV_KEY: &str = "DOEFF_RUNTIME_ENV_KEY";
    /// The memory a task declared, in MiB (decimal; only a task that declared one).
    pub const TASK_MEMORY_MIB: &str = "DOEFF_WORKER_TASK_MEMORY_MIB";
    /// The notice pipe's `<fd>:<inode>` (only a job whose watcher was started with `--notice-env`; read by [`crate::notice`], not part of
    /// [`super::WorkerContext`] because a job nobody retires has none).
    pub const NOTICE_FD: &str = "DOEFF_WORKER_NOTICE_FD";
}

/// The context of one started process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerContext {
    pub coordinator: String,
    pub worker: String,
    pub job: String,
    pub revision: String,
    pub attempt: u32,
    pub instance: String,
    pub spec_hash: String,
    pub placement: Option<i64>,
    pub worker_pid: u32,
    pub program: Option<String>,
    pub runtime_env: Option<RuntimeEnvContext>,
    pub task_memory_mib: Option<i64>,
}

/// The runtime environment an environment-root job runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEnvContext {
    pub declaration: String,
    pub key: Option<String>,
}

/// A variable that is present but does not have the type it should have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidVar {
    pub name: &'static str,
    pub value: String,
    pub expected: &'static str,
}

/// Every variable the context lacks or holds wrongly. It is never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextError {
    pub missing: Vec<&'static str>,
    pub invalid: Vec<InvalidVar>,
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the worker's context cannot be used")?;
        if !self.missing.is_empty() {
            write!(f, "; missing or empty: {}", self.missing.join(", "))?;
        }
        for bad in &self.invalid {
            write!(f, "; {} = {:?} is not {}", bad.name, bad.value, bad.expected)?;
        }
        Ok(())
    }
}

impl std::error::Error for ContextError {}

/// What the worker knows about one job's process when it starts it (the declaration's part and the attempt's part).
#[derive(Debug, Clone, Copy)]
pub struct JobFacts<'a> {
    pub job: &'a str,
    pub revision: &'a str,
    pub attempt: i64,
    pub instance: &'a str,
    pub spec_hash: &'a str,
    pub placement: Option<i64>,
    pub runtime_env: Option<&'a str>,
    pub env_key: Option<&'a str>,
    pub task_memory_mib: Option<i64>,
}

/// What the worker writes for the process it starts from one job: the variables that come from the declaration and the attempt. The worker adds the
/// coordinator, its own name and pid, and the Program's file (see [`WorkerContext::to_environ`]).
pub fn job_vars(facts: JobFacts<'_>) -> BTreeMap<String, String> {
    let mut vars = BTreeMap::new();
    vars.insert(var::JOB.to_string(), facts.job.to_string());
    vars.insert(var::REVISION.to_string(), facts.revision.to_string());
    vars.insert(var::ATTEMPT.to_string(), facts.attempt.to_string());
    vars.insert(var::INSTANCE.to_string(), facts.instance.to_string());
    vars.insert(var::SPEC_HASH.to_string(), facts.spec_hash.to_string());
    vars.insert(var::PLACEMENT.to_string(), facts.placement.map(|place| place.to_string()).unwrap_or_default());
    if let Some(declaration) = facts.runtime_env.filter(|text| !text.is_empty()) {
        vars.insert(var::RUNTIME_ENV.to_string(), declaration.to_string());
        vars.insert(var::RUNTIME_ENV_KEY.to_string(), facts.env_key.unwrap_or("").to_string());
    }
    if let Some(memory) = facts.task_memory_mib {
        vars.insert(var::TASK_MEMORY_MIB.to_string(), memory.to_string());
    }
    vars
}

struct Reader<'a> {
    lookup: &'a dyn Fn(&str) -> Option<String>,
    missing: Vec<&'static str>,
    invalid: Vec<InvalidVar>,
}

impl Reader<'_> {
    /// A text that must be there and not empty.
    fn text(&mut self, name: &'static str) -> String {
        match (self.lookup)(name).filter(|value| !value.is_empty()) {
            Some(value) => value,
            None => {
                self.missing.push(name);
                String::new()
            }
        }
    }

    /// A text that may be absent; the empty text counts as absent.
    fn optional_text(&mut self, name: &'static str) -> Option<String> {
        (self.lookup)(name).filter(|value| !value.is_empty())
    }

    /// A number that must be there.
    fn number<T: std::str::FromStr + Default>(&mut self, name: &'static str, expected: &'static str) -> T {
        let Some(value) = (self.lookup)(name).filter(|value| !value.is_empty()) else {
            self.missing.push(name);
            return T::default();
        };
        value.parse().unwrap_or_else(|_| {
            self.invalid.push(InvalidVar { name, value, expected });
            T::default()
        })
    }

    /// A number that may be absent (absent and empty both mean none).
    fn optional_number<T: std::str::FromStr>(&mut self, name: &'static str, expected: &'static str) -> Option<T> {
        let value = (self.lookup)(name).filter(|value| !value.is_empty())?;
        match value.parse() {
            Ok(number) => Some(number),
            Err(_) => {
                self.invalid.push(InvalidVar { name, value, expected });
                None
            }
        }
    }
}

const COUNT: &str = "a non-negative integer";
const NUMBER: &str = "an integer";

impl WorkerContext {
    /// Reads the context through `lookup` (a variable's value, or `None` when it is not set). Every variable that is missing or ill-typed is named in
    /// the error; nothing is defaulted.
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Result<WorkerContext, ContextError> {
        let mut reader = Reader { lookup, missing: Vec::new(), invalid: Vec::new() };
        let context = WorkerContext {
            coordinator: reader.text(var::COORDINATOR),
            worker: reader.text(var::NAME),
            job: reader.text(var::JOB),
            revision: reader.text(var::REVISION),
            attempt: reader.number(var::ATTEMPT, COUNT),
            instance: reader.text(var::INSTANCE),
            spec_hash: reader.text(var::SPEC_HASH),
            // The variable itself must be there (the worker always writes it); its empty text means "not placed".
            placement: match (reader.lookup)(var::PLACEMENT) {
                None => {
                    reader.missing.push(var::PLACEMENT);
                    None
                }
                Some(_) => reader.optional_number(var::PLACEMENT, NUMBER),
            },
            worker_pid: reader.number(var::PID, COUNT),
            program: reader.optional_text(var::PROGRAM),
            runtime_env: reader
                .optional_text(var::RUNTIME_ENV)
                .map(|declaration| RuntimeEnvContext { declaration, key: reader.optional_text(var::RUNTIME_ENV_KEY) }),
            task_memory_mib: reader.optional_number(var::TASK_MEMORY_MIB, NUMBER),
        };
        if reader.missing.is_empty() && reader.invalid.is_empty() {
            Ok(context)
        } else {
            Err(ContextError { missing: reader.missing, invalid: reader.invalid })
        }
    }

    /// Reads the context from this process's environment (a variable that is not valid UTF-8 counts as not set).
    pub fn from_process() -> Result<WorkerContext, ContextError> {
        WorkerContext::from_lookup(&|name| std::env::var(name).ok())
    }

    /// The variables a worker writes for this context (what [`WorkerContext::from_lookup`] reads back).
    pub fn to_environ(&self) -> BTreeMap<String, String> {
        let (runtime_env, env_key) = match &self.runtime_env {
            Some(env) => (Some(env.declaration.as_str()), env.key.as_deref()),
            None => (None, None),
        };
        let mut vars = job_vars(JobFacts {
            job: &self.job,
            revision: &self.revision,
            attempt: i64::from(self.attempt),
            instance: &self.instance,
            spec_hash: &self.spec_hash,
            placement: self.placement,
            runtime_env,
            env_key,
            task_memory_mib: self.task_memory_mib,
        });
        vars.insert(var::COORDINATOR.to_string(), self.coordinator.clone());
        vars.insert(var::NAME.to_string(), self.worker.clone());
        vars.insert(var::PID.to_string(), self.worker_pid.to_string());
        if let Some(program) = &self.program {
            vars.insert(var::PROGRAM.to_string(), program.clone());
        }
        vars
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn read(vars: &BTreeMap<String, String>) -> Result<WorkerContext, ContextError> {
        WorkerContext::from_lookup(&|name| vars.get(name).cloned())
    }

    #[test]
    fn what_the_worker_writes_is_what_a_binary_reads() {
        let plain = context();
        assert_eq!(read(&plain.to_environ()).unwrap(), plain);
        let full = WorkerContext {
            placement: None,
            program: Some("/state/programs/ab/cd.json".to_string()),
            runtime_env: Some(RuntimeEnvContext { declaration: "{\"k\":1}".to_string(), key: Some("k1".to_string()) }),
            task_memory_mib: Some(512),
            ..context()
        };
        assert_eq!(read(&full.to_environ()).unwrap(), full);
        let no_key = WorkerContext { runtime_env: Some(RuntimeEnvContext { declaration: "{}".to_string(), key: None }), ..context() };
        assert_eq!(read(&no_key.to_environ()).unwrap(), no_key);
    }

    #[test]
    fn the_variables_have_the_spelling_the_worker_always_had() {
        let vars = context().to_environ();
        let names: Vec<&str> = vars.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "DOEFF_WORKER_ATTEMPT",
                "DOEFF_WORKER_COORDINATOR",
                "DOEFF_WORKER_INSTANCE",
                "DOEFF_WORKER_JOB",
                "DOEFF_WORKER_NAME",
                "DOEFF_WORKER_PID",
                "DOEFF_WORKER_PLACEMENT",
                "DOEFF_WORKER_REVISION",
                "DOEFF_WORKER_SPEC_HASH",
            ]
        );
        let unplaced = WorkerContext { placement: None, ..context() }.to_environ();
        assert_eq!(unplaced[var::PLACEMENT], "");
    }

    #[test]
    fn a_missing_variable_ends_with_its_name_and_never_a_default() {
        for name in [var::COORDINATOR, var::NAME, var::JOB, var::REVISION, var::ATTEMPT, var::INSTANCE, var::SPEC_HASH, var::PLACEMENT, var::PID] {
            let mut vars = context().to_environ();
            vars.remove(name);
            let error = read(&vars).unwrap_err();
            assert_eq!(error.missing, vec![name], "{name}");
            assert!(error.invalid.is_empty());
            assert!(error.to_string().contains(name), "{error}");
        }
    }

    #[test]
    fn an_empty_text_is_missing_for_a_name_a_url_and_a_number() {
        for name in [var::COORDINATOR, var::NAME, var::JOB, var::REVISION, var::ATTEMPT, var::INSTANCE, var::SPEC_HASH, var::PID] {
            let mut vars = context().to_environ();
            vars.insert(name.to_string(), String::new());
            assert_eq!(read(&vars).unwrap_err().missing, vec![name], "{name}");
        }
    }

    #[test]
    fn a_variable_of_the_wrong_type_ends_with_its_name_and_its_value() {
        for (name, value) in [
            (var::ATTEMPT, "three"),
            (var::ATTEMPT, "-1"),
            (var::ATTEMPT, "1.5"),
            (var::PID, "x42"),
            (var::PID, "-7"),
            (var::PLACEMENT, "left"),
            (var::TASK_MEMORY_MIB, "lots"),
        ] {
            let mut vars = context().to_environ();
            vars.insert(name.to_string(), value.to_string());
            let error = read(&vars).unwrap_err();
            assert!(error.missing.is_empty(), "{name}={value}");
            assert_eq!(error.invalid.len(), 1, "{name}={value}");
            assert_eq!((error.invalid[0].name, error.invalid[0].value.as_str()), (name, value));
            let text = error.to_string();
            assert!(text.contains(name) && text.contains(value), "{text}");
        }
    }

    #[test]
    fn every_fault_is_named_at_once() {
        let mut vars = context().to_environ();
        vars.remove(var::JOB);
        vars.remove(var::COORDINATOR);
        vars.insert(var::ATTEMPT.to_string(), "x".to_string());
        vars.insert(var::PID.to_string(), "y".to_string());
        let error = read(&vars).unwrap_err();
        assert_eq!(error.missing, vec![var::COORDINATOR, var::JOB]);
        assert_eq!(error.invalid.iter().map(|bad| bad.name).collect::<Vec<_>>(), vec![var::ATTEMPT, var::PID]);
    }

    #[test]
    fn an_empty_environment_names_all_nine_required_variables() {
        let error = read(&BTreeMap::new()).unwrap_err();
        assert_eq!(error.missing.len(), 9, "{error}");
        assert!(error.invalid.is_empty());
    }

    #[test]
    fn the_optional_variables_may_be_absent_and_a_bad_one_is_still_named() {
        let plain = read(&context().to_environ()).unwrap();
        assert_eq!((plain.program, plain.runtime_env, plain.task_memory_mib), (None, None, None));
        // an environment key without a declaration is not an environment
        let mut vars = context().to_environ();
        vars.insert(var::RUNTIME_ENV_KEY.to_string(), "k".to_string());
        assert_eq!(read(&vars).unwrap().runtime_env, None);
        let mut vars = context().to_environ();
        vars.insert(var::TASK_MEMORY_MIB.to_string(), "1.5".to_string());
        assert_eq!(read(&vars).unwrap_err().invalid[0].name, var::TASK_MEMORY_MIB);
    }

    #[test]
    fn job_vars_writes_the_runtime_env_pair_only_with_a_declaration() {
        let facts = JobFacts { job: "j", revision: "r", attempt: 1, instance: "1-a", spec_hash: "h", placement: None, runtime_env: None, env_key: None, task_memory_mib: None };
        let with = job_vars(JobFacts { runtime_env: Some("{}"), ..facts });
        assert_eq!((with[var::RUNTIME_ENV].as_str(), with[var::RUNTIME_ENV_KEY].as_str()), ("{}", ""));
        let without = job_vars(JobFacts { runtime_env: Some(""), env_key: Some("k"), ..facts });
        assert!(!without.contains_key(var::RUNTIME_ENV) && !without.contains_key(var::RUNTIME_ENV_KEY));
    }
}
