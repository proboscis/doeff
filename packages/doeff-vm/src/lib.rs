//! doeff-vm: Python bridge for the language-agnostic VM.
//!
//! This crate connects Python (via PyO3) to doeff-vm-core.
//! It provides:
//!   - PythonGeneratorStream: Python generator → IRStream adapter
//!   - classify_yielded: Python object → DoCtrl conversion
//!   - Value ↔ Python conversion
//!   - run() entry point

use pyo3::prelude::*;
use pyo3::types::PyType;

pub mod deadline;
pub mod do_expr;
pub mod gc;
pub mod untrack;
pub mod python_generator_stream;
mod python_call;
pub mod pyvm;
pub mod run_limits;
pub mod result;
pub mod scheduler;
pub mod state_handler;
pub mod typing_support;
pub mod unhandled_hint;

// Re-export VM core types
pub use doeff_vm_core::continuation::{OwnedControlContinuation, PendingContinuation, PyK};
pub use doeff_vm_core::segment::Fiber;
pub use doeff_vm_core::value::{Callable, CallableRef};
pub use doeff_vm_core::{
    Continuation, DoCtrl, FiberId, Frame, IRStream, IRStreamRef, Marker, SegmentId, Signal,
    SignalAction, StepResult, StreamStep, VMError, Value, VarId, VarStore, VM,
};

/// Return (live_segments, live_continuations, live_ir_streams).
#[pyfunction]
#[pyo3(name = "_vm_live_counts")]
fn vm_live_counts() -> (usize, usize, usize) {
    let c = doeff_vm_core::memory_stats::live_object_counts();
    (c.live_segments, c.live_continuations, c.live_ir_streams)
}

/// Return (steps, handler_calls) taken by every VM in this process so far —
/// cumulative, never decreasing. doeff-hy-pytest's budget plugin reads it
/// (through the effect `ReadVmWorkCounts`) before and after a test to judge
/// the test by a load-independent count (#2851).
#[pyfunction]
#[pyo3(name = "_vm_work_counts")]
fn vm_work_counts() -> (u64, u64) {
    let c = doeff_vm_core::memory_stats::work_counts();
    (c.steps, c.handler_calls)
}

/// Switch the per-handler step counts of the process on or off.
///
/// Off by default. The counts so far are kept, and the step total is the same either way.
#[pyfunction]
#[pyo3(name = "_set_handler_step_counts")]
fn set_handler_step_counts(on: bool) {
    doeff_vm_core::handler_steps::set_handler_step_counts(on);
}

/// True when the per-handler step counts are on in this process.
#[pyfunction]
#[pyo3(name = "_handler_step_counts_enabled")]
fn handler_step_counts_enabled() -> bool {
    doeff_vm_core::handler_steps::handler_step_counts_enabled()
}

/// Return the cumulative steps by handler as `[(handler, steps), ...]`.
///
/// Only the steps taken while the counts were on are in it, and it never decreases.
/// `"(program)"` holds the steps that ran in no handler's body. A reader takes the difference
/// of two reads.
#[pyfunction]
#[pyo3(name = "_vm_handler_step_counts")]
fn vm_handler_step_counts() -> Vec<(String, u64)> {
    doeff_vm_core::handler_steps::handler_step_counts()
}

