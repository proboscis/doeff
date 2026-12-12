//! The variables the worker writes for one job's process.

use std::collections::BTreeMap;

use super::var;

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
