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
//! and only after every referent is already untracked or is an Enum member
//! (which lives as long as its class and never refers back to its holders).
//!
//! Walks stop at the first tracked object: `settle_visit` stops at the first
//! referent of its owner that stays tracked, and `dict_holds_only_untracked` at
//! the first entry that stays tracked. Such an object stays tracked on the next
//! call too, and a row or Table holding one is settled again on every write and
//! every Table built over it, so walking past it re-walks the whole subtree of
//! every such row on each call. doeff 3dddbaa9 walked past it, and agora's
//! screen spent twice the CPU per step of its loop (3.4 ms -> 7-12 ms, main
//! thread 50% -> 75-88%) and kept clients waiting 8-20 s (2026-12-18). The rows
//! a full walk could add (atomic referents after a mutable one) are not worth a
//! cost paid again on every call.

use std::os::raw::{c_int, c_void};

use pyo3::ffi;
use pyo3::prelude::*;
use pyo3::types::PyType;

/// How deep `untrack_frozen` follows referents (a row holding a tuple of rows
/// is depth 2; deeper nesting stays tracked).
const UNTRACK_DEPTH: u32 = 6;

/// What `settle` may do with an instance of a type.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettleKind {
    /// Immutable (exact tuple and frozenset, tuple subclasses without an
    /// instance dict, frozen dataclasses): untracked once its referents are.
    Immutable,
    /// An Enum member: it lives as long as its class and never refers to the
    /// rows that hold it, so a row holding one cannot be part of a cycle
    /// through it. It counts as untracked for its holder and is itself left
    /// tracked. Why: agora's screen rows held `Priority` members, which kept
    /// 8k-15k rows and every Table holding them tracked (census 2026-12-18).
    Permanent,
    /// Anything else: stays tracked and keeps its holder tracked.
    Other,
}

/// Per-type `SettleKind`, keyed by the type's address and holding a reference
/// to the type so the address is never reused while cached.
static SETTLE_KINDS: std::sync::Mutex<
    Option<std::collections::HashMap<usize, (Py<PyType>, SettleKind)>>,
> = std::sync::Mutex::new(None);

/// The `SettleKind` of instances of `ty`, answered once per type and cached.
fn settle_kind(ty: &Bound<'_, PyType>) -> SettleKind {
    let key = ty.as_ptr() as usize;
    if let Some(map) = SETTLE_KINDS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if let Some((_, answer)) = map.get(&key) {
            return *answer;
        }
    }
    // Computed outside the lock: reading attributes may run Python code, and a
    // thread blocked on a Rust mutex would stall a stop-the-world collection.
    let answer = kind_of_type(ty);
    SETTLE_KINDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(key)
        .or_insert_with(|| (ty.clone().unbind(), answer));
    answer
}

/// Computes the per-type answer behind `settle_kind` (no caching).
fn kind_of_type(ty: &Bound<'_, PyType>) -> SettleKind {
    if is_enum_class(ty) {
        return SettleKind::Permanent;
    }
    if immutable_kind(ty) {
        SettleKind::Immutable
    } else {
        SettleKind::Other
    }
}

/// Whether `ty` is an Enum class (its metaclass derives from `enum.EnumType`).
fn is_enum_class(ty: &Bound<'_, PyType>) -> bool {
    let py = ty.py();
    py.import("enum")
        .and_then(|module| module.getattr("EnumType"))
        .and_then(|meta| ty.get_type().is_subclass(&meta))
        .unwrap_or(false)
}

/// Whether instances of `ty` are immutable (the `SettleKind::Immutable` kinds).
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

/// `tp_traverse` visitor that settles one referent of the owner being walked.
unsafe extern "C" fn settle_visit(op: *mut ffi::PyObject, arg: *mut c_void) -> c_int {
    // SAFETY: `arg` is the `SettleWalk` on `settle`'s stack for this traverse.
    let walk = unsafe { &mut *arg.cast::<SettleWalk>() };
    if op.is_null() || op == walk.owner_type {
        return 0;
    }
    // SAFETY: `op` is a referent the owner holds a strong reference to.
    // Stops at the first referent that stays tracked (module header).
    if unsafe { settle(op, walk.depth) } {
        0
    } else {
        walk.all_untracked = false;
        1
    }
}

/// Whether the untracked `op` can never be tracked again.
///
/// Up to Python 3.13 a dict of atomic values is untracked until a container is
/// stored into it, so a mutable dict met untracked can still close a cycle
/// through its holder. From 3.14 on a dict is untracked only by
/// `untrack_sealed_parts`, whose caller promises it is never modified.
///
/// SAFETY: the caller holds the thread state and a strong reference to `op`.
unsafe fn stays_untracked(op: *mut ffi::PyObject) -> bool {
    cfg!(Py_3_14) || unsafe { ffi::PyDict_CheckExact(op) } == 0
}