/// Return the entries every scan walked so far, by what it walked — the
/// Rust scheduler's structures (`ready`, `waiters`, `semaphore_waiters`,
/// and the amortized `sweep`) and the fibers looked
/// at to find one in a detached continuation chain (`chain_fibers`).
/// Cumulative, never decreasing: a test reads it before and after, to
/// judge by a load-independent count whether one step's work grows with
/// the parked tasks or the handler depth.
#[pyfunction]
#[pyo3(name = "_vm_scan_counts")]
fn vm_scan_counts(py: Python<'_>) -> PyResult<Bound<'_, pyo3::types::PyDict>> {
    let counts = pyo3::types::PyDict::new(py);
    for (name, count) in scheduler::scan_counts() {
        counts.set_item(name, count)?;
    }
    counts.set_item(
        "chain_fibers",
        doeff_vm_core::memory_stats::chain_fiber_probes(),
    )?;
    Ok(counts)
}

/// True when the per-step runtime conformance oracle is on in this
/// process. Every build carries the checks; they run only when turned on
/// (`DOEFF_VM_INVARIANT_CHECKS=1` or the effect `SetInvariantChecks(True)`).
/// doeff's own pytest sessions turn them on (ADR-DOE-ENFORCE-001 R4).
#[pyfunction]
#[pyo3(name = "_invariant_checks_enabled")]
fn invariant_checks_enabled() -> bool {
    doeff_vm_core::invariant_checks_enabled()
}

/// Turn the per-step runtime conformance oracle on or off for this process.
#[pyfunction]
#[pyo3(name = "_set_invariant_checks")]
fn set_invariant_checks(on: bool) {
    doeff_vm_core::set_invariant_checks(on);
}

/// Bind a function of the module that is no part of its public names: set as
/// an attribute only, so `__all__` (which `add_function` appends to) does not
/// list it. The VM's counts and switches are read and set through doeff's
/// effects (`ReadVmWorkCounts`, `SetInvariantChecks`, ... answered by
/// `doeff_core_effects.handlers.vm_probe_handler`); the functions stay inside
/// for that handler and doeff's own scheduler.
pub(crate) fn bind_internal(
    m: &Bound<'_, PyModule>,
    function: Bound<'_, pyo3::types::PyCFunction>,
) -> PyResult<()> {
    let name: String = function.getattr(pyo3::intern!(m.py(), "__name__"))?.extract()?;
    m.setattr(name.as_str(), function)
}

#[pymodule]
fn doeff_vm(m: &Bound<'_, PyModule>) -> PyResult<()> {
    pyvm::register_pyvm(m)?;
    scheduler::register(m)?;
    state_handler::register(m)?;

    bind_internal(m, pyo3::wrap_pyfunction!(deadline::call_after, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(vm_live_counts, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(vm_work_counts, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(vm_scan_counts, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(set_handler_step_counts, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(vm_handler_step_counts, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(handler_step_counts_enabled, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(invariant_checks_enabled, m)?)?;
    bind_internal(m, pyo3::wrap_pyfunction!(set_invariant_checks, m)?)?;
    bind_internal(
        m,
        pyo3::wrap_pyfunction!(run_limits::set_run_limits, m)?,
    )?;

    /// Conformance oracle for the GC traverse invariant (see the `gc` module docs):
    /// run `cls`'s `tp_traverse` against a stand-in instance whose Rust contents are
    /// still all-zero — the state the cycle collector can observe between `tp_alloc`
    /// (which GC-tracks the instance) and pyo3 writing the Rust value — and report
    /// `(visits, null_visits)`.
    ///
    /// `null_visits` must be 0. A null handed to CPython's `visit_decref`
    /// dereferences `Py_TYPE(NULL)` and segfaults (agora-1 pod `ai usage`, 2026-08-26).
    ///
    /// Deliberately NOT re-exported from `doeff_vm/__init__.py`: that file is
    /// shared by every ABI-tagged `.so` in the tree, so a name added there turns
    /// any stale extension build into an import-time `AttributeError` that takes
    /// down every doeff consumer at once (observed 2026-08-26 — 7 stale `.so`
    /// files in the checkout, `ai`/`agmsg` unusable). Callers import it from
    /// `doeff_vm.doeff_vm`, which is version-locked to the extension itself.
    #[pyfn(m)]
    fn gc_traverse_zeroed_visits(cls: &Bound<'_, PyType>) -> (usize, usize) {
        gc::traverse_zeroed_visits(cls)
    }

    /// Count the objects the cycle collector tracks, by type (`{type: count}`),
    /// without listing them (as `gc.get_objects()` does) and without holding
    /// a reference to any of them past the walk (see `gc::gc_type_counts`). Needs
    /// CPython 3.12+ (NotImplementedError on 3.11). Like `gc_traverse_zeroed_visits`,
    /// callers import it from `doeff_vm.doeff_vm`.
    #[pyfn(m)]
    fn gc_type_counts(py: Python<'_>) -> PyResult<Bound<'_, pyo3::types::PyDict>> {
        gc::gc_type_counts(py)
    }

    /// Untrack the immutable values of `values` (frozen dataclasses, tuples, frozensets)
    /// whose referents are all untracked, nested values first, and answer how many of
    /// `values` are untracked afterwards (see `untrack::untrack_frozen`). Callers import
    /// it from `doeff_vm.doeff_vm`.
    #[pyfn(m)]
    fn gc_untrack_frozen(values: &Bound<'_, PyAny>) -> PyResult<usize> {
        untrack::untrack_frozen(values)
    }

    /// Untrack each sealed part (dicts holding only untracked keys and values, and
    /// immutable values) and answer whether all are untracked (see
    /// `untrack::untrack_sealed_parts` for the promise the caller makes).
    #[pyfn(m)]
    fn gc_untrack_sealed_parts(parts: &Bound<'_, PyAny>) -> PyResult<bool> {
        untrack::untrack_sealed_parts(parts)
    }

    /// Untrack `owner` itself (see `untrack::untrack_owner` for the promise the
    /// caller makes).
    #[pyfn(m)]
    fn gc_untrack_owner(owner: &Bound<'_, PyAny>) {
        untrack::untrack_owner(owner)
    }

    Ok(())
}

/// The VM allocates and frees small Rust objects (frames, fibers, boxed
/// DoCtrl, Vec) on every effect. On macOS the system allocator's `free` read
/// the clock (`mach_absolute_time`) on each call and took ~20% of an effect's
/// time in a profile; mimalloc made one effect 25% cheaper (1.27 → 0.95 µs,
/// 2026-09-23) with no RSS growth over 1M effects. Only Rust-side allocations
/// use it; Python objects keep CPython's allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
