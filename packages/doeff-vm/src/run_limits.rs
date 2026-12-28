//! The Python side of the VM's run limits.
//!
//! The exception types are Python's (`RecursionDepthExceeded` and `LiveFibersExceeded` in
//! `doeff_core_effects._run_limits`), so whoever sets a limit hands its type over with it: this
//! crate does not import the package above it, and there is no limit without an exception to
//! report it.

use crate::python_call::PythonCall;
use std::sync::{Mutex, PoisonError};

use pyo3::prelude::*;
use pyo3::types::PyType;

use doeff_vm_core::value::Value;
use doeff_vm_core::{RunLimit, RunLimits};

/// The exception type raised past each limit.
struct ErrorTypes {
    frames_on_one_fiber: Py<PyType>,
    live_fibers: Py<PyType>,
}

static ERROR_TYPES: Mutex<Option<ErrorTypes>> = Mutex::new(None);

/// A limit paired with the exception type raised past it.
type ArmedLimit = (usize, Py<PyType>);

/// Set the run limits of this process from `armed`, or remove them (`None`).
///
/// The first is the most program frames a fiber may hold, the second the most fibers a VM may hold
/// at a time. Each type is built as `error_type(count, limit, place)`, where `place` is the innermost call as
/// `(function, file, line)`, or `None` when no frame has a source location. The only callers are
/// `run_limits` of that module.
#[pyfunction]
#[pyo3(name = "_set_run_limits")]
pub(crate) fn set_run_limits(armed: Option<(ArmedLimit, ArmedLimit)>) {
    let (limits, error_types) = armed
        .map(|((frames, frames_error), (fibers, fibers_error))| {
            (
                RunLimits {
                    frames_on_one_fiber: frames,
                    live_fibers: fibers,
                },
                ErrorTypes {
                    frames_on_one_fiber: frames_error,
                    live_fibers: fibers_error,
                },
            )
        })
        .unzip();
    let replaced = std::mem::replace(
        &mut *ERROR_TYPES.lock().unwrap_or_else(PoisonError::into_inner),
        error_types,
    );
    // Dropped with the lock released: dropping a type may run Python code.
    drop(replaced);
    doeff_vm_core::set_run_limits(limits);
}

/// The exception for a run that held `count` of what `counted` counts, past `limit`.
pub(crate) fn run_limit_error(
    py: Python<'_>,
    counted: RunLimit,
    count: usize,
    limit: usize,
    context: &[Value],
) -> PyErr {
    let error_type = ERROR_TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|types| match counted {
            RunLimit::FramesOnOneFiber => types.frames_on_one_fiber.clone_ref(py),
            RunLimit::LiveFibers => types.live_fibers.clone_ref(py),
        });
    let Some(error_type) = error_type else {
        return pyo3::exceptions::PyRuntimeError::new_err(format!(
            "run limit exceeded: {counted:?} {count}, limit {limit}"
        ));
    };
    match error_type.bind(py).call_python((count, limit, innermost_call(context))) {
        Ok(error) => PyErr::from_value(error),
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
