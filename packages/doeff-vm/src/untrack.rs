//! Untracking immutable leaves from the cycle collector.
//!
//! Why: the free-threaded build's cycle collector has no generations, so every
//! collection walks every tracked object while all threads are stopped. A
//! long-lived cache of immutable rows (frozen dataclasses, tuples, frozensets
//! holding only str / int / float / bool / None / bytes) is mostly such
//! objects: agora's screen held 1.3M tracked objects and stopped for 0.34-1.5 s
//! per collection (2026-12-17). An immutable object whose referents are all
//! untracked can never be part of a cycle, so untracking it changes nothing the
//! collector could free — CPython does the same for tuples on the GIL build.
//!
//! The worst a wrong call can do is leak (an untracked object inside a cycle is
//! never seen by the collector); it cannot free a live object. The check below
//! keeps even that from happening: only exact immutable kinds are untracked,
//! and only after every referent is already untracked.

use std::os::raw::{c_int, c_void};

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::PyType;

/// How deep `untrack_frozen` follows referents (a row holding a tuple of rows
/// is depth 2; deeper nesting stays tracked).
const UNTRACK_DEPTH: u32 = 6;

/// Per-type answer of "instances of this type are immutable": exact tuple and
/// frozenset, tuple subclasses without an instance dict (named tuples), and
/// frozen dataclasses. Keyed by the type's address and holding a reference to
/// the type so the address is never reused while cached.
static IMMUTABLE_TYPES: std::sync::Mutex<
    Option<std::collections::HashMap<usize, (Py<PyType>, bool)>>,
> = std::sync::Mutex::new(None);

/// Whether instances of `ty` are immutable, answered once per type and cached.
fn type_is_immutable(ty: &Bound<'_, PyType>) -> bool {
    let key = ty.as_ptr() as usize;
    if let Some(map) = IMMUTABLE_TYPES.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if let Some((_, answer)) = map.get(&key) {
            return *answer;
        }
    }
    // Computed outside the lock: reading attributes may run Python code, and a
    // thread blocked on a Rust mutex would stall a stop-the-world collection.
    let answer = immutable_kind(ty);
    IMMUTABLE_TYPES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(key)
        .or_insert_with(|| (ty.clone().unbind(), answer));
    answer
}

/// Computes the per-type answer behind `type_is_immutable` (no caching).
fn immutable_kind(ty: &Bound<'_, PyType>) -> bool {
    let raw = ty.as_type_ptr();
    // SAFETY: `raw` is a live type object owned by `ty`.
    unsafe {
        if raw == std::ptr::addr_of_mut!(ffi::PyTuple_Type)
            || raw == std::ptr::addr_of_mut!(ffi::PyFrozenSet_Type)
        {
            return true;
        }
        if ffi::PyType_IsSubtype(raw, std::ptr::addr_of_mut!(ffi::PyTuple_Type)) != 0 {
            return (*raw).tp_dictoffset == 0;
        }
    }
    ty.getattr("__dataclass_params__")
        .and_then(|params| params.getattr("frozen"))
        .and_then(|frozen| frozen.is_truthy())
        .unwrap_or(false)
}

/// State of one `tp_traverse` walk over the referents of the object being settled.
struct SettleWalk {
    owner_type: *mut ffi::PyObject,
    depth: u32,
    all_untracked: bool,
}

/// `tp_traverse` visitor: settles each referent and stops the walk at the first one left tracked.
unsafe extern "C" fn settle_visit(op: *mut ffi::PyObject, arg: *mut c_void) -> c_int {
    // SAFETY: `arg` is the `SettleWalk` on `settle`'s stack for this traverse.
    let walk = unsafe { &mut *arg.cast::<SettleWalk>() };
    if op.is_null() || op == walk.owner_type {
        return 0;
    }
    // SAFETY: `op` is a referent the owner holds a strong reference to.
    if unsafe { settle(op, walk.depth) } {
        0
    } else {
        walk.all_untracked = false;
        1
    }
}

/// Untrack `op` (after its referents) when it is immutable and holds only
/// untracked objects. Answers whether `op` is untracked afterwards (objects of
/// non-GC types such as str and int count as untracked).
///
/// SAFETY: the caller holds the thread state and a strong reference to `op`.
unsafe fn settle(op: *mut ffi::PyObject, depth: u32) -> bool {
    unsafe {
        if ffi::PyObject_GC_IsTracked(op) == 0 {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let py = Python::assume_attached();
        let ty_ptr = ffi::Py_TYPE(op);
        let ty = Bound::from_borrowed_ptr(py, ty_ptr.cast::<ffi::PyObject>()).cast_into_unchecked::<PyType>();
        if !type_is_immutable(&ty) {
            return false;
        }
        let Some(traverse) = (*ty_ptr).tp_traverse else {
            return false;
        };
        let mut walk = SettleWalk {
            owner_type: ty_ptr.cast::<ffi::PyObject>(),
            depth: depth - 1,
            all_untracked: true,
        };
        traverse(op, settle_visit, (&mut walk as *mut SettleWalk).cast::<c_void>());
        if !walk.all_untracked {
            return false;
        }
        ffi::PyObject_GC_UnTrack(op.cast::<c_void>());
        true
    }
}

/// Untrack every value in `values` that is immutable and holds only untracked
/// objects (nested immutable values first). Answers how many of `values` are
/// untracked afterwards.
pub fn untrack_frozen(values: &Bound<'_, PyAny>) -> PyResult<usize> {
    let mut untracked = 0;
    for value in values.try_iter()? {
        let value = value?;
        // SAFETY: `value` holds a strong reference and we hold the thread state.
        if unsafe { settle(value.as_ptr(), UNTRACK_DEPTH) } {
            untracked += 1;
        }
    }
    Ok(untracked)
}
