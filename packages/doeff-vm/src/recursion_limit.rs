//! The Python side of the VM's recursion limit.
//!
//! The exception type is Python's (`doeff_core_effects._scheduler.RecursionDepthExceeded`), so
//! whoever sets the limit hands the type over with it: this crate does not import the package
//! above it, and there is no limit without an exception to report it.

use std::sync::{Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::types::PyType;

use doeff_vm_core::value::Value;

static ERROR_TYPE: Mutex<Option<Py<PyType>>> = Mutex::new(None);

/// Set the recursion limit of this process from `armed`, the most program frames a fiber may hold
/// paired with the exception type raised past it, or remove the limit (`None`).
///
/// The type is built as `error_type(depth, limit, place)`, where `place` is the innermost call as
/// `(function, file, line)`, or `None` when no frame has a source location. The only callers are
/// `arm_step_budget` and `disarm_step_budget`.
#[pyfunction]
#[pyo3(name = "_set_recursion_depth_limit")]
pub(crate) fn set_recursion_depth_limit(armed: Option<(usize, Py<PyType>)>) {
    let (limit, error_type) = armed.unzip();
    let replaced = std::mem::replace(
        &mut *ERROR_TYPE.lock().unwrap_or_else(PoisonError::into_inner),
        error_type,
    );
    // Dropped with the lock released: dropping a type may run Python code.
    drop(replaced);
    doeff_vm_core::set_recursion_depth_limit(limit);
}

/// The exception for a run that nested programs `depth` deep, past `limit`.
pub(crate) fn recursion_depth_error(
    py: Python<'_>,
    depth: usize,
    limit: usize,
    context: &[Value],
) -> PyErr {
    let error_type = ERROR_TYPE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|error_type| error_type.clone_ref(py));
    let Some(error_type) = error_type else {
        return pyo3::exceptions::PyRuntimeError::new_err(format!(
            "recursion depth exceeded: {depth} program frames, limit {limit}"
        ));
    };
    match error_type.call1(py, (depth, limit, innermost_call(context))) {
        Ok(error) => PyErr::from_value(error.into_bound(py)),
        Err(error) => error,
    }
}

/// The innermost call of a captured execution context: its last
/// `["frame", function, file, line, ...]` entry (outermost first).
fn innermost_call(context: &[Value]) -> Option<(String, String, i64)> {
    context.iter().rev().find_map(|entry| match entry {
        Value::List(items) => match items.as_slice() {
            [Value::String(kind), Value::String(function), Value::String(file), Value::Int(line), ..]
                if kind == "frame" =>
            {
                Some((function.clone(), file.clone(), *line))
            }
            _ => None,
        },
        _ => None,
    })
}
