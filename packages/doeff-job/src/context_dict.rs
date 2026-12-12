//! The worker's context, read from an environment mapping, as a Python dict.

use std::collections::BTreeMap;

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;

use crate::context::WorkerContext;

/// What a child of a worker reads from its environment, as the typed reader reads it ([`WorkerContext`]), as a dict. A variable that is missing or has
/// the wrong type raises `ValueError` naming every such variable; nothing is defaulted.
#[pyfunction]
pub fn worker_context_of_environ<'py>(py: Python<'py>, environ: BTreeMap<String, String>) -> PyResult<Bound<'py, PyDict>> {
    let context = WorkerContext::from_lookup(&|name| environ.get(name).cloned()).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let out = PyDict::new(py);
    out.set_item("coordinator", context.coordinator)?;
    out.set_item("worker", context.worker)?;
    out.set_item("job", context.job)?;
    out.set_item("revision", context.revision)?;
    out.set_item("attempt", context.attempt)?;
    out.set_item("instance", context.instance)?;
    out.set_item("spec_hash", context.spec_hash)?;
    out.set_item("placement", context.placement)?;
    out.set_item("worker_pid", context.worker_pid)?;
    out.set_item("program", context.program)?;
    out.set_item("runtime_env", context.runtime_env.as_ref().map(|env| env.declaration.as_str()))?;
    out.set_item("runtime_env_key", context.runtime_env.as_ref().and_then(|env| env.key.as_deref()))?;
    out.set_item("task_memory_mib", context.task_memory_mib)?;
    Ok(out)
}