/// Untrack `op` (after its referents) when it is immutable and holds only
/// untracked objects. Answers whether `op` is untracked for good afterwards (objects
/// of non-GC types such as str and int count as untracked).
///
/// SAFETY: the caller holds the thread state and a strong reference to `op`.
unsafe fn settle(op: *mut ffi::PyObject, depth: u32) -> bool {
    unsafe {
        if ffi::PyObject_GC_IsTracked(op) == 0 {
            return stays_untracked(op);
        }
        if depth == 0 {
            return false;
        }
        let py = Python::assume_attached();
        let ty_ptr = ffi::Py_TYPE(op);
        let ty = Bound::from_borrowed_ptr(py, ty_ptr.cast::<ffi::PyObject>()).cast_into_unchecked::<PyType>();
        match settle_kind(&ty) {
            SettleKind::Permanent => return true,
            SettleKind::Other => return false,
            SettleKind::Immutable => {}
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
        untrack_tracked(op);
        true
    }
}

/// Take a live, tracked GC object out of the cycle collector (the one place
/// this module calls `PyObject_GC_UnTrack`; a no-op when `op` is not tracked).
///
/// SAFETY: the caller holds the thread state and a strong reference to `op`.
unsafe fn untrack_tracked(op: *mut ffi::PyObject) {
    unsafe {
        if ffi::PyObject_GC_IsTracked(op) != 0 {
            ffi::PyObject_GC_UnTrack(op.cast::<c_void>());
        }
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

/// Whether the dict holds only untracked keys and values (settling the
/// immutable values first). Reads the dict under its critical section on the
/// free-threaded build through pyo3's iterator.
fn dict_holds_only_untracked(dict: &Bound<'_, pyo3::types::PyDict>) -> bool {
    // Stops at the first entry that stays tracked (module header).
    for (key, value) in dict.iter() {
        // SAFETY: `key` and `value` hold strong references and we hold the thread state.
        let settled = unsafe { settle(key.as_ptr(), UNTRACK_DEPTH) && settle(value.as_ptr(), UNTRACK_DEPTH) };
        if !settled {
            return false;
        }
    }
    true
}

/// Untrack each sealed part whose contents are all untracked.
///
/// Answers whether every part is untracked afterwards.
/// A part that is an exact dict is untracked when its keys and values are all
/// untracked (immutable values are settled first, as in `untrack_frozen`); any
/// other part is settled as in `untrack_frozen`.
///
/// The caller promises that no part is ever modified after this call (CPython
/// 3.14 no longer re-tracks a dict when a tracked value is stored into it).
/// Breaking it can only leak a cycle (an untracked object inside a cycle is
/// never seen by the collector); it cannot free a live object.
///
/// Why: doeff-hy's Table is immutable, but a dict is not one of the immutable
/// kinds `untrack_frozen` recognises, so every Table's row dicts stayed
/// tracked: agora's screen still held 525k tracked objects (Table 156k, dict
/// 258k) after its rows were untracked, and a full collection stopped every
/// thread for 1.26-1.61 s (2026-12-18).
pub fn untrack_sealed_parts(parts: &Bound<'_, PyAny>) -> PyResult<bool> {
    let mut all_untracked = true;
    for part in parts.try_iter()? {
        let part = part?;
        // SAFETY: `part` holds a strong reference and we hold the thread state.
        if unsafe { ffi::PyObject_GC_IsTracked(part.as_ptr()) } == 0 {
            continue;
        }
        let untracked = match part.cast_exact::<pyo3::types::PyDict>() {
            Ok(dict) => {
                if dict_holds_only_untracked(dict) {
                    // SAFETY: `dict` holds a strong reference and we hold the thread state.
                    unsafe { untrack_tracked(dict.as_ptr()) };
                    true
                } else {
                    false
                }
            }
            // SAFETY: as above.
            Err(_) => unsafe { settle(part.as_ptr(), UNTRACK_DEPTH) },
        };
        all_untracked &= untracked;
    }
    Ok(all_untracked)
}

/// Untrack `owner` itself (a slotted object such as doeff-hy's Table, which
/// `untrack_frozen` does not recognise as immutable).
///
/// The caller promises that every referent of `owner` that could ever reach
/// `owner` again is already untracked (for a Table: its row dicts, answered by
/// `untrack_sealed_parts`), so no cycle passes through `owner`. Breaking it can
/// only leak a cycle; it cannot free a live object.
pub fn untrack_owner(owner: &Bound<'_, PyAny>) {
    // SAFETY: `owner` holds a strong reference and we hold the thread state.
    unsafe { untrack_tracked(owner.as_ptr()) };
}
