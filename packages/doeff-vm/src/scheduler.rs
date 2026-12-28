//! Cooperative scheduler implemented in Rust (`scheduled(..., implementation="rust")`).
//!
//! This is a line-for-line port of `doeff_core_effects/scheduler.py`
//! (`scheduled()`): the same effects, the same task/promise/semaphore state
//! machine, the same ready-heap ordering (a port of `heapq`), the same Cancel
//! semantics and the same diagnostics. Only the place where the logic runs
//! changes: every scheduler effect is decided here in one call instead of in
//! two Python generators per effect.
//!
//! What stays in Python (so user code and downstream handlers see no change):
//! - the effect classes (`Spawn`, `Wait`, `AcquireSemaphore`, ... — subclasses
//!   such as a `CreateNamedSemaphore(CreateSemaphore)` are matched by
//!   `isinstance`, exactly like the Python `if isinstance(...)` chain);
//! - the handle classes (`Task`, `Future`, `Promise`, `ExternalPromise`,
//!   `Semaphore`) and the exception classes;
//! - the root close-out warning (#501), the never-retrieved task exception
//!   warning and its per-task description, and the
//!   task-error traceback enrichment helper, which run once per run / per
//!   failing task.
//!
//! Handler shape. The Python scheduler is a `@do` generator handler; this one
//! is a synchronous `Callable::call_handler`, so it has no handler stream
//! frame of its own. Consequences, all of them identical in effect to the
//! Python version:
//! - switching to another task uses `DoCtrl::Resume` (the Python version's
//!   `TailEval(Transfer(...))` pops its handler frame first; with no frame
//!   there is nothing to pop, and `Transfer` would pop the caller's frame);
//! - effects the scheduler does not handle are declined through
//!   `Callable::accepts` (the VM reperforms them from the scheduler's parent,
//!   exactly as `yield Pass(effect, k)` does);
//! - an error raised while handling an effect is thrown into the performing
//!   continuation when the scheduler still holds it — the Python version gets
//!   the same routing from the VM's `handler_k_handle` recovery.
//!
//! The measurement hook (`set_scheduler_trace` / #3861).
//! While a sink is installed this scheduler emits the Python version's events —
//! the same kinds, the same fields, in the same order — through the Python
//! version's own helpers (`_trace`, `_trace_step_boundary`), so the dicts and
//! the clocks are one definition. The Python handler sees every effect at its
//! prompt, so an effect this one declines (`accepts`) still gets its
//! `task-leave` and drain. While no sink is installed every event site reads
//! one process-wide flag (`TRACE_INSTALLED`) and nothing else.

use crate::python_call::PythonCall;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use pyo3::exceptions::{
    PyBaseException, PyException, PyKeyError, PyKeyboardInterrupt, PyRuntimeError,
    PySystemExit, PyTypeError, PyValueError,
};
use pyo3::prelude::*;
use pyo3::sync::MutexExt;
use pyo3::types::{PyDict, PyList, PyTuple, PyType, PyWeakrefReference};

use doeff_vm_core::continuation::BoundaryKind;
use doeff_vm_core::do_ctrl::DoCtrl;
use doeff_vm_core::ir_stream::{IRStream, IRStreamRef, StreamStep};
use doeff_vm_core::py_shared::PyShared;
use doeff_vm_core::value::{Callable, CallableRef, Value};
use doeff_vm_core::{Continuation, VMError};

use crate::do_expr::PyCall;
use crate::python_generator_stream::{classify_python_object, python_to_value, raised_object, value_to_python};
use crate::result::{PyResultErr, PyResultOk};

/// The name the VM shows for the scheduler prompt (tracebacks, "handlers in
/// scope"). Same qualname as the Python version's raw handler, so rendered
/// handler chains read `scheduled` in both versions.
const HANDLER_QUALNAME: &str = "scheduled.<locals>.make_handler.<locals>.raw_handler";

/// The longest a blocking wait on external completions goes without running
/// the Python signal handlers (`pop_external_within`): a stop signal is
/// answered within this, as the Python version's interruptible
/// `SimpleQueue.get` answers it at once.
const SIGNAL_CHECK_SLICE: Duration = Duration::from_millis(50);

/// The scheduler's maps are keyed by small integers it allocates itself; the
/// default SipHash showed up in the profile, so they use a multiplicative
/// hash (keys are not attacker-controlled).
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    fn write_isize(&mut self, value: isize) {
        self.write_u64(value as u64);
    }
}

type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<IdHasher>>;
type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<IdHasher>>;

type Tid = u64;
/// The task a continuation belongs to; `None` = the root body.
type Owner = Option<Tid>;
/// A continuation the scheduler holds (key into `State::conts`). The Python
/// version holds `K` objects; a `KRef` whose slot was emptied behaves like a
/// consumed `K` (resuming it is a one-shot violation).
type KRef = u64;
/// The mark shared by a `waiters` registration and its external-wait ready
/// placeholder (the Python version's `_ClaimMark`): whether the registration
/// was claimed (its placeholder is dead), and whether the placeholder sits in
/// the ready heap — so a claim knows it leaves a dead entry there.
struct ClaimMark {
    claimed: AtomicBool,
    in_ready: AtomicBool,
}

impl ClaimMark {
    fn new() -> Claim {
        Arc::new(ClaimMark {
            claimed: AtomicBool::new(false),
            in_ready: AtomicBool::new(false),
        })
    }

    fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Relaxed)
    }
}

type Claim = Arc<ClaimMark>;

// ---------------------------------------------------------------------------
// Effect kinds
// ---------------------------------------------------------------------------

/// Scheduler effects, in the order of the Python `isinstance` chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Spawn,
    TaskCompleted,
    Wait,
    Gather,
    Race,
    Cancel,
    Discard,
    CreatePromise,
    CompletePromise,
    FailPromise,
    CreateExternalPromise,
    Introspection,
    CreateSemaphore,
    AcquireSemaphore,
    ReleaseSemaphore,
    ShieldEnter,
    ShieldExit,
}

const KINDS: [(Kind, &str); 17] = [
    (Kind::Spawn, "Spawn"),
    (Kind::TaskCompleted, "TaskCompleted"),
    (Kind::Wait, "Wait"),
    (Kind::Gather, "Gather"),
    (Kind::Race, "Race"),
    (Kind::Cancel, "Cancel"),
    (Kind::Discard, "Discard"),
    (Kind::CreatePromise, "CreatePromise"),
    (Kind::CompletePromise, "CompletePromise"),
    (Kind::FailPromise, "FailPromise"),
    (Kind::CreateExternalPromise, "CreateExternalPromise"),
    (Kind::Introspection, "_SchedulerIntrospection"),
    (Kind::CreateSemaphore, "CreateSemaphore"),
    (Kind::AcquireSemaphore, "AcquireSemaphore"),
    (Kind::ReleaseSemaphore, "ReleaseSemaphore"),
    (Kind::ShieldEnter, "_ShieldEnter"),
    (Kind::ShieldExit, "_ShieldExit"),
];

// ---------------------------------------------------------------------------
// Spec — the Python classes and settings a scheduler run uses
// ---------------------------------------------------------------------------

struct Spec {
    effect_types: Vec<Py<PyType>>,
    /// `Py_TYPE` pointers of `effect_types` for the exact-type fast path.
    effect_type_ptrs: Vec<usize>,
    task_cls: Py<PyAny>,
    future_cls: Py<PyAny>,
    promise_cls: Py<PyAny>,
    external_promise_cls: Py<PyAny>,
    semaphore_cls: Py<PyAny>,
    task_cancelled_error: Py<PyAny>,
    callback_error_cls: Py<PyAny>,
    deadlock_error_cls: Py<PyAny>,
    /// `_not_a_waitable`: the TypeError of a Wait / Gather / Race given a non-waitable, or of a
    /// Cancel / Discard given a non-task.
    not_a_waitable: Py<PyAny>,
    enrich_traceback: Py<PyAny>,
    /// `_describe_unretrieved_exception`: a failed task's entry in the
    /// never-retrieved warning.
    describe_unretrieved_exception: Py<PyAny>,
    /// `_drop_waiter_frames`: gives a failed entry's error back the traceback
    /// it had when it failed, once its waiters' frames are finished.
    drop_waiter_frames: Py<PyAny>,
    logger: Py<PyAny>,
    /// `_external_wake_of`: the wake a new external promise carries.
    external_wake_of: Py<PyAny>,
    /// `_external_wait_is_stall`: invariant S1 — whether a block is a stall.
    external_wait_is_stall: Py<PyAny>,
    /// `_stall_waiters_digest`: the parked-waiter part of the stall line.
    stall_waiters_digest: Py<PyAny>,
    /// The Python scheduler module: settings a test may monkeypatch
    /// (`EXTERNAL_STALL_LOG_INTERVAL_SECONDS`) are read from it when used.
    module: Py<PyAny>,
    /// `_trace(event, run, **fields)`: one measurement event to the installed sink.
    trace: Py<PyAny>,
    /// `_trace_step_boundary(previous, event, run, tid, fields)`: a step boundary
    /// (task-enter / task-leave); answers the next step start.
    trace_step_boundary: Py<PyAny>,
    /// The run's number in the events (`run`), from the Python version's counter.
    trace_run: u64,
    /// `_check_armed_step_budget(task_id)`: raises `StepBudgetExceeded` when the
    /// armed budget is spent — the Python scheduler's one check, so both
    /// implementations count and word it the same way (called only while armed).
    check_step_budget: Py<PyAny>,
    priority_idle: i64,
    priority_external_wait: i64,
    priority_normal: i64,
    handle_sweep_interval: u64,
    /// The terminal-entry sweep also runs at an idle block once the ids
    /// allocated since the last sweep times this cover the rows it walks.
    idle_sweep_rows_per_id: u64,
    handle_refs_prune_min: usize,
    unretrieved_exceptions_named: usize,
    /// Claimed external-wait placeholders are taken out of the ready heap
    /// once there are at least this many and they are more than half of it
    /// (`_CLAIMED_MARKS_COMPACT_MIN`).
    claimed_marks_compact_min: usize,
    /// Recompute the indexes and counts from `waiters` and `ready` at every
    /// dispatch and fail on a difference (`_INDEX_SELF_CHECK`, read when a run
    /// starts — the scheduler tests turn it on).
    index_self_check: bool,
    index_drift_error_cls: Py<PyAny>,
}

impl Spec {
    fn from_dict(spec: &Bound<'_, PyDict>) -> PyResult<Self> {
        let get = |name: &str| -> PyResult<Bound<'_, PyAny>> {
            spec.get_item(name)?.ok_or_else(|| {
                PyKeyError::new_err(format!("SchedulerCore spec is missing {name:?}"))
            })
        };
        let mut effect_types = Vec::with_capacity(KINDS.len());
        let mut effect_type_ptrs = Vec::with_capacity(KINDS.len());
        for (_, name) in KINDS {
            let ty = get(name)?.cast_into::<PyType>()?;
            effect_type_ptrs.push(ty.as_ptr() as usize);
            effect_types.push(ty.unbind());
        }
        Ok(Self {
            effect_types,
            effect_type_ptrs,
            task_cls: get("Task")?.unbind(),
            future_cls: get("Future")?.unbind(),
            promise_cls: get("Promise")?.unbind(),
            external_promise_cls: get("ExternalPromise")?.unbind(),
            semaphore_cls: get("Semaphore")?.unbind(),
            task_cancelled_error: get("TaskCancelledError")?.unbind(),
            callback_error_cls: get("ExternalPromiseCancelCallbackError")?.unbind(),
            deadlock_error_cls: get("SchedulerDeadlockError")?.unbind(),
            not_a_waitable: get("not_a_waitable")?.unbind(),
            enrich_traceback: get("enrich_exception_traceback")?.unbind(),
            describe_unretrieved_exception: get("describe_unretrieved_exception")?.unbind(),
            drop_waiter_frames: get("drop_waiter_frames")?.unbind(),
            logger: get("logger")?.unbind(),
            external_wake_of: get("external_wake_of")?.unbind(),
            external_wait_is_stall: get("external_wait_is_stall")?.unbind(),
            stall_waiters_digest: get("stall_waiters_digest")?.unbind(),
            module: get("module")?.unbind(),
            trace: get("trace")?.unbind(),
            trace_step_boundary: get("trace_step_boundary")?.unbind(),
            trace_run: get("trace_run")?.extract()?,
            check_step_budget: get("check_step_budget")?.unbind(),
            priority_idle: get("PRIORITY_IDLE")?.extract()?,
            priority_external_wait: get("PRIORITY_EXTERNAL_WAIT")?.extract()?,
            priority_normal: get("PRIORITY_NORMAL")?.extract()?,
            handle_sweep_interval: get("HANDLE_SWEEP_INTERVAL")?.extract()?,
            idle_sweep_rows_per_id: get("IDLE_SWEEP_ROWS_PER_ID")?.extract()?,
            handle_refs_prune_min: get("HANDLE_REFS_PRUNE_MIN")?.extract()?,
            unretrieved_exceptions_named: get("UNRETRIEVED_EXCEPTIONS_NAMED")?.extract()?,
            claimed_marks_compact_min: get("CLAIMED_MARKS_COMPACT_MIN")?.extract()?,
            index_self_check: get("INDEX_SELF_CHECK")?.extract()?,
            index_drift_error_cls: get("SchedulerIndexDriftError")?.unbind(),
        })
    }

    fn cancelled_error(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(self.task_cancelled_error.bind(py).call_python(())?.unbind())
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum WKind {
    Task,
    Promise,
}

impl WKind {
    fn name(self) -> &'static str {
        match self {
            WKind::Task => "task",
            WKind::Promise => "promise",
        }
    }
}

/// A waitable key — the Python version's `("task", tid)` / `("promise", pid)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct WKey {
    kind: WKind,
    id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Pending,
    Running,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    fn is_terminal(self) -> bool {
        matches!(self, Status::Completed | Status::Failed | Status::Cancelled)
    }

    fn name(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Running => "running",
            Status::Cancelling => "cancelling",
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }
}

struct TaskEntry {
    status: Status,
    result: Option<Py<PyAny>>,
    program: Option<Py<PyAny>>,
    priority: i64,
    daemon: bool,
    inner_boundaries: Option<Vec<(BoundaryKind, CallableRef)>>,
    /// `None` once released (`_release_task_refs`); the Python version then
    /// reads the missing key as `""`.
    spawn_site: Option<Option<String>>,
    /// A `Cancelled` task nothing can re-read any more (the Python version's
    /// `settled`): it ran to its `TaskCompleted` after
    /// the Cancel, or it never started and `pick_next` skipped its start, or
    /// a Discard dropped the continuation the scheduler held. The sweep
    /// removes a `Cancelled` task only once it is settled — a task dropped by
    /// the Cancel fallback (continuation not held by the scheduler) may still
    /// run to its `TaskCompleted`, which reads this entry.
    settled: bool,
    /// What the never-retrieved warning names the task's program by (the
    /// Python version's `definition` — `_program_definition`): the function a
    /// `@do` call runs, else the program's type. `None` once released.
    definition: Option<Py<PyAny>>,
    /// A Wait, Gather, Race, Cancel or Discard was given the task (the Python
    /// version's `retrieved`): its outcome is claimed.
    retrieved: bool,
    /// The description of the exception the task failed with while nothing
    /// had claimed its outcome (the Python version's `unretrieved`); cleared
    /// when something claims it later.
    unretrieved: Option<String>,
    /// The traceback the error had when the task failed (the Python version's
    /// `frames_kept_from`): the frames before it in the error's traceback are
    /// the waiters' (`queue_waiter_frames`).
    frames_kept_from: Option<Py<PyAny>>,
    /// How many `shielded` regions the task is inside (the Python version's
    /// `shield`): a Cancel throws nothing into it and its waits do not raise
    /// the cancellation while this is above 0.
    shield: u32,
}

struct PromiseEntry {
    status: Status,
    result: Option<Py<PyAny>>,
    /// The traceback the error had when the promise failed (see `TaskEntry`).
    frames_kept_from: Option<Py<PyAny>>,
    external: bool,
    /// How an external promise is known to wake the scheduler — the Python
    /// `_ClockWake` / `_WatchedWake` that `external_wake_of` made from the
    /// `CreateExternalPromise` (#765); `None` =
    /// open-ended. Judged by `external_wait_is_stall` (invariant S1).
    wake: Option<Py<PyAny>>,
    cancel_callbacks: Option<Vec<Py<PyAny>>>,
}

struct SemEntry {
    permits: i64,
    max_permits: i64,
    waiters: VecDeque<(Owner, KRef)>,
    /// Diagnostics-only permit holders (#495c); `None` = root.
    holders: Vec<Owner>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GroupKind {
    Gather,
    Race,
}

/// A Gather / Race registration shared by the waiter entries of every key it
/// waits on (the Python version's `gather_state` / `race_state` dict). Removed
/// from `State::groups` when resolved; a missing group reads as resolved.
struct Group {
    owner: Owner,
    waiter_k: KRef,
    keys: Vec<WKey>,
    pending_keys: Vec<WKey>,
    remaining: usize,
}

enum WaiterEntry {
    Wait {
        owner: Owner,
        k: KRef,
        wake_priority: Option<i64>,
    },
    WaitExternal {
        owner: Owner,
        k: KRef,
        claimed: Claim,
        wake_priority: Option<i64>,
    },
    Group {
        kind: GroupKind,
        owner: Owner,
        group: u64,
        claimed: Option<Claim>,
    },
}

impl WaiterEntry {
    fn owner(&self) -> Owner {
        match self {
            WaiterEntry::Wait { owner, .. }
            | WaiterEntry::WaitExternal { owner, .. }
            | WaiterEntry::Group { owner, .. } => *owner,
        }
    }

    fn type_name(&self) -> &'static str {
        match self {
            WaiterEntry::Wait { .. } => "wait",
            WaiterEntry::WaitExternal { .. } => "wait_external",
            WaiterEntry::Group {
                kind: GroupKind::Gather,
                ..
            } => "gather",
            WaiterEntry::Group {
                kind: GroupKind::Race,
                ..
            } => "race",
        }
    }
}

enum ReadyEntry {
    New {
        tid: Tid,
    },
    Resume {
        owner: Owner,
        k: KRef,
        value: Py<PyAny>,
    },
    Raise {
        owner: Owner,
        k: KRef,
        error: Py<PyAny>,
    },
    SemResume {
        owner: Owner,
        k: KRef,
        sid: u64,
    },
    /// External-wait placeholder (#490/#505). Never resumes anything.
    WaitExternal {
        owner: Owner,
        wk: WKey,
        claimed: Claim,
    },
}

impl ReadyEntry {
    /// The task the entry starts or resumes (the Python version's `entry[1]`;
    /// `None` = the root body).
    fn owner(&self) -> Owner {
        match self {
            ReadyEntry::New { tid } => Some(*tid),
            ReadyEntry::Resume { owner, .. }
            | ReadyEntry::Raise { owner, .. }
            | ReadyEntry::SemResume { owner, .. }
            | ReadyEntry::WaitExternal { owner, .. } => *owner,
        }
    }
}

/// How a ready entry came to be queued — the Python version's `wake_of_seq`
/// values, kept only while a trace sink is installed. An entry queued with no
/// sink has none ("untracked").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wake {
    /// A spawned task's start.
    New,
    /// An external-wait placeholder.
    Placeholder,
    /// Queued by the scheduler's own work.
    Internal,
    /// Woken by the drained completion of the external promise `pid`.
    External(u64),
}

/// The `wake` of an event: the name the Python version gives the wake.
fn wake_name(wake: Option<Wake>) -> &'static str {
    match wake {
        None => "untracked",
        Some(Wake::New) => "new",
        Some(Wake::Placeholder) => "placeholder",
        Some(Wake::Internal) => "internal",
        Some(Wake::External(_)) => "external",
    }
}

/// The `pid` of an event: the external promise whose completion woke the entry.
fn wake_pid(wake: Option<Wake>) -> Option<u64> {
    match wake {
        Some(Wake::External(pid)) => Some(pid),
        None | Some(Wake::New) | Some(Wake::Placeholder) | Some(Wake::Internal) => None,
    }
}

/// A ready-heap item: the Python version's `(-priority, seq, entry)` tuple.
struct HeapItem {
    neg_priority: i64,
    seq: u64,
    entry: ReadyEntry,
}

impl HeapItem {
    fn lt(&self, other: &HeapItem) -> bool {
        (self.neg_priority, self.seq) < (other.neg_priority, other.seq)
    }
}

/// A port of CPython's `heapq` (push / pop / heapify use the same sift
/// algorithms), so the heap array has exactly the layout the Python version
/// has — the diagnostics that list heap entries in array order match.
mod heapq {
    use super::HeapItem;

    fn sift_down(heap: &mut [HeapItem], startpos: usize, mut pos: usize) {
        while pos > startpos {
            let parentpos = (pos - 1) >> 1;
            if heap[pos].lt(&heap[parentpos]) {
                heap.swap(pos, parentpos);
                pos = parentpos;
                continue;
            }
            break;
        }
    }

    fn sift_up(heap: &mut [HeapItem], mut pos: usize) {
        let endpos = heap.len();
        let startpos = pos;
        let mut childpos = 2 * pos + 1;
        while childpos < endpos {
            let rightpos = childpos + 1;
            if rightpos < endpos && !heap[childpos].lt(&heap[rightpos]) {
                childpos = rightpos;
            }
            heap.swap(pos, childpos);
            pos = childpos;
            childpos = 2 * pos + 1;
        }
        sift_down(heap, startpos, pos);
    }

    pub(super) fn push(heap: &mut Vec<HeapItem>, item: HeapItem) {
        heap.push(item);
        let last = heap.len() - 1;
        sift_down(heap, 0, last);
    }

    pub(super) fn pop(heap: &mut Vec<HeapItem>) -> Option<HeapItem> {
        let last = heap.pop()?;
        if heap.is_empty() {
            return Some(last);
        }
        let first = std::mem::replace(&mut heap[0], last);
        sift_up(heap, 0);
        Some(first)
    }

    pub(super) fn heapify(heap: &mut [HeapItem]) {
        let n = heap.len();
        for i in (0..n / 2).rev() {
            sift_up(heap, i);
        }
    }
}

/// An insertion-ordered map (the Python version iterates `waiters`, a dict,
/// in insertion order; a popped and re-added key moves to the end).
struct OrderedMap<V> {
    map: HashMap<WKey, (u64, V)>,
    order: BTreeMap<u64, WKey>,
    next: u64,
}

impl<V> OrderedMap<V> {
    fn new() -> Self {
        Self {
            map: HashMap::default(),
            order: BTreeMap::new(),
            next: 0,
        }
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn contains_key(&self, key: &WKey) -> bool {
        self.map.contains_key(key)
    }

    fn get(&self, key: &WKey) -> Option<&V> {
        self.map.get(key).map(|(_, v)| v)
    }

    fn get_mut(&mut self, key: &WKey) -> Option<&mut V> {
        self.map.get_mut(key).map(|(_, v)| v)
    }

    fn get_or_insert_with(&mut self, key: WKey, make: impl FnOnce() -> V) -> &mut V {
        if !self.map.contains_key(&key) {
            let seq = self.next;
            self.next += 1;
            self.order.insert(seq, key);
            self.map.insert(key, (seq, make()));
        }
        &mut self.map.get_mut(&key).expect("just inserted").1
    }

    fn remove(&mut self, key: &WKey) -> Option<V> {
        let (seq, value) = self.map.remove(key)?;
        self.order.remove(&seq);
        Some(value)
    }

    /// The insertion number of `key` (its place in the iteration order).
    fn seq_of(&self, key: &WKey) -> Option<u64> {
        self.map.get(key).map(|(seq, _)| *seq)
    }

    fn iter(&self) -> impl Iterator<Item = (&WKey, &V)> {
        self.order
            .values()
            .map(move |key| (key, &self.map.get(key).expect("ordered key present").1))
    }
}

struct State {
    next_id: u64,
    /// `next_id` when the last terminal-entry sweep ran (the idle sweep's
    /// ratio, `IDLE_SWEEP_ROWS_PER_ID`).
    swept_at_id: u64,
    insertion_seq: u64,
    next_k: u64,
    tasks: HashMap<Tid, TaskEntry>,
    promises: HashMap<u64, PromiseEntry>,
    /// Never swept; ids grow, so the BTreeMap order is insertion order.
    semaphores: BTreeMap<u64, SemEntry>,
    /// Moved only through `park_waiter` / `unpark_key` / `unpark_at` /
    /// `withdraw_group_at`, which keep `parked_keys_of` in step.
    waiters: OrderedMap<Vec<WaiterEntry>>,
    /// The reverse index of `waiters`: owner → {key: how many of the owner's
    /// entries are under it}, so a Cancel reads the keys its task is parked
    /// on instead of walking every waiter.
    parked_keys_of: HashMap<Owner, HashMap<WKey, usize>>,
    /// Moved only through `ready_push` / `ready_pop` / `ready_remove_at` /
    /// `drop_claimed_marks`, which keep the counts below in step.
    ready: Vec<HeapItem>,
    /// The live runnable entries (new / resume / raise / sem_resume whose
    /// owner is not cancelled) in `ready`: by owner, in all, and those not
    /// owned by a daemon — `has_live_ready_entry` reads the counts instead of
    /// walking the heap. `finish_cancelled` uncounts the owner's entries:
    /// cancelled is terminal, so an owner's entries are all counted or none.
    /// Each owner keeps whether it is a daemon as its entries were counted.
    live_ready_of: HashMap<Owner, (usize, bool)>,
    live_ready: usize,
    live_ready_non_daemon: usize,
    /// The resume / raise / sem_resume entries in `ready` by owner, so a
    /// Cancel walks the heap only when its task has one queued.
    queued_conts_of: HashMap<Owner, usize>,
    /// Claimed external-wait placeholders still in `ready` (dead entries
    /// `pick_next` would only pop and skip — popped only when no NORMAL work
    /// is queued, so a claim takes them out once they are many).
    claimed_marks_in_ready: usize,
    handle_refs: HashMap<WKey, Vec<Py<PyWeakrefReference>>>,
    handle_prune_at: HashMap<WKey, usize>,
    conts: HashMap<KRef, Continuation>,
    groups: HashMap<u64, Group>,
    next_group: u64,
    /// Continuations and Python objects the scheduler lets go of while it
    /// holds its lock. Dropping a continuation can finalize suspended
    /// generators (running their `finally` blocks), which must not happen
    /// while the lock is held; they are dropped after it is released.
    graveyard_conts: Vec<Continuation>,
    graveyard_objs: Vec<Py<PyAny>>,
    /// Failed entries' errors, each with the traceback it failed with, whose
    /// waiter frames `drop_waiter_frames` lets go of after the lock is
    /// released (`queue_waiter_frames`).
    graveyard_waiter_frames: Vec<(Py<PyAny>, Py<PyAny>)>,
    /// Never-retrieved task exceptions of entries the #502 sweep deleted (the
    /// Python version's `unretrieved_swept`): at most
    /// `unretrieved_exceptions_named` descriptions, and how many there were.
    unretrieved_swept: Vec<String>,
    unretrieved_swept_count: usize,
    /// The measurement hook, written only while a sink is installed: the wake
    /// of each queued entry by its seq (the Python version's `wake_of_seq`),
    /// the wake an entry queued now gets (`wake_context` — External while a
    /// drained completion wakes its waiters), and the start of the run's
    /// current step (`step_start`: what `_trace_step_boundary` answered).
    wake_of_seq: HashMap<u64, Wake>,
    wake_context: Wake,
    step_start: Option<Py<PyAny>>,
    /// A KeyboardInterrupt (or another BaseException that is not an
    /// Exception) the sink raised at an event site, kept until `handle`
    /// throws it at the next resumed task (`trace_failed`).
    trace_interrupt: Option<Py<PyAny>>,
}

impl State {
    fn new() -> Self {
        Self {
            next_id: 0,
            swept_at_id: 0,
            insertion_seq: 0,
            next_k: 0,
            tasks: HashMap::default(),
            promises: HashMap::default(),
            semaphores: BTreeMap::new(),
            waiters: OrderedMap::new(),
            parked_keys_of: HashMap::default(),
            ready: Vec::new(),
            live_ready_of: HashMap::default(),
            live_ready: 0,
            live_ready_non_daemon: 0,
            queued_conts_of: HashMap::default(),
            claimed_marks_in_ready: 0,
            handle_refs: HashMap::default(),
            handle_prune_at: HashMap::default(),
            conts: HashMap::default(),
            groups: HashMap::default(),
            next_group: 0,
            graveyard_conts: Vec::new(),
            graveyard_objs: Vec::new(),
            graveyard_waiter_frames: Vec::new(),
            unretrieved_swept: Vec::new(),
            unretrieved_swept_count: 0,
            wake_of_seq: HashMap::default(),
            wake_context: Wake::Internal,
            step_start: None,
            trace_interrupt: None,
        }
    }
}

// ---------------------------------------------------------------------------
// The measurement hook (`set_scheduler_trace`)
// ---------------------------------------------------------------------------

/// Whether a `set_scheduler_trace` sink is installed in this process — the
/// Python module's `_trace_sink is not None`, switched together with it by
/// `set_scheduler_trace`. With no sink every event site reads only this flag:
/// no dict, no clock, no Python call.
static TRACE_INSTALLED: AtomicBool = AtomicBool::new(false);

fn traced() -> bool {
    TRACE_INSTALLED.load(Ordering::Relaxed)
}

/// Switch the flag: called by `set_scheduler_trace` (with the sink it
/// installs (`True`) or removes (`False`)) and by the effect
/// `SetSchedulerTraceInstalled`'s handler only.
#[pyfunction]
#[pyo3(name = "_set_scheduler_trace_installed")]
fn set_scheduler_trace_installed(installed: bool) {
    TRACE_INSTALLED.store(installed, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// The step budget (`arm_step_budget`, #3143)
// ---------------------------------------------------------------------------

/// Whether a step budget is armed in this process — the Python module's
/// `_armed_step_budget is not None`, switched together with it by
/// `arm_step_budget` / `disarm_step_budget`. With no budget each wake reads
/// only this flag: the step count is never read.
static STEP_BUDGET_ARMED: AtomicBool = AtomicBool::new(false);

fn step_budget_armed() -> bool {
    STEP_BUDGET_ARMED.load(Ordering::Relaxed)
}

/// Switch the flag: called by `arm_step_budget` (`True`) and
/// `disarm_step_budget` (`False`), and by the effect
/// `SetSchedulerStepBudgetArmed`'s handler only.
#[pyfunction]
#[pyo3(name = "_set_scheduler_step_budget_armed")]
fn set_scheduler_step_budget_armed(armed: bool) {
    STEP_BUDGET_ARMED.store(armed, Ordering::Relaxed);
}

// ---------------------------------------------------------------------------
// The scan counts (`_vm_scan_counts` — the effect `ReadVmScanCounts`)
// ---------------------------------------------------------------------------

/// What a scheduler scan walks. Every place that looks at entries of a
/// structure one by one (instead of reading an index or a count) adds the
/// entries it looked at, so a test can judge by a load-independent count
/// whether one step's work grows with the tasks parked elsewhere.
#[derive(Clone, Copy)]
enum Scan {
    /// Ready-heap entries looked at, or popped only to be skipped.
    Ready,
    /// `waiters` keys and entries looked at.
    Waiters,
    /// Semaphore wait-queue entries looked at.
    SemaphoreWaiters,
    /// The terminal-entry sweep (#502) — every HANDLE_SWEEP_INTERVAL ids, so
    /// amortized by design; kept apart from the per-step scans.
    Sweep,
}

const SCANS: [(Scan, &str); 4] = [
    (Scan::Ready, "ready"),
    (Scan::Waiters, "waiters"),
    (Scan::SemaphoreWaiters, "semaphore_waiters"),
    (Scan::Sweep, "sweep"),
];

static SCAN_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Add `entries` looked at by one scan of `scan` (one Relaxed add per scan).
fn record_scan(scan: Scan, entries: usize) {
    if entries != 0 {
        SCAN_COUNTS[scan as usize].fetch_add(entries as u64, Ordering::Relaxed);
    }
}

/// The cumulative scan counts of every scheduler run in this process, by
/// name — never decreasing; a test reads them before and after.
pub(crate) fn scan_counts() -> Vec<(&'static str, u64)> {
    SCANS
        .iter()
        .map(|(scan, name)| (*name, SCAN_COUNTS[*scan as usize].load(Ordering::Relaxed)))
        .collect()
}

// ---------------------------------------------------------------------------
// External completion queue (thread-safe)
// ---------------------------------------------------------------------------

enum Settle {
    Complete,
    Fail,
}

struct ExternalQueue {
    items: Mutex<VecDeque<(Settle, u64, Py<PyAny>)>>,
    ready: Condvar,
    len: AtomicUsize,
}

impl ExternalQueue {
    fn new() -> Self {
        Self {
            items: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
            len: AtomicUsize::new(0),
        }
    }

    fn put(&self, item: (Settle, u64, Py<PyAny>)) {
        let mut items = self.items.lock().expect("external queue lock poisoned");
        items.push_back(item);
        self.len.store(items.len(), Ordering::Release);
        self.ready.notify_all();
    }

    fn try_pop(&self) -> Option<(Settle, u64, Py<PyAny>)> {
        if self.len.load(Ordering::Acquire) == 0 {
            return None;
        }
        let mut items = self.items.lock().expect("external queue lock poisoned");
        let item = items.pop_front();
        self.len.store(items.len(), Ordering::Release);
        item
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<(Settle, u64, Py<PyAny>)> {
        let items = self.items.lock().expect("external queue lock poisoned");
        let (mut items, _) = self
            .ready
            .wait_timeout_while(items, timeout, |items| items.is_empty())
            .expect("external queue lock poisoned");
        let item = items.pop_front();
        self.len.store(items.len(), Ordering::Release);
        item
    }
}

/// The thread-safe queue `ExternalPromise.complete()/fail()` put into.
#[pyclass(name = "SchedulerExternalQueue", module = "doeff_vm.doeff_vm", frozen)]
pub struct PyExternalQueue {
    inner: Arc<ExternalQueue>,
}

#[pymethods]
impl PyExternalQueue {
    /// `put(("complete" | "fail", promise_id, value))` — the shape
    /// `ExternalPromise` puts into the Python version's `queue.Queue`.
    fn put(&self, item: &Bound<'_, PyTuple>) -> PyResult<()> {
        let (action, pid, value): (String, u64, Py<PyAny>) = item.extract()?;
        let settle = if action == "complete" {
            Settle::Complete
        } else {
            Settle::Fail
        };
        self.inner.put((settle, pid, value));
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Core
// ---------------------------------------------------------------------------

pub struct Core {
    spec: Spec,
    state: Mutex<State>,
    external: Arc<ExternalQueue>,
    /// Thread currently inside the scheduler (0 = none): a Python callback
    /// that re-enters the scheduler from that thread is refused instead of
    /// deadlocking on `state`.
    owner_thread: AtomicU64,
    /// Effect type → kind, for effects whose exact type is not one of the
    /// scheduler classes (subclasses and every effect the scheduler passes on).
    type_cache: Mutex<HashMap<usize, (Py<PyType>, Option<Kind>)>>,
    registrar: Mutex<Option<Py<PyAny>>>,
    cancel_binder: Mutex<Option<Py<PyAny>>>,
    queue_obj: Mutex<Option<Py<PyAny>>>,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SchedulerCore")
    }
}

fn thread_token() -> u64 {
    thread_local! {
        static TOKEN: u64 = {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            NEXT.fetch_add(1, Ordering::Relaxed)
        };
    }
    TOKEN.with(|t| *t)
}

/// What a dispatched effect asks the VM to do next.
enum Outcome {
    Ctrl(DoCtrl),
    /// Cancel finished its state change; the `on_cancel` callbacks of the
    /// abandoned external promises must run (outside the scheduler lock)
    /// before the Cancel caller is resumed.
    CancelCallbacks {
        k: KRef,
        callbacks: Vec<Py<PyAny>>,
    },
    /// A cancelled task reached a wait (`recancel_at_wait`): the `on_cancel`
    /// callbacks of the external promises it was about to wait on run
    /// (outside the scheduler lock), then `error` is thrown at its yield.
    RecancelCallbacks {
        k: KRef,
        callbacks: Vec<Py<PyAny>>,
        tid: Owner,
        error: Py<PyAny>,
    },
}

/// The scheduler's lock, held by the thread `owner_thread` names for as long
/// as this lives.
struct StateGuard<'a> {
    owner_thread: &'a AtomicU64,
    state: MutexGuard<'a, State>,
}

impl<'a> StateGuard<'a> {
    /// The guard of a state this thread has just locked.
    fn of_this_thread(owner_thread: &'a AtomicU64, state: MutexGuard<'a, State>) -> Self {
        owner_thread.store(thread_token(), Ordering::Release);
        Self {
            owner_thread,
            state,
        }
    }
}

impl Drop for StateGuard<'_> {
    /// Notes that no thread owns the lock.
    fn drop(&mut self) {
        self.owner_thread.store(0, Ordering::Release);
    }
}

struct Locked<'a> {
    core: &'a Arc<Core>,
    /// None only while a `Released` lives.
    guard: Option<StateGuard<'a>>,
}

const GUARD_HELD: &str = "the scheduler state is read only while its lock is held";

impl<'a> Locked<'a> {
    /// The scheduler's lock let go of until the answer is dropped, as a
    /// condition variable does for its wait: another thread may read
    /// `promise.future` or register `on_cancel` meanwhile, so what was read
    /// from the state before may be out of date after.
    fn release<'l, 'py>(&'l mut self, py: Python<'py>) -> Released<'l, 'a, 'py> {
        self.guard = None;
        Released { locked: self, py }
    }
}

/// The scheduler while it does not hold its lock.
struct Released<'l, 'a, 'py> {
    locked: &'l mut Locked<'a>,
    py: Python<'py>,
}

impl Released<'_, '_, '_> {
    /// Block up to `timeout` for one external completion, running the Python
    /// signal handlers between slices of at most `SIGNAL_CHECK_SLICE`. The
    /// Python version blocks in `SimpleQueue.get`, which a signal interrupts on
    /// the main thread: a stop signal's handler (stop_signal_handlers'
    /// StopBox.receive) runs at once and completes an ExternalPromise into this
    /// queue. Blocking the whole interval in a Rust wait instead held SIGTERM's
    /// handler back for up to EXTERNAL_STALL_LOG_INTERVAL_SECONDS (30 s): a
    /// process waiting on an external completion did not stop on SIGTERM
    ///. `check_signals` is a no-op off the main
    /// thread; an error a handler raises propagates.
    fn pop_external_within(&self, timeout: Duration) -> PyResult<Option<(Settle, u64, Py<PyAny>)>> {
        let deadline = Instant::now() + timeout;
        let queue = &self.locked.core.external;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            let slice = (deadline - now).min(SIGNAL_CHECK_SLICE);
            if let Some(item) = self.py.detach(|| queue.pop_timeout(slice)) {
                return Ok(Some(item));
            }
            self.py.check_signals()?;
        }
    }
}

impl Drop for Released<'_, '_, '_> {
    /// Takes the scheduler's lock again.
    fn drop(&mut self) {
        self.locked.guard = Some(self.locked.core.guard(self.py));
    }
}

/// What the scheduler let go of while it held its lock (`take_graveyard`),
/// let go of when this is dropped — after the lock is released.
struct Graveyard {
    conts: Vec<Continuation>,
    objs: Vec<Py<PyAny>>,
    /// Failed entries' errors and the traceback each failed with
    /// (`queue_waiter_frames`): `drop_waiter_frames` (set when there are
    /// any) is called on each when this is dropped.
    waiter_frames: Vec<(Py<PyAny>, Py<PyAny>)>,
    drop_waiter_frames: Option<Py<PyAny>>,
}

impl Drop for Graveyard {
    fn drop(&mut self) {
        if let Some(drop_waiter_frames) = self.drop_waiter_frames.take() {
            let waiter_frames = std::mem::take(&mut self.waiter_frames);
            Python::attach(|py| {
                let drop_waiter_frames = drop_waiter_frames.bind(py);
                for (error, kept_from) in waiter_frames {
                    if let Err(err) = drop_waiter_frames.call_python((error, kept_from)) {
                        err.write_unraisable(py, None);
                    }
                }
            });
        }
        drop(std::mem::take(&mut self.conts));
        drop(std::mem::take(&mut self.objs));
    }
}

/// The traceback `error` has as it fails, kept as the entry's
/// `frames_kept_from`: the Python version's `getattr(error, "__traceback__",
/// None)` — None for a failure value that is no exception.
fn traceback_at_failure(py: Python<'_>, error: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
    let traceback = error.getattr_opt(pyo3::intern!(py, "__traceback__"))?;
    Ok(traceback.map_or_else(|| py.None(), Bound::unbind))
}

impl Core {
    /// The scheduler's lock, waited for without the GIL: its owner may need the
    /// GIL to go on.
    fn guard<'a>(&'a self, py: Python<'_>) -> StateGuard<'a> {
        let state = self.state.lock_py_attached(py);
        StateGuard::of_this_thread(
            &self.owner_thread,
            state.expect("scheduler state lock poisoned"),
        )
    }

    fn lock<'a>(self: &'a Arc<Self>, py: Python<'_>) -> PyResult<Locked<'a>> {
        let me = thread_token();
        if self.owner_thread.load(Ordering::Acquire) == me {
            return Err(PyRuntimeError::new_err(
                "the scheduler was re-entered from its own dispatch (a callback \
                 touched scheduler state while the scheduler was running)",
            ));
        }
        Ok(Locked {
            core: self,
            guard: Some(self.guard(py)),
        })
    }

    fn kind_of(&self, effect: &PyShared) -> Option<Kind> {
        // SAFETY: `effect` holds a strong reference, so the object and its
        // type are alive; reading `ob_type` needs no attached thread state.
        let tp = unsafe { pyo3::ffi::Py_TYPE(effect.inner().as_ptr()) } as usize;
        if let Some(index) = self.spec.effect_type_ptrs.iter().position(|p| *p == tp) {
            return Some(KINDS[index].0);
        }
        if let Some((_, kind)) = self
            .type_cache
            .lock()
            .expect("type cache lock poisoned")
            .get(&tp)
        {
            return *kind;
        }
        Python::attach(|py| {
            let obj = effect.bind(py);
            let mut found = None;
            for (index, ty) in self.spec.effect_types.iter().enumerate() {
                if obj.is_instance(ty.bind(py)).unwrap_or(false) {
                    found = Some(KINDS[index].0);
                    break;
                }
            }
            let ty = obj.get_type().unbind();
            self.type_cache
                .lock()
                .expect("type cache lock poisoned")
                .insert(tp, (ty, found));
            found
        })
    }

    fn registrar(self: &Arc<Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let mut slot = self.registrar.lock().expect("registrar lock poisoned");
        if let Some(obj) = slot.as_ref() {
            return Ok(obj.clone_ref(py));
        }
        let obj = Py::new(
            py,
            HandleRegistrar {
                core: Arc::downgrade(self),
            },
        )?
        .into_any();
        *slot = Some(obj.clone_ref(py));
        Ok(obj)
    }

    fn cancel_binder(self: &Arc<Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let mut slot = self.cancel_binder.lock().expect("binder lock poisoned");
        if let Some(obj) = slot.as_ref() {
            return Ok(obj.clone_ref(py));
        }
        let obj = Py::new(
            py,
            CancelBinder {
                core: Arc::downgrade(self),
            },
        )?
        .into_any();
        *slot = Some(obj.clone_ref(py));
        Ok(obj)
    }

    fn queue_obj(self: &Arc<Self>, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let mut slot = self.queue_obj.lock().expect("queue lock poisoned");
        if let Some(obj) = slot.as_ref() {
            return Ok(obj.clone_ref(py));
        }
        let obj = Py::new(
            py,
            PyExternalQueue {
                inner: self.external.clone(),
            },
        )?
        .into_any();
        *slot = Some(obj.clone_ref(py));
        Ok(obj)
    }

    fn handler(self: &Arc<Self>, tid: Owner) -> CallableRef {
        Arc::new(SchedulerHandler {
            core: self.clone(),
            tid,
        })
    }

    /// `call_handler` of every scheduler prompt.
    fn handle(self: &Arc<Self>, tid: Owner, effect: Value, k: Value) -> Result<DoCtrl, VMError> {
        let Value::Continuation(k) = k else {
            return Err(VMError::internal("scheduler: expected a continuation"));
        };
        let Value::Opaque(effect) = effect else {
            // Not a Python effect: the scheduler never accepts it.
            return Err(VMError::internal("scheduler: effect is not a Python object"));
        };
        let Some(kind) = self.kind_of(&effect) else {
            return Err(VMError::internal(
                "scheduler: dispatched an effect it does not accept",
            ));
        };
        Python::attach(|py| {
            let mut locked = match self.lock(py) {
                Ok(locked) => locked,
                Err(err) => {
                    return Ok(DoCtrl::ResumeThrow {
                        k,
                        exception: exception_value(py, err),
                    })
                }
            };
            if traced() {
                locked.trace_task_leave(py, tid, effect.bind(py));
            }
            let kref = locked.store_k(k);
            let outcome = locked.dispatch(py, tid, kind, effect.bind(py), kref);
            let result = match outcome {
                Ok(Outcome::Ctrl(ctrl)) => Ok(ctrl),
                Ok(Outcome::CancelCallbacks { k, callbacks }) => {
                    let k = locked.take_k(k);
                    let interrupt = locked.trace_interrupt.take();
                    let graveyard = locked.take_graveyard();
                    drop(locked);
                    drop(graveyard);
                    let resumed = Ok(finish_cancel(py, &self.spec, k, callbacks));
                    return self.deliver_trace_interrupt(py, resumed, interrupt);
                }
                Ok(Outcome::RecancelCallbacks {
                    k,
                    callbacks,
                    tid,
                    error,
                }) => {
                    let k = locked.take_k(k);
                    let interrupt = locked.trace_interrupt.take();
                    let graveyard = locked.take_graveyard();
                    drop(locked);
                    drop(graveyard);
                    let thrown = Ok(finish_recancel(py, &self.spec, k, callbacks, tid, error));
                    return self.deliver_trace_interrupt(py, thrown, interrupt);
                }
                Err(err) => {
                    let exception = exception_value(py, err);
                    match locked.take_k(kref) {
                        Some(k) => Ok(DoCtrl::ResumeThrow { k, exception }),
                        None => Err(VMError::uncaught_exception(exception)),
                    }
                }
            };
            let interrupt = locked.trace_interrupt.take();
            let graveyard = locked.take_graveyard();
            drop(locked);
            drop(graveyard);
            self.deliver_trace_interrupt(py, result, interrupt)
        })
    }

    /// Throw a KeyboardInterrupt the sink raised at an event site
    /// (`trace_failed`) at the yield of the task this dispatch resumes. A
    /// dispatch that resumes no task (a task start, the end of the run) keeps
    /// it for the next one.
    fn deliver_trace_interrupt(
        self: &Arc<Self>,
        py: Python<'_>,
        result: Result<DoCtrl, VMError>,
        interrupt: Option<Py<PyAny>>,
    ) -> Result<DoCtrl, VMError> {
        let Some(interrupt) = interrupt else {
            return result;
        };
        if let Ok(DoCtrl::Resume { k, .. } | DoCtrl::ResumeThrow { k, .. }) = result {
            return Ok(DoCtrl::ResumeThrow {
                k,
                exception: Value::Opaque(PyShared::new(interrupt)),
            });
        }
        if let Ok(mut locked) = self.lock(py) {
            locked.trace_interrupt.get_or_insert(interrupt);
        }
        result
    }

    /// An effect the scheduler passes on (`accepts` declines it) while a trace
    /// sink is installed. The Python version's handler sees every effect at its
    /// prompt: it emits task-leave and drains the external completions before
    /// its `yield Pass(effect, k)`. This does the same, in the same order, so
    /// both versions emit the same events; the VM then reperforms the effect
    /// from the prompt's parent, as for every effect `accepts` declines. A
    /// failed drain has no performing continuation to be thrown into here
    /// (`trace_failed` takes it).
    fn trace_passed(self: &Arc<Self>, tid: Owner, effect: &PyShared) {
        Python::attach(|py| {
            // Held by this thread: the scheduler is inside its own dispatch, which
            // performs no effect through its prompt — there is no step to end.
            let Ok(mut locked) = self.lock(py) else {
                return;
            };
            locked.trace_task_leave(py, tid, effect.bind(py));
            if let Err(err) = locked.drain(py) {
                locked.trace_failed(py, err);
            }
            let graveyard = locked.take_graveyard();
            drop(locked);
            drop(graveyard);
        })
    }
}

/// Run the `on_cancel` callbacks of the abandoned external promises and
/// resume the Cancel caller (the tail of the Python version's Cancel branch).
fn finish_cancel(
    py: Python<'_>,
    spec: &Spec,
    k: Option<Continuation>,
    callbacks: Vec<Py<PyAny>>,
) -> DoCtrl {
    let mut errors: Vec<Py<PyAny>> = Vec::new();
    for callback in callbacks {
        if let Err(err) = callback.bind(py).call_python(()) {
            if err.is_instance_of::<PyException>(py) {
                errors.push(raised_object(py, &err));
            } else {
                // A BaseException (KeyboardInterrupt, ...) escapes the Python
                // version's `except Exception` too: it propagates from the
                // Cancel dispatch into the Cancel caller.
                return throw_or_empty(k, raised_object(py, &err));
            }
        }
    }
    let k = k.unwrap_or_else(Continuation::empty);
    if errors.is_empty() {
        return DoCtrl::Resume {
            k,
            value: Value::None,
        };
    }
    let exception = (|| -> PyResult<Py<PyAny>> {
        let list = PyList::new(py, errors.iter().map(|e| e.bind(py)))?;
        let error = spec.callback_error_cls.bind(py).call_python((list,))?;
        error.setattr("__cause__", errors[0].bind(py))?;
        Ok(error.unbind())
    })()
    .unwrap_or_else(|err| raised_object(py, &err));
    DoCtrl::ResumeThrow {
        k,
        exception: Value::Opaque(PyShared::new(exception)),
    }
}

/// The end of a `RecancelCallbacks`: the callbacks run, one that fails is
/// logged (the cancellation, not its error, is what the task gets), then the
/// cancellation is thrown at the task's yield.
fn finish_recancel(
    py: Python<'_>,
    spec: &Spec,
    k: Option<Continuation>,
    callbacks: Vec<Py<PyAny>>,
    tid: Owner,
    error: Py<PyAny>,
) -> DoCtrl {
    for callback in callbacks {
        if let Err(err) = callback.bind(py).call_python(()) {
            if !err.is_instance_of::<PyException>(py) {
                // A BaseException escapes the Python version's `except Exception`.
                return throw_or_empty(k, raised_object(py, &err));
            }
            let logged = spec.logger.bind(py).call_python_method(
                pyo3::intern!(py, "warning"),
                (
                    "task %s: an on_cancel callback of an external promise it was about \
                     to wait on failed: %r",
                    tid,
                    raised_object(py, &err),
                ),
            );
            if let Err(err) = logged {
                return throw_or_empty(k, raised_object(py, &err));
            }
        }
    }
    throw_or_empty(k, error)
}

fn throw_or_empty(k: Option<Continuation>, exception: Py<PyAny>) -> DoCtrl {
    DoCtrl::ResumeThrow {
        k: k.unwrap_or_else(Continuation::empty),
        exception: Value::Opaque(PyShared::new(exception)),
    }
}

fn exception_value(py: Python<'_>, err: PyErr) -> Value {
    Value::Opaque(PyShared::new(raised_object(py, &err)))
}

fn obj_value(py: Python<'_>, obj: &Py<PyAny>) -> Value {
    python_to_value(py, obj.bind(py))
}

fn key_error(message: impl Into<String>) -> PyErr {
    PyKeyError::new_err(message.into())
}

impl std::ops::Deref for Locked<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.guard.as_ref().expect(GUARD_HELD).state
    }
}

impl std::ops::DerefMut for Locked<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.guard.as_mut().expect(GUARD_HELD).state
    }
}

// ---------------------------------------------------------------------------
// The state machine (one method per Python helper, same names)
// ---------------------------------------------------------------------------

impl Locked<'_> {
    fn spec(&self) -> &Spec {
        &self.core.spec
    }

    fn store_k(&mut self, k: Continuation) -> KRef {
        let id = self.next_k;
        self.next_k += 1;
        self.conts.insert(id, k);
        id
    }

    fn take_k(&mut self, k: KRef) -> Option<Continuation> {
        self.conts.remove(&k)
    }

    /// A held continuation as the VM wants it: a consumed slot becomes an
    /// empty continuation (the VM reports the one-shot violation).
    fn take_k_or_empty(&mut self, k: KRef) -> Continuation {
        self.take_k(k).unwrap_or_else(Continuation::empty)
    }

    fn discard_k(&mut self, k: KRef) {
        if let Some(k) = self.conts.remove(&k) {
            self.graveyard_conts.push(k);
        }
    }

    fn bury(&mut self, obj: Py<PyAny>) {
        self.graveyard_objs.push(obj);
    }

    fn take_graveyard(&mut self) -> Graveyard {
        let waiter_frames = std::mem::take(&mut self.graveyard_waiter_frames);
        let drop_waiter_frames = (!waiter_frames.is_empty())
            .then(|| self.core.spec.drop_waiter_frames.clone());
        Graveyard {
            conts: std::mem::take(&mut self.graveyard_conts),
            objs: std::mem::take(&mut self.graveyard_objs),
            waiter_frames,
            drop_waiter_frames,
        }
    }

    /// Queues a failed entry whose handle is alive for `drop_waiter_frames`:
    /// the finished waiter frames its error's traceback gathered — every
    /// throw into a waiter prepends the waiter's frames, and they hold the
    /// waiter's Wait/Try effects and the handle those name — may be what keeps
    /// that handle alive, so the sweep never deleted the entry
    /// . Letting go of those frames can finalize what they
    /// held, so it runs when the graveyard is dropped, after the lock is
    /// released; the next sweep then finds the handle dead. An entry whose
    /// error still has the traceback it failed with has no waiter frames.
    fn queue_waiter_frames(&mut self, py: Python<'_>, key: WKey) {
        let (status, error, kept_from) = match key.kind {
            WKind::Task => match self.tasks.get(&key.id) {
                Some(t) => (t.status, t.result.as_ref(), t.frames_kept_from.as_ref()),
                None => return,
            },
            WKind::Promise => match self.promises.get(&key.id) {
                Some(p) => (p.status, p.result.as_ref(), p.frames_kept_from.as_ref()),
                None => return,
            },
        };
        let (Status::Failed, Some(error), Some(kept_from)) = (status, error, kept_from) else {
            return;
        };
        let error = error.bind(py);
        let Ok(traceback) = error.getattr(pyo3::intern!(py, "__traceback__")) else {
            return;
        };
        if traceback.is(kept_from.bind(py)) {
            return;
        }
        let queued = (error.clone().unbind(), kept_from.clone_ref(py));
        self.graveyard_waiter_frames.push(queued);
    }

    // --- handles (#502) -------------------------------------------------

    fn register_handle(&mut self, py: Python<'_>, key: WKey, handle: &Bound<'_, PyAny>) -> PyResult<()> {
        let prune_min = self.spec().handle_refs_prune_min;
        let prune_at = self.handle_prune_at.get(&key).copied().unwrap_or(prune_min);
        let refs = self.handle_refs.entry(key).or_default();
        if refs.len() >= prune_at {
            refs.retain(|r| r.bind(py).upgrade().is_some());
            let len = refs.len();
            self.handle_prune_at.insert(key, prune_min.max(2 * len));
        }
        let weak = PyWeakrefReference::new(handle)?.unbind();
        self.handle_refs.entry(key).or_default().push(weak);
        Ok(())
    }

    /// Deletes task/promise entries nothing can ever observe again (#502; the
    /// Python version's `sweep_terminal_unobserved_entries`). An entry is swept
    /// when it is terminal or a pending promise, has no registered waiter, is
    /// not referenced by a live Gather/Race group, and every handle minted from
    /// it is dead. A promise is completed only through a handle, so a pending
    /// one with no live handle stays pending for the life of the run; a
    /// completion its handle queued before it died is ignored
    /// (`settle_external`). Its `on_cancel` callbacks are dropped uncalled. A
    /// `Cancelled` task counts as terminal only once `settled` (#3504) —
    /// without that every Cancel of a started task left its entry for the life
    /// of the run.
    fn sweep_terminal_unobserved_entries(&mut self, py: Python<'_>) {
        self.swept_at_id = self.next_id;
        let mut protected: HashSet<WKey> = HashSet::default();
        for (_, entries) in self.waiters.iter() {
            for entry in entries {
                if let WaiterEntry::Group { kind, group, .. } = entry {
                    if let Some(group) = self.groups.get(group) {
                        match kind {
                            GroupKind::Gather => protected.extend(group.keys.iter().copied()),
                            GroupKind::Race => {
                                protected.extend(group.pending_keys.iter().copied())
                            }
                        }
                    }
                }
            }
        }
        record_scan(
            Scan::Sweep,
            self.waiters.iter().map(|(_, entries)| 1 + entries.len()).sum::<usize>()
                + self.tasks.len()
                + self.promises.len(),
        );
        let mut dead: Vec<WKey> = Vec::new();
        for (tid, meta) in self.tasks.iter() {
            let settled_cancel = meta.status == Status::Cancelled && meta.settled;
            if !matches!(meta.status, Status::Completed | Status::Failed) && !settled_cancel {
                continue;
            }
            dead.push(WKey {
                kind: WKind::Task,
                id: *tid,
            });
        }
        for pid in self.promises.keys() {
            dead.push(WKey {
                kind: WKind::Promise,
                id: *pid,
            });
        }
        for key in dead {
            if self.waiters.contains_key(&key) || protected.contains(&key) {
                continue;
            }
            let Some(refs) = self.handle_refs.get(&key) else {
                continue;
            };
            if refs.iter().any(|r| r.bind(py).upgrade().is_some()) {
                self.queue_waiter_frames(py, key);
                continue;
            }
            match key.kind {
                WKind::Task => {
                    if let Some(mut entry) = self.tasks.remove(&key.id) {
                        self.keep_swept_unretrieved(entry.unretrieved.take());
                        self.bury_task(entry);
                    }
                }
                WKind::Promise => {
                    if let Some(entry) = self.promises.remove(&key.id) {
                        self.bury_promise(entry);
                    }
                }
            }
            self.handle_refs.remove(&key);
            self.handle_prune_at.remove(&key);
        }
    }

    /// Keeps the never-retrieved exception of a task entry the sweep deletes:
    /// with every handle dead, nothing can retrieve it any more.
    fn keep_swept_unretrieved(&mut self, description: Option<String>) {
        let Some(description) = description else {
            return;
        };
        self.unretrieved_swept_count += 1;
        if self.unretrieved_swept.len() < self.spec().unretrieved_exceptions_named {
            self.unretrieved_swept.push(description);
        }
    }

    /// A Wait, Gather, Race, Cancel or Discard was given the task: its outcome
    /// is claimed, so its exception is not reported as never retrieved.
    fn mark_retrieved(&mut self, key: WKey) {
        if key.kind != WKind::Task {
            return;
        }
        if let Some(task) = self.tasks.get_mut(&key.id) {
            task.retrieved = true;
            task.unretrieved = None;
        }
    }

    /// Every field is named (no `..`): a field added to `PromiseEntry` does
    /// not compile until it is decided here whether it holds an object.
    fn bury_promise(&mut self, entry: PromiseEntry) {
        let PromiseEntry {
            status: _,
            result,
            frames_kept_from,
            external: _,
            wake,
            cancel_callbacks,
        } = entry;
        let held = [result, frames_kept_from, wake];
        for object in held.into_iter().flatten() {
            self.bury(object);
        }
        for callback in cancel_callbacks.into_iter().flatten() {
            self.bury(callback);
        }
    }

    fn bury_task(&mut self, entry: TaskEntry) {
        if let Some(result) = entry.result {
            self.bury(result);
        }
        if let Some(program) = entry.program {
            self.bury(program);
        }
        if let Some(definition) = entry.definition {
            self.bury(definition);
        }
        if let Some(kept_from) = entry.frames_kept_from {
            self.bury(kept_from);
        }
    }

    fn fresh_id(&mut self, py: Python<'_>) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        if self.next_id % self.spec().handle_sweep_interval == 0 {
            self.sweep_terminal_unobserved_entries(py);
        }
        id
    }

    /// The terminal-entry sweep at an idle block (the Python version's
    /// `sweep_when_idle`): called when nothing is runnable and the scheduler
    /// is about to wait for an external completion, it sweeps once the ids allocated since
    /// the last sweep times `IDLE_SWEEP_ROWS_PER_ID` cover the rows a sweep
    /// walks — in a job with no work that is every tick, so a tick's terminal
    /// entries do not outlive it.
    fn sweep_when_idle(&mut self, py: Python<'_>) {
        let allocated = self.next_id - self.swept_at_id;
        let rows = (self.tasks.len() + self.promises.len() + self.waiters.len()) as u64;
        if allocated != 0 && rows <= allocated.saturating_mul(self.spec().idle_sweep_rows_per_id) {
            self.sweep_terminal_unobserved_entries(py);
        }
    }

    /// The key of `obj`, a waitable of `effect` (Wait / Gather / Race). Otherwise the TypeError
    /// the Python `_not_a_waitable` words, which `handle` throws at the waiter's yield.
    fn waitable_key(&self, py: Python<'_>, effect: &Bound<'_, PyAny>, obj: &Bound<'_, PyAny>) -> PyResult<WKey> {
        if obj.is_instance(self.spec().task_cls.bind(py))? {
            return Ok(WKey {
                kind: WKind::Task,
                id: obj.getattr(pyo3::intern!(py, "task_id"))?.extract()?,
            });
        }
        if obj.is_instance(self.spec().future_cls.bind(py))? {
            return Ok(WKey {
                kind: WKind::Promise,
                id: obj.getattr(pyo3::intern!(py, "promise_id"))?.extract()?,
            });
        }
        Err(self.not_a_waitable_error(py, effect, obj)?)
    }

    /// The TypeError the Python `_not_a_waitable` words for `obj`, which `effect` (a Wait /
    /// Gather / Race / Cancel / Discard) was given where it takes a task.
    fn not_a_waitable_error(&self, py: Python<'_>, effect: &Bound<'_, PyAny>, obj: &Bound<'_, PyAny>) -> PyResult<PyErr> {
        let error = self.spec().not_a_waitable.bind(py).call_python((effect, obj))?;
        Ok(PyErr::from_value(error))
    }

    /// The id of the task a Cancel or Discard names. Anything but a Task there (a program passed
    /// for its task, a promise) is the same TypeError, which `handle` throws at the caller's yield.
    fn cancel_target(&self, py: Python<'_>, effect: &Bound<'_, PyAny>) -> PyResult<Tid> {
        let target = effect.getattr(pyo3::intern!(py, "task"))?;
        if !target.is_instance(self.spec().task_cls.bind(py))? {
            return Err(self.not_a_waitable_error(py, effect, &target)?);
        }
        target.getattr(pyo3::intern!(py, "task_id"))?.extract()
    }

    fn waitable_status(&self, py: Python<'_>, key: WKey) -> PyResult<(Status, Option<Py<PyAny>>)> {
        let found = match key.kind {
            WKind::Task => self
                .tasks
                .get(&key.id)
                .map(|e| (e.status, e.result.as_ref().map(|r| r.clone_ref(py)))),
            WKind::Promise => self
                .promises
                .get(&key.id)
                .map(|e| (e.status, e.result.as_ref().map(|r| r.clone_ref(py)))),
        };
        found.ok_or_else(|| {
            key_error(format!(
                "{} {} is unknown to this scheduler run: it was swept after reaching a \
                 terminal state with no live Task/Future handle and no registered waiter \
                 (#502). Keep a handle alive to Wait/Gather/Race on it later.",
                key.kind.name(),
                key.id
            ))
        })
    }

    fn enqueue(&mut self, entry: ReadyEntry, priority: i64) {
        let seq = self.insertion_seq;
        self.insertion_seq += 1;
        if !traced() {
            self.ready_push(HeapItem {
                neg_priority: -priority,
                seq,
                entry,
            });
            return;
        }
        // The wake is kept before the push, as the Python version counts it.
        let wake = match entry {
            ReadyEntry::New { .. } => Wake::New,
            ReadyEntry::WaitExternal { .. } => Wake::Placeholder,
            ReadyEntry::Resume { .. } | ReadyEntry::Raise { .. } | ReadyEntry::SemResume { .. } => {
                self.wake_context
            }
        };
        let owner = entry.owner();
        self.wake_of_seq.insert(seq, wake);
        self.ready_push(HeapItem {
            neg_priority: -priority,
            seq,
            entry,
        });
        Python::attach(|py| self.trace_enqueued(py, owner, wake, priority));
    }

    // --- the ready heap and its counts ----------
    //
    // The heap is moved only through these, so the live counts
    // (`has_live_ready_entry`), the queued continuations by owner
    // (`detach_from_ready`) and the claimed placeholders still queued stay in
    // step with it; `check_indexes` recounts them while the self-check is on.

    /// Push onto the ready heap (and count the entry in).
    fn ready_push(&mut self, item: HeapItem) {
        self.count_ready(&item, true);
        heapq::push(&mut self.ready, item);
    }

    /// Pop the first ready entry (and count it out).
    fn ready_pop(&mut self) -> Option<HeapItem> {
        let item = heapq::pop(&mut self.ready)?;
        self.count_ready(&item, false);
        Some(item)
    }

    /// Take the ready entry at heap position `index` out (and count it out),
    /// re-heapifying as the Python version does (`ready.pop(index)` then
    /// `heapify`), so the heap keeps its array layout.
    fn ready_remove_at(&mut self, index: usize) -> HeapItem {
        let item = self.ready.remove(index);
        record_scan(Scan::Ready, self.ready.len());
        heapq::heapify(&mut self.ready);
        self.count_ready(&item, false);
        item
    }

    /// Keep the counts in step with `item` entering (`true`) or leaving the
    /// heap. A runnable entry is counted live when its owner is not cancelled
    /// as it enters; an owner's live entries leave the counts when they leave
    /// the heap or when `finish_cancelled` makes the owner cancelled.
    fn count_ready(&mut self, item: &HeapItem, entering: bool) {
        let owner = match &item.entry {
            ReadyEntry::WaitExternal { claimed, .. } => {
                claimed.in_ready.store(entering, Ordering::Relaxed);
                if claimed.is_claimed() {
                    if entering {
                        self.claimed_marks_in_ready += 1;
                    } else {
                        self.claimed_marks_in_ready -= 1;
                    }
                }
                return;
            }
            ReadyEntry::New { tid } => Some(*tid),
            ReadyEntry::Resume { owner, .. }
            | ReadyEntry::Raise { owner, .. }
            | ReadyEntry::SemResume { owner, .. } => {
                let queued = self.queued_conts_of.entry(*owner).or_insert(0);
                if entering {
                    *queued += 1;
                } else {
                    *queued -= 1;
                    if *queued == 0 {
                        self.queued_conts_of.remove(owner);
                    }
                }
                *owner
            }
        };
        if entering {
            if !self.entry_is_live(&item.entry, true) {
                return;
            }
            let daemon = self.is_daemon(owner);
            self.live_ready_of.entry(owner).or_insert((0, daemon)).0 += 1;
            self.count_live(daemon, 1);
            return;
        }
        let Some((counted, daemon)) = self.live_ready_of.get_mut(&owner) else {
            // Its owner is cancelled: never counted, or counted out by finish_cancelled.
            return;
        };
        let daemon = *daemon;
        *counted -= 1;
        if *counted == 0 {
            self.live_ready_of.remove(&owner);
        }
        self.count_live(daemon, -1);
    }

    /// Move `has_live_ready_entry`'s counts by `delta` entries of an owner
    /// that is (`daemon`) or is not a daemon task.
    fn count_live(&mut self, daemon: bool, delta: isize) {
        self.live_ready = self.live_ready.wrapping_add_signed(delta);
        if !daemon {
            self.live_ready_non_daemon = self.live_ready_non_daemon.wrapping_add_signed(delta);
        }
    }

    /// Claim an external-wait registration: the waiters side owns its one
    /// resume and the paired ready placeholder is dead from now on (#490/#505).
    /// A dead placeholder still in the heap is popped only when no NORMAL work
    /// is queued — in a busy run every timed wait whose future won left one
    /// there, holding the deadline timer's registration (the Python version's
    /// `claim`). Once there are many and they are most of
    /// the heap, they are taken out together.
    fn claim(&mut self, mark: &Claim) {
        if mark.claimed.swap(true, Ordering::Relaxed) {
            return;
        }
        if !mark.in_ready.load(Ordering::Relaxed) {
            return;
        }
        self.claimed_marks_in_ready += 1;
        if self.claimed_marks_in_ready >= self.spec().claimed_marks_compact_min
            && 2 * self.claimed_marks_in_ready > self.ready.len()
        {
            self.drop_claimed_marks();
        }
    }

    /// Take every claimed placeholder out of the ready heap at once (pick_next
    /// would only pop and skip each) — the work divided by the placeholders
    /// taken out is constant.
    fn drop_claimed_marks(&mut self) {
        record_scan(Scan::Ready, self.ready.len());
        let mut dropped: Vec<u64> = Vec::new();
        self.ready.retain(|item| match &item.entry {
            ReadyEntry::WaitExternal { claimed, .. } if claimed.is_claimed() => {
                claimed.in_ready.store(false, Ordering::Relaxed);
                dropped.push(item.seq);
                false
            }
            ReadyEntry::WaitExternal { .. }
            | ReadyEntry::New { .. }
            | ReadyEntry::Resume { .. }
            | ReadyEntry::Raise { .. }
            | ReadyEntry::SemResume { .. } => true,
        });
        heapq::heapify(&mut self.ready);
        self.claimed_marks_in_ready = 0;
        for seq in dropped {
            self.take_wake(seq);
        }
    }

    /// Recompute the indexes and counts from `waiters` and `ready` and fail on
    /// a difference — only while the self-check is on (the scheduler tests),
    /// so a change that moves `waiters` or `ready` outside the entry functions
    /// is caught by the first test that runs it, not by a later stall (the
    /// Python version's `check_indexes`).
    fn check_indexes(&self, py: Python<'_>) -> PyResult<()> {
        let mut parked: HashMap<Owner, HashMap<WKey, usize>> = HashMap::default();
        for (key, entries) in self.waiters.iter() {
            for entry in entries {
                *parked.entry(entry.owner()).or_default().entry(*key).or_insert(0) += 1;
            }
        }
        let mut live_of: HashMap<Owner, usize> = HashMap::default();
        let mut live = 0;
        let mut live_non_daemon = 0;
        let mut queued_conts: HashMap<Owner, usize> = HashMap::default();
        let mut claimed_marks = 0;
        let mut placed_marks = true;
        for item in &self.ready {
            match &item.entry {
                ReadyEntry::WaitExternal { claimed, .. } => {
                    placed_marks &= claimed.in_ready.load(Ordering::Relaxed);
                    claimed_marks += usize::from(claimed.is_claimed());
                    continue;
                }
                ReadyEntry::New { .. } => {}
                ReadyEntry::Resume { owner, .. }
                | ReadyEntry::Raise { owner, .. }
                | ReadyEntry::SemResume { owner, .. } => {
                    *queued_conts.entry(*owner).or_insert(0) += 1;
                }
            }
            if self.entry_is_live(&item.entry, true) {
                live += 1;
                live_non_daemon += usize::from(self.entry_is_live(&item.entry, false));
                *live_of.entry(item.entry.owner()).or_insert(0) += 1;
            }
        }
        let held_live_of: HashMap<Owner, usize> = self
            .live_ready_of
            .iter()
            .map(|(owner, (count, _))| (*owner, *count))
            .collect();
        let drifts: Vec<&str> = [
            ("waiters index (parked_keys_of)", parked == self.parked_keys_of),
            (
                "live ready counts (live_ready_of, live_ready, live_ready_non_daemon)",
                live_of == held_live_of
                    && live == self.live_ready
                    && live_non_daemon == self.live_ready_non_daemon,
            ),
            ("queued continuations (queued_conts_of)", queued_conts == self.queued_conts_of),
            (
                "claimed placeholders in ready (claimed_marks_in_ready)",
                claimed_marks == self.claimed_marks_in_ready,
            ),
            ("placeholders in ready (ClaimMark::in_ready)", placed_marks),
        ]
        .into_iter()
        .filter(|(_, matches)| !matches)
        .map(|(name, _)| name)
        .collect();
        if drifts.is_empty() {
            return Ok(());
        }
        let message = format!(
            "scheduler index drifted from its structures: {} — waiters and ready move only \
             through park_waiter/unpark_key/unpark_at/withdraw_group_at and \
             ready_push/ready_pop/ready_remove_at/drop_claimed_marks",
            drifts.join(", ")
        );
        let error = self.spec().index_drift_error_cls.bind(py).call_python((message,))?;
        Err(PyErr::from_value(error))
    }

    // --- waiters and its reverse index ----------

    /// Register `entry` under `key`: the one way into `waiters`, so its
    /// reverse index (`parked_keys_of`) stays in step.
    fn park_waiter(&mut self, key: WKey, entry: WaiterEntry) {
        let owner = entry.owner();
        self.waiters.get_or_insert_with(key, Vec::new).push(entry);
        *self
            .parked_keys_of
            .entry(owner)
            .or_default()
            .entry(key)
            .or_insert(0) += 1;
    }

    /// Take every entry under `key` out of `waiters` (empty when none).
    fn unpark_key(&mut self, key: &WKey) -> Vec<WaiterEntry> {
        let entries = self.waiters.remove(key).unwrap_or_default();
        for entry in &entries {
            self.unindex_parked(entry.owner(), *key);
        }
        entries
    }

    /// Take the one entry at `index` under `key` out of `waiters`.
    fn unpark_at(&mut self, key: WKey, index: usize) -> WaiterEntry {
        let entries = self.waiters.get_mut(&key).expect("a parked key");
        let entry = entries.remove(index);
        if entries.is_empty() {
            self.waiters.remove(&key);
        }
        self.unindex_parked(entry.owner(), key);
        entry
    }

    /// Take the entries of Gather/Race `group` under `key` out of `waiters`;
    /// answers the claim marks they held.
    fn withdraw_group_at(&mut self, key: WKey, group: u64) -> Vec<Claim> {
        let Some(entries) = self.waiters.get_mut(&key) else {
            return Vec::new();
        };
        let mut removed: Vec<(Owner, Option<Claim>)> = Vec::new();
        entries.retain(|entry| match entry {
            WaiterEntry::Group {
                group: g,
                owner,
                claimed,
                ..
            } if *g == group => {
                removed.push((*owner, claimed.clone()));
                false
            }
            WaiterEntry::Group { .. } | WaiterEntry::Wait { .. } | WaiterEntry::WaitExternal { .. } => true,
        });
        if entries.is_empty() {
            self.waiters.remove(&key);
        }
        let mut claims = Vec::new();
        for (owner, claimed) in removed {
            self.unindex_parked(owner, key);
            claims.extend(claimed);
        }
        claims
    }

    /// Drop one entry of `owner` just taken out of `waiters[key]` from the
    /// reverse index.
    fn unindex_parked(&mut self, owner: Owner, key: WKey) {
        let Some(owned) = self.parked_keys_of.get_mut(&owner) else {
            return;
        };
        if let Some(count) = owned.get_mut(&key) {
            *count -= 1;
            if *count == 0 {
                owned.remove(&key);
            }
        }
        if owned.is_empty() {
            self.parked_keys_of.remove(&owner);
        }
    }

    // --- the measurement hook (set_scheduler_trace) -------------------------

    /// One event through the Python version's `_trace` (the same dict, the
    /// same clocks).
    fn trace_event(&mut self, py: Python<'_>, event: &str, fields: impl FnOnce(&Bound<'_, PyDict>) -> PyResult<()>) {
        let emitted = (|| -> PyResult<()> {
            let kwargs = PyDict::new(py);
            fields(&kwargs)?;
            self.spec()
                .trace
                .bind(py)
                .call_python_with(&(event, self.spec().trace_run).into_pyobject(py)?, Some(&kwargs))?;
            Ok(())
        })();
        if let Err(err) = emitted {
            self.trace_failed(py, err);
        }
    }

    /// An exception raised at an event site — by the sink, or by the drain of
    /// a passed effect (`Core::trace_passed`). The site sits inside a state
    /// change, which must not stop halfway, or has no continuation to throw
    /// into, so the error does not propagate from it: an Exception is reported
    /// through `sys.unraisablehook` and the run goes on; a KeyboardInterrupt
    /// (or another BaseException that is not an Exception) is kept and
    /// `handle` throws it at the yield of the task the scheduler resumes next
    /// — the way a signal lands at the next bytecode.
    fn trace_failed(&mut self, py: Python<'_>, err: PyErr) {
        if err.is_instance_of::<PyException>(py) {
            err.write_unraisable(py, None);
            return;
        }
        if self.trace_interrupt.is_none() {
            self.trace_interrupt = Some(raised_object(py, &err));
        }
    }

    /// A step boundary (task-enter / task-leave) through the Python version's
    /// `_trace_step_boundary`, which also answers the run's next step start.
    fn trace_step_boundary(
        &mut self,
        py: Python<'_>,
        event: &str,
        tid: Owner,
        fields: impl FnOnce(&Bound<'_, PyDict>) -> PyResult<()>,
    ) {
        let crossed = (|| -> PyResult<Py<PyAny>> {
            let kwargs = PyDict::new(py);
            fields(&kwargs)?;
            let previous = match &self.step_start {
                Some(start) => start.clone_ref(py),
                None => py.None(),
            };
            Ok(self
                .spec()
                .trace_step_boundary
                .bind(py)
                .call_python((previous, event, self.spec().trace_run, tid, kwargs))?
                .unbind())
        })();
        match crossed {
            Ok(start) if start.is_none(py) => self.step_start = None,
            Ok(start) => self.step_start = Some(start),
            Err(err) => self.trace_failed(py, err),
        }
    }

    /// The spawn site of `owner`'s task (`tasks[tid].get("spawn_site")`; the
    /// root and a released task have none).
    fn site_of(&self, owner: Owner) -> Option<String> {
        owner
            .and_then(|tid| self.tasks.get(&tid))
            .and_then(|task| task.spawn_site.clone())
            .flatten()
    }

    /// task-leave of `tid`, whose `effect` reached the scheduler prompt (the
    /// first line of the Python version's handler).
    fn trace_task_leave(&mut self, py: Python<'_>, tid: Owner, effect: &Bound<'_, PyAny>) {
        let ready = self.ready.len();
        let site = self.site_of(tid);
        let name = effect.get_type().getattr(pyo3::intern!(py, "__name__"));
        self.trace_step_boundary(py, "task-leave", tid, |fields| {
            fields.set_item("effect", name?)?;
            fields.set_item("ready", ready)?;
            fields.set_item("site", site)?;
            Ok(())
        });
    }

    /// resumed and task-enter of the entry `pick_next` chose to run (the
    /// Python version's `trace_entered`).
    fn trace_entered(&mut self, py: Python<'_>, wake: Option<Wake>, tid: Owner) {
        if !traced() {
            return;
        }
        let ready = self.ready.len();
        self.trace_event(py, "resumed", |fields| {
            fields.set_item("tid", tid)?;
            fields.set_item("wake", wake_name(wake))?;
            fields.set_item("pid", wake_pid(wake))?;
            fields.set_item("ready", ready)?;
            Ok(())
        });
        let site = self.site_of(tid);
        self.trace_step_boundary(py, "task-enter", tid, |fields| {
            fields.set_item("site", site)?;
            fields.set_item("ready", ready)?;
            Ok(())
        });
    }

    /// enqueued of the entry just pushed (the Python version's
    /// `trace_enqueued`). An entry an external completion woke also names the
    /// entries it queued behind: those at its priority or above, by wake.
    fn trace_enqueued(&mut self, py: Python<'_>, tid: Owner, wake: Wake, priority: i64) {
        let Wake::External(pid) = wake else {
            self.trace_event(py, "enqueued", |fields| {
                fields.set_item("tid", tid)?;
                fields.set_item("wake", wake_name(Some(wake)))?;
                fields.set_item("pid", wake_pid(Some(wake)))?;
                fields.set_item("priority", priority)?;
                Ok(())
            });
            return;
        };
        let mut ahead_by_wake: Vec<(&'static str, usize)> = Vec::new();
        record_scan(Scan::Ready, self.ready.len());
        for item in &self.ready {
            if item.neg_priority > -priority {
                continue;
            }
            let name = wake_name(self.wake_of_seq.get(&item.seq).copied());
            match ahead_by_wake.iter_mut().find(|(seen, _)| *seen == name) {
                Some((_, count)) => *count += 1,
                None => ahead_by_wake.push((name, 1)),
            }
        }
        // Not the entry just queued.
        if let Some((_, count)) = ahead_by_wake.iter_mut().find(|(seen, _)| *seen == "external") {
            *count -= 1;
        }
        ahead_by_wake.retain(|(_, count)| *count > 0);
        let ahead: usize = ahead_by_wake.iter().map(|(_, count)| count).sum();
        let ready = self.ready.len();
        self.trace_event(py, "enqueued", |fields| {
            fields.set_item("tid", tid)?;
            fields.set_item("wake", "external")?;
            fields.set_item("pid", pid)?;
            fields.set_item("priority", priority)?;
            fields.set_item("ready", ready)?;
            fields.set_item("ahead", ahead)?;
            let by_wake = PyDict::new(py);
            for (name, count) in &ahead_by_wake {
                by_wake.set_item(name, count)?;
            }
            fields.set_item("ahead_by_wake", by_wake)?;
            Ok(())
        });
    }

    /// The wake kept for the ready entry `seq`, taken out (`None` when it was
    /// queued untracked). One length check while nothing is kept.
    fn take_wake(&mut self, seq: u64) -> Option<Wake> {
        if self.wake_of_seq.is_empty() {
            return None;
        }
        self.wake_of_seq.remove(&seq)
    }

    /// Keep `wake` again for an entry `pick_next` holds out of the heap: it is
    /// pushed back with its seq.
    fn keep_wake(&mut self, seq: u64, wake: Option<Wake>) {
        if let Some(wake) = wake {
            self.wake_of_seq.insert(seq, wake);
        }
    }

    fn is_owner_cancelled(&self, owner: Owner) -> bool {
        owner
            .and_then(|tid| self.tasks.get(&tid))
            .is_some_and(|t| t.status == Status::Cancelled)
    }

    fn is_daemon(&self, owner: Owner) -> bool {
        owner
            .and_then(|tid| self.tasks.get(&tid))
            .is_some_and(|t| t.daemon)
    }

    fn task_priority(&self, owner: Owner) -> i64 {
        match owner {
            None => self.spec().priority_normal,
            Some(tid) => self
                .tasks
                .get(&tid)
                .map(|t| t.priority)
                .unwrap_or(self.spec().priority_normal),
        }
    }

    fn entry_is_live(&self, entry: &ReadyEntry, include_daemons: bool) -> bool {
        match entry {
            ReadyEntry::New { tid } => {
                self.tasks.get(tid).is_some_and(|t| t.status != Status::Cancelled)
                    && (include_daemons || !self.is_daemon(Some(*tid)))
            }
            ReadyEntry::Resume { owner, .. }
            | ReadyEntry::Raise { owner, .. }
            | ReadyEntry::SemResume { owner, .. } => {
                !self.is_owner_cancelled(*owner) && (include_daemons || !self.is_daemon(*owner))
            }
            ReadyEntry::WaitExternal { .. } => false,
        }
    }

    /// True when the ready heap holds an entry that can still run;
    /// `include_daemons=false` asks the narrower question the external-wait
    /// shield needs (real, non-daemon work queued). Answered from the live
    /// counts `ready_push` keeps, not by walking the heap.
    fn has_live_ready_entry(&self, include_daemons: bool) -> bool {
        if include_daemons {
            self.live_ready > 0
        } else {
            self.live_ready_non_daemon > 0
        }
    }

    fn is_live_daemon_entry(&self, entry: &ReadyEntry) -> bool {
        match entry {
            ReadyEntry::New { tid } => {
                self.tasks.get(tid).is_some_and(|t| t.status != Status::Cancelled)
                    && self.is_daemon(Some(*tid))
            }
            ReadyEntry::Resume { owner, .. }
            | ReadyEntry::Raise { owner, .. }
            | ReadyEntry::SemResume { owner, .. } => {
                !self.is_owner_cancelled(*owner) && self.is_daemon(*owner)
            }
            ReadyEntry::WaitExternal { .. } => false,
        }
    }

    fn enqueue_resume(&mut self, owner: Owner, k: KRef, value: Py<PyAny>, priority: Option<i64>) -> i64 {
        let priority = priority.unwrap_or_else(|| self.task_priority(owner));
        self.enqueue(ReadyEntry::Resume { owner, k, value }, priority);
        priority
    }

    fn enqueue_raise(&mut self, owner: Owner, k: KRef, error: Py<PyAny>, priority: Option<i64>) -> i64 {
        let priority = priority.unwrap_or_else(|| self.task_priority(owner));
        self.enqueue(ReadyEntry::Raise { owner, k, error }, priority);
        priority
    }

    fn alloc_promise(&mut self, py: Python<'_>, external: bool) -> u64 {
        let pid = self.fresh_id(py);
        self.promises.insert(
            pid,
            PromiseEntry {
                status: Status::Pending,
                result: None,
                frames_kept_from: None,
                external,
                wake: None,
                cancel_callbacks: None,
            },
        );
        pid
    }

    fn settle_external(&mut self, py: Python<'_>, settle: Settle, pid: u64, value: Py<PyAny>) -> PyResult<()> {
        let Some(promise) = self.promises.get_mut(&pid) else {
            self.bury(value);
            if traced() {
                self.trace_ignored(py, pid, "swept");
            }
            return Ok(());
        };
        if promise.status != Status::Pending {
            let status = promise.status;
            self.bury(value);
            if traced() {
                self.trace_ignored(py, pid, status.name());
            }
            return Ok(());
        }
        promise.status = match settle {
            Settle::Complete => Status::Completed,
            Settle::Fail => Status::Failed,
        };
        if matches!(settle, Settle::Fail) {
            promise.frames_kept_from = Some(traceback_at_failure(py, value.bind(py))?);
        }
        promise.result = Some(value);
        let callbacks = promise.cancel_callbacks.take();
        if let Some(callbacks) = callbacks {
            for callback in callbacks {
                self.bury(callback);
            }
        }
        let completed = WKey {
            kind: WKind::Promise,
            id: pid,
        };
        if !traced() {
            self.wake_waiters(py, completed)?;
            return Ok(());
        }
        let ready = self.ready.len();
        self.trace_event(py, "external-drained", |fields| {
            fields.set_item("pid", pid)?;
            fields.set_item("ready", ready)?;
            Ok(())
        });
        // The entries this completion wakes are queued with its wake.
        self.wake_context = Wake::External(pid);
        let woken = self.wake_waiters(py, completed);
        self.wake_context = Wake::Internal;
        woken?;
        Ok(())
    }

    /// external-ignored: a drained completion of a promise that is no longer
    /// pending (`status` — or "swept" when its entry is gone).
    fn trace_ignored(&mut self, py: Python<'_>, pid: u64, status: &str) {
        self.trace_event(py, "external-ignored", |fields| {
            fields.set_item("pid", pid)?;
            fields.set_item("status", status)?;
            Ok(())
        });
    }

    fn drain(&mut self, py: Python<'_>) -> PyResult<()> {
        while let Some((settle, pid, value)) = self.core.external.try_pop() {
            self.settle_external(py, settle, pid, value)?;
        }
        Ok(())
    }

    fn drain_one_external(&mut self, py: Python<'_>) -> PyResult<()> {
        self.sweep_when_idle(py);
        let mut waited = 0.0_f64;
        loop {
            let interval: f64 = self
                .spec()
                .module
                .bind(py)
                .getattr("EXTERNAL_STALL_LOG_INTERVAL_SECONDS")?
                .extract()?;
            // Without the lock: the thread to complete the promise may need it first.
            let popped = self
                .release(py)
                .pop_external_within(Duration::from_secs_f64(interval.max(0.0)))?;
            if let Some((settle, pid, value)) = popped {
                return self.settle_external(py, settle, pid, value);
            }
            waited += interval;
            if !self.external_wait_is_stall(py, interval)? {
                continue;
            }
            let parked = self.live_parked_waiter_summary(true);
            let blocked = self.live_semaphore_waiters();
            // The Python scheduler's one digest (`_stall_waiters_digest`):
            // counts and the first few waiters, not every one of them.
            let parked_obj: Py<PyAny> = self
                .spec()
                .stall_waiters_digest
                .bind(py)
                .call_python((PyList::new(py, parked)?,))?
                .unbind();
            let blocked_obj: Py<PyAny> = if blocked.is_empty() {
                "none".into_pyobject(py)?.into_any().unbind()
            } else {
                blocked_dict(py, &blocked)?.into_any().unbind()
            };
            self.spec().logger.bind(py).call_python_method(
                pyo3::intern!(py, "warning"),
                (
                    "scheduler stalled %.0fs waiting on external completions; \
                     parked waiters: %s; semaphore waiters: %s",
                    waited,
                    parked_obj,
                    blocked_obj,
                ),
            )?;
        }
    }

    /// Whether blocking `grace` seconds with no external completion is a
    /// stall: invariant S1, judged by the Python scheduler's one function
    /// (`_external_wait_is_stall`) over the wakes of the pending promises, so
    /// both implementations count a stall the same way. The sweep takes the
    /// wake of a promise nobody holds away from this count.
    fn external_wait_is_stall(&self, py: Python<'_>, grace: f64) -> PyResult<bool> {
        let pending: Vec<Py<PyAny>> = self
            .promises
            .values()
            .filter(|p| p.status == Status::Pending)
            .filter_map(|p| p.wake.as_ref().map(|wake| wake.clone_ref(py)))
            .collect();
        let wakes = PyList::new(py, pending)?;
        self.spec()
            .external_wait_is_stall
            .bind(py)
            .call_python((wakes, grace))?
            .extract()
    }

    /// Raise `StepBudgetExceeded` when the armed step budget is spent (`owner`
    /// = the task about to wake, None = the root body): the Python scheduler's
    /// one check (`_check_armed_step_budget`), so both implementations fail a
    /// run past the budget with the same error.
    fn check_step_budget(&self, py: Python<'_>, owner: Owner) -> PyResult<()> {
        self.spec().check_step_budget.bind(py).call_python((owner,))?;
        Ok(())
    }

    /// The waitable keys that hold an entry owned by `tid`, in `waiters`'
    /// order — read from the reverse index, so a Cancel does not walk every
    /// parked waiter.
    fn keys_parked_by(&self, tid: Tid) -> Vec<WKey> {
        let Some(owned) = self.parked_keys_of.get(&Some(tid)) else {
            return Vec::new();
        };
        let mut keys: Vec<(u64, WKey)> = owned
            .keys()
            .map(|key| (self.waiters.seq_of(key).unwrap_or(u64::MAX), *key))
            .collect();
        keys.sort_unstable();
        keys.into_iter().map(|(_, key)| key).collect()
    }

    /// Returns the `on_cancel` callbacks to run (after the lock is released).
    fn cancel_abandoned_external_promises(&mut self, py: Python<'_>, parked_keys: &[WKey]) -> PyResult<Vec<Py<PyAny>>> {
        let mut callbacks = Vec::new();
        for key in parked_keys {
            if key.kind != WKind::Promise {
                continue;
            }
            let has_callbacks = match self.promises.get(&key.id) {
                Some(p) => {
                    p.status == Status::Pending
                        && p.cancel_callbacks.as_ref().is_some_and(|c| !c.is_empty())
                }
                None => false,
            };
            if !has_callbacks {
                continue;
            }
            let live = self
                .waiters
                .get(key)
                .is_some_and(|entries| entries.iter().any(|e| !self.is_owner_cancelled(e.owner())));
            if live {
                continue;
            }
            let entries = self.unpark_key(key);
            self.bury_entries(entries);
            let error = self.spec().cancelled_error(py)?;
            let promise = self.promises.get_mut(&key.id).expect("checked above");
            promise.status = Status::Cancelled;
            let old = promise.result.replace(error);
            let taken = promise.cancel_callbacks.take().unwrap_or_default();
            if let Some(old) = old {
                self.bury(old);
            }
            callbacks.extend(taken);
        }
        Ok(callbacks)
    }

    fn bury_entries(&mut self, entries: Vec<WaiterEntry>) {
        for entry in entries {
            match entry {
                WaiterEntry::Wait { k, .. } | WaiterEntry::WaitExternal { k, .. } => {
                    self.discard_k(k)
                }
                WaiterEntry::Group { .. } => {}
            }
        }
    }

    fn detach_parked_continuation(&mut self, tid: Tid) -> Option<KRef> {
        if let Some(k) = self.detach_from_waiters(tid) {
            return Some(k);
        }
        if let Some(k) = self.detach_from_ready(tid) {
            return Some(k);
        }
        self.detach_from_semaphores(tid)
    }

    /// Only the keys `tid` is parked on are read (`keys_parked_by`).
    fn detach_from_waiters(&mut self, tid: Tid) -> Option<KRef> {
        for key in self.keys_parked_by(tid) {
            let Some(entries) = self.waiters.get(&key) else {
                continue;
            };
            let found = entries.iter().position(|e| e.owner() == Some(tid));
            record_scan(Scan::Waiters, found.map_or(entries.len(), |index| index + 1));
            let Some(index) = found else {
                continue;
            };
            let mark = match &entries[index] {
                WaiterEntry::Group { group, .. } => {
                    let group = *group;
                    let state = self.groups.remove(&group);
                    if let Some(state) = state {
                        self.remove_group_waiters(group, &state.pending_keys);
                        return Some(state.waiter_k);
                    }
                    // A resolved group (cannot be parked) — nothing held.
                    return None;
                }
                WaiterEntry::WaitExternal { claimed, .. } => Some(claimed.clone()),
                WaiterEntry::Wait { .. } => None,
            };
            if let Some(mark) = mark {
                self.claim(&mark);
            }
            let entry = self.unpark_at(key, index);
            return match entry {
                WaiterEntry::Wait { k, .. } | WaiterEntry::WaitExternal { k, .. } => Some(k),
                WaiterEntry::Group { .. } => None,
            };
        }
        None
    }

    /// The heap is walked only when `tid` has a continuation queued
    /// (`queued_conts_of`).
    fn detach_from_ready(&mut self, tid: Tid) -> Option<KRef> {
        if !self.queued_conts_of.contains_key(&Some(tid)) {
            return None;
        }
        let found = self.ready.iter().position(|item| match &item.entry {
            ReadyEntry::Resume { owner, .. }
            | ReadyEntry::Raise { owner, .. }
            | ReadyEntry::SemResume { owner, .. } => *owner == Some(tid),
            ReadyEntry::New { .. } | ReadyEntry::WaitExternal { .. } => false,
        });
        record_scan(Scan::Ready, found.map_or(self.ready.len(), |index| index + 1));
        let item = self.ready_remove_at(found?);
        self.take_wake(item.seq);
        match item.entry {
            ReadyEntry::Resume { k, value, .. } => {
                self.bury(value);
                Some(k)
            }
            ReadyEntry::Raise { k, error, .. } => {
                self.bury(error);
                Some(k)
            }
            ReadyEntry::SemResume { k, sid, .. } => {
                self.return_inflight_permit(sid, tid);
                Some(k)
            }
            _ => None,
        }
    }

    fn detach_from_semaphores(&mut self, tid: Tid) -> Option<KRef> {
        for sem in self.semaphores.values_mut() {
            let found = sem.waiters.iter().position(|(owner, _)| *owner == Some(tid));
            record_scan(
                Scan::SemaphoreWaiters,
                found.map_or(sem.waiters.len(), |index| index + 1),
            );
            if let Some(index) = found {
                let (_, k) = sem.waiters.remove(index).expect("index valid");
                return Some(k);
            }
        }
        None
    }

    fn finish_cancelled(&mut self, py: Python<'_>, tid: Tid, error: Py<PyAny>) -> PyResult<()> {
        if let Some(task) = self.tasks.get_mut(&tid) {
            task.status = Status::Cancelled;
            if let Some(old) = task.result.replace(error) {
                self.bury(old);
            }
        }
        // Its queued entries are dead from now on (has_live_ready_entry).
        if let Some((counted, daemon)) = self.live_ready_of.remove(&Some(tid)) {
            self.count_live(daemon, -(counted as isize));
        }
        self.wake_waiters(
            py,
            WKey {
                kind: WKind::Task,
                id: tid,
            },
        )?;
        self.release_task_refs(tid);
        Ok(())
    }

    /// Marks a cancelled task as one nothing re-reads any more, so the sweep
    /// may remove it (see `TaskEntry::settled`).
    fn settle_cancelled(&mut self, tid: Tid) {
        if let Some(task) = self.tasks.get_mut(&tid) {
            task.settled = true;
        }
    }

    fn who(owner: Owner) -> String {
        match owner {
            None => "root".to_string(),
            Some(tid) => format!("task {tid}"),
        }
    }

    fn live_parked_waiter_summary(&self, include_daemons: bool) -> Vec<String> {
        let mut parked = Vec::new();
        record_scan(
            Scan::Waiters,
            self.waiters.iter().map(|(_, entries)| 1 + entries.len()).sum(),
        );
        for (key, entries) in self.waiters.iter() {
            for entry in entries {
                let owner = entry.owner();
                if self.is_owner_cancelled(owner) {
                    continue;
                }
                if !include_daemons && self.is_daemon(owner) {
                    continue;
                }
                parked.push(format!(
                    "{} ({}) on {} {}",
                    Self::who(owner),
                    entry.type_name(),
                    key.kind.name(),
                    key.id
                ));
            }
        }
        parked
    }

    fn abandoned_ready_summary(&self) -> Vec<String> {
        let mut abandoned = Vec::new();
        record_scan(Scan::Ready, self.ready.len());
        for item in &self.ready {
            match &item.entry {
                ReadyEntry::New { tid } => {
                    let cancelled = self
                        .tasks
                        .get(tid)
                        .is_some_and(|t| t.status == Status::Cancelled);
                    if !cancelled && !self.is_daemon(Some(*tid)) {
                        abandoned.push(format!("unstarted task {tid}"));
                    }
                }
                ReadyEntry::Resume { owner, .. } | ReadyEntry::Raise { owner, .. } => {
                    if !self.is_owner_cancelled(*owner) && !self.is_daemon(*owner) {
                        let kind = if matches!(item.entry, ReadyEntry::Resume { .. }) {
                            "resume"
                        } else {
                            "raise"
                        };
                        abandoned.push(format!("queued {kind} for {}", Self::who(*owner)));
                    }
                }
                ReadyEntry::SemResume { owner, sid, .. } => {
                    if !self.is_owner_cancelled(*owner) && !self.is_daemon(*owner) {
                        let owner_text = match owner {
                            Some(tid) => tid.to_string(),
                            None => "None".to_string(),
                        };
                        abandoned.push(format!(
                            "queued semaphore {sid} permit for task {owner_text}"
                        ));
                    }
                }
                ReadyEntry::WaitExternal { .. } => {}
            }
        }
        abandoned
    }

    /// Live semaphore waiters (pruning cancelled ones): sid → waiting task ids.
    /// Reads the task of each semaphore waiter, not every task row.
    fn live_semaphore_waiters(&mut self) -> BTreeMap<u64, Vec<Tid>> {
        let state: &mut State = self;
        let tasks = &state.tasks;
        let cancelled = |tid: Tid| tasks.get(&tid).is_some_and(|t| t.status == Status::Cancelled);
        let mut blocked = BTreeMap::new();
        let mut pruned_ks = Vec::new();
        for (sid, sem) in state.semaphores.iter_mut() {
            let before = sem.waiters.len();
            record_scan(Scan::SemaphoreWaiters, before);
            let mut kept = VecDeque::with_capacity(before);
            for (owner, k) in sem.waiters.drain(..) {
                if owner.is_some_and(cancelled) {
                    pruned_ks.push(k);
                } else {
                    kept.push_back((owner, k));
                }
            }
            sem.waiters = kept;
            if !sem.waiters.is_empty() {
                blocked.insert(
                    *sid,
                    sem.waiters.iter().filter_map(|(owner, _)| *owner).collect(),
                );
            }
        }
        for k in pruned_ks {
            self.discard_k(k);
        }
        blocked
    }

    fn unreleasable_semaphores(&self, blocked: &BTreeMap<u64, Vec<Tid>>) -> BTreeMap<u64, Vec<Tid>> {
        let mut candidates: BTreeSet<u64> = blocked.keys().copied().collect();
        let mut changed = true;
        while !candidates.is_empty() && changed {
            let parked: HashSet<Owner> = candidates
                .iter()
                .flat_map(|sid| self.semaphores[sid].waiters.iter().map(|(owner, _)| *owner))
                .collect();
            let pruned: Vec<u64> = candidates
                .iter()
                .copied()
                .filter(|sid| {
                    let holders = &self.semaphores[sid].holders;
                    holders.is_empty() || holders.iter().any(|h| !parked.contains(h))
                })
                .collect();
            for sid in &pruned {
                candidates.remove(sid);
            }
            changed = !pruned.is_empty();
        }
        candidates
            .into_iter()
            .map(|sid| (sid, blocked[&sid].clone()))
            .collect()
    }

    fn deadlock_error(&self, py: Python<'_>, blocked: &BTreeMap<u64, Vec<Tid>>, parked: Option<Vec<String>>) -> PyErr {
        let build = || -> PyResult<PyErr> {
            let dict = blocked_dict(py, blocked)?;
            let error = match parked {
                Some(parked) => self
                    .spec()
                    .deadlock_error_cls
                    .bind(py)
                    .call_python((dict, PyList::new(py, parked)?))?,
                None => self.spec().deadlock_error_cls.bind(py).call_python((dict,))?,
            };
            Ok(PyErr::from_value(error))
        };
        build().unwrap_or_else(|err| err)
    }

    fn raise_if_semaphore_cycle_unresolvable(&self, py: Python<'_>, blocked: &BTreeMap<u64, Vec<Tid>>) -> PyResult<()> {
        if blocked.is_empty() {
            return Ok(());
        }
        let doomed = self.unreleasable_semaphores(blocked);
        if !doomed.is_empty() {
            return Err(self.deadlock_error(py, &doomed, None));
        }
        Ok(())
    }

    fn has_pending_external_waiters(&self) -> bool {
        let mut looked = 0;
        let found = self.waiters.iter().any(|(key, entries)| {
            looked += 1;
            self.is_pending_external_waiter(key, entries)
        });
        record_scan(Scan::Waiters, looked);
        found
    }

    /// A live waiter on a pending external promise is under `key`.
    fn is_pending_external_waiter(&self, key: &WKey, entries: &[WaiterEntry]) -> bool {
        if key.kind != WKind::Promise {
            return false;
        }
        let Some(promise) = self.promises.get(&key.id) else {
            return false;
        };
        if !promise.external || promise.status.is_terminal() {
            return false;
        }
        entries.iter().any(|e| !self.is_owner_cancelled(e.owner()))
    }

    fn pick_next(&mut self, py: Python<'_>) -> PyResult<DoCtrl> {
        let mut held: Vec<HeapItem> = Vec::new();
        let result = self.pick_next_inner(py, &mut held);
        for item in held {
            self.ready_push(item);
        }
        if self.spec().index_self_check {
            self.check_indexes(py)?;
        }
        result
    }

    fn pick_next_inner(&mut self, py: Python<'_>, held: &mut Vec<HeapItem>) -> PyResult<DoCtrl> {
        let mut shield_deferred = false;
        loop {
            self.drain(py)?;
            while let Some(item) = self.ready_pop() {
                let wake = self.take_wake(item.seq);
                if step_budget_armed() {
                    // Only when a budget is armed (#3143): the default never
                    // reads the step count.
                    self.check_step_budget(py, item.entry.owner())?;
                }
                if shield_deferred
                    && !matches!(item.entry, ReadyEntry::WaitExternal { .. })
                    && self.is_live_daemon_entry(&item.entry)
                {
                    self.keep_wake(item.seq, wake);
                    held.push(item);
                    continue;
                }
                match item.entry {
                    ReadyEntry::New { tid } => {
                        let Some(task) = self.tasks.get_mut(&tid) else {
                            return Err(key_error(tid.to_string()));
                        };
                        if task.status == Status::Cancelled {
                            // Never started: skipping its start is the last
                            // read of its entry.
                            task.settled = true;
                            continue;
                        }
                        task.status = Status::Running;
                        let program = task.program.take();
                        let boundaries = task.inner_boundaries.take().unwrap_or_default();
                        let Some(program) = program else {
                            return Err(key_error("program"));
                        };
                        self.trace_entered(py, wake, Some(tid));
                        return Ok(start_task(py, self.core, tid, program, boundaries));
                    }
                    ReadyEntry::Resume { owner, k, value } => {
                        if self.is_owner_cancelled(owner) {
                            self.discard_k(k);
                            self.bury(value);
                            continue;
                        }
                        let k = self.take_k_or_empty(k);
                        let value = obj_value(py, &value);
                        self.trace_entered(py, wake, owner);
                        return Ok(DoCtrl::Resume { k, value });
                    }
                    ReadyEntry::SemResume { owner, k, sid } => {
                        if self.is_owner_cancelled(owner) {
                            if let Some(tid) = owner {
                                self.return_inflight_permit(sid, tid);
                            }
                            self.discard_k(k);
                            continue;
                        }
                        let k = self.take_k_or_empty(k);
                        self.trace_entered(py, wake, owner);
                        return Ok(DoCtrl::Resume {
                            k,
                            value: Value::None,
                        });
                    }
                    ReadyEntry::Raise { owner, k, error } => {
                        if self.is_owner_cancelled(owner) {
                            self.discard_k(k);
                            self.bury(error);
                            continue;
                        }
                        let k = self.take_k_or_empty(k);
                        self.trace_entered(py, wake, owner);
                        return Ok(DoCtrl::ResumeThrow {
                            k,
                            exception: Value::Opaque(PyShared::new(error)),
                        });
                    }
                    ReadyEntry::WaitExternal {
                        owner,
                        wk,
                        claimed,
                    } => {
                        if claimed.is_claimed() || self.is_owner_cancelled(owner) {
                            // A dead placeholder, popped only to be skipped.
                            record_scan(Scan::Ready, 1);
                            continue;
                        }
                        if self.has_live_ready_entry(false) {
                            self.keep_wake(item.seq, wake);
                            held.push(HeapItem {
                                neg_priority: item.neg_priority,
                                seq: item.seq,
                                entry: ReadyEntry::WaitExternal {
                                    owner,
                                    wk,
                                    claimed,
                                },
                            });
                            shield_deferred = true;
                            continue;
                        }
                        if !self.has_live_ready_entry(true) {
                            let blocked = self.live_semaphore_waiters();
                            self.raise_if_semaphore_cycle_unresolvable(py, &blocked)?;
                        }
                        self.drain_one_external(py)?;
                        self.drain(py)?;
                        if !claimed.is_claimed() {
                            let priority = self.spec().priority_external_wait;
                            self.enqueue(
                                ReadyEntry::WaitExternal {
                                    owner,
                                    wk,
                                    claimed,
                                },
                                priority,
                            );
                        }
                        continue;
                    }
                }
            }
            let blocked = self.live_semaphore_waiters();
            if !self.has_pending_external_waiters() {
                let parked = self.live_parked_waiter_summary(true);
                if !blocked.is_empty() || !parked.is_empty() {
                    return Err(self.deadlock_error(py, &blocked, Some(parked)));
                }
            } else {
                self.raise_if_semaphore_cycle_unresolvable(py, &blocked)?;
            }
            if self.waiters.is_empty() {
                return Ok(DoCtrl::Pure { value: Value::None });
            }
            self.drain_one_external(py)?;
        }
    }

    fn release_task_refs(&mut self, tid: Tid) {
        let Some(task) = self.tasks.get_mut(&tid) else {
            return;
        };
        let program = task.program.take();
        let definition = task.definition.take();
        task.inner_boundaries = None;
        task.spawn_site = None;
        if let Some(program) = program {
            self.bury(program);
        }
        if let Some(definition) = definition {
            self.bury(definition);
        }
    }

    fn resume_with_waitable_result(&mut self, py: Python<'_>, owner: Owner, k: KRef, key: WKey, priority: Option<i64>) -> PyResult<Option<i64>> {
        let (status, result) = self.waitable_status(py, key)?;
        Ok(match status {
            Status::Completed => Some(self.enqueue_resume(owner, k, none_or(py, result), priority)),
            Status::Failed => Some(self.enqueue_raise(owner, k, none_or(py, result), priority)),
            Status::Cancelled => {
                let error = self.spec().cancelled_error(py)?;
                Some(self.enqueue_raise(owner, k, error, priority))
            }
            _ => None,
        })
    }

    /// A pending external promise also gets the PRIORITY_EXTERNAL_WAIT
    /// placeholder, unless `park` (a Race with `priority=TaskPriority.IDLE`):
    /// then the waiter still counts for the blocking drain
    /// (`has_pending_external_waiters` reads `waiters`), but the sim clock
    /// driver may run.
    fn register_pending_waiter(&mut self, wk: WKey, kind: GroupKind, owner: Owner, group: u64, park: bool) {
        let external = wk.kind == WKind::Promise
            && self.promises.get(&wk.id).is_some_and(|p| p.external);
        let claimed = if external && !park {
            let claimed = ClaimMark::new();
            let priority = self.spec().priority_external_wait;
            self.enqueue(
                ReadyEntry::WaitExternal {
                    owner,
                    wk,
                    claimed: claimed.clone(),
                },
                priority,
            );
            Some(claimed)
        } else {
            None
        };
        self.park_waiter(
            wk,
            WaiterEntry::Group {
                kind,
                owner,
                group,
                claimed,
            },
        );
    }

    /// `remove_gather_waiters` / `remove_race_waiters`.
    fn remove_group_waiters(&mut self, group: u64, pending_keys: &[WKey]) {
        let keys: BTreeSet<WKey> = pending_keys.iter().copied().collect();
        for wk in keys {
            for mark in self.withdraw_group_at(wk, group) {
                self.claim(&mark);
            }
        }
    }

    fn resolve_group_with_error(&mut self, group: u64, error: Py<PyAny>) -> Option<i64> {
        let state = self.groups.remove(&group)?;
        self.remove_group_waiters(group, &state.pending_keys);
        Some(self.enqueue_raise(state.owner, state.waiter_k, error, None))
    }

    fn wake_gather_waiter(&mut self, py: Python<'_>, group: u64, completed: WKey) -> PyResult<Option<i64>> {
        if !self.groups.contains_key(&group) {
            return Ok(None);
        }
        let (status, result) = self.waitable_status(py, completed)?;
        match status {
            Status::Failed => return Ok(self.resolve_group_with_error(group, none_or(py, result))),
            Status::Cancelled => {
                let error = self.spec().cancelled_error(py)?;
                return Ok(self.resolve_group_with_error(group, error));
            }
            Status::Completed => {}
            _ => return Ok(None),
        }
        let state = self.groups.get_mut(&group).expect("checked above");
        state.remaining -= 1;
        if state.remaining != 0 {
            return Ok(None);
        }
        let state = self.groups.remove(&group).expect("checked above");
        let mut results = Vec::with_capacity(state.keys.len());
        for wk in &state.keys {
            results.push(none_or(py, self.waitable_status(py, *wk)?.1));
        }
        let list = PyList::new(py, results)?.into_any().unbind();
        Ok(Some(self.enqueue_resume(state.owner, state.waiter_k, list, None)))
    }

    fn wake_race_waiter(&mut self, py: Python<'_>, group: u64, completed: WKey) -> PyResult<Option<i64>> {
        if !self.groups.contains_key(&group) {
            return Ok(None);
        }
        let (status, result) = self.waitable_status(py, completed)?;
        if !status.is_terminal() {
            return Ok(None);
        }
        let state = self.groups.remove(&group).expect("checked above");
        self.remove_group_waiters(group, &state.pending_keys);
        Ok(Some(match status {
            Status::Completed => {
                self.enqueue_resume(state.owner, state.waiter_k, none_or(py, result), None)
            }
            Status::Failed => {
                self.enqueue_raise(state.owner, state.waiter_k, none_or(py, result), None)
            }
            _ => {
                let error = self.spec().cancelled_error(py)?;
                self.enqueue_raise(state.owner, state.waiter_k, error, None)
            }
        }))
    }

    fn wake_waiters(&mut self, py: Python<'_>, completed: WKey) -> PyResult<Option<i64>> {
        let entries = self.unpark_key(&completed);
        let mut woken_min: Option<i64> = None;
        for entry in entries {
            let queued_at = match entry {
                WaiterEntry::Wait {
                    owner,
                    k,
                    wake_priority,
                } => self.resume_with_waitable_result(py, owner, k, completed, wake_priority)?,
                WaiterEntry::WaitExternal {
                    owner,
                    k,
                    claimed,
                    wake_priority,
                } => {
                    self.claim(&claimed);
                    self.resume_with_waitable_result(py, owner, k, completed, wake_priority)?
                }
                WaiterEntry::Group {
                    kind,
                    group,
                    claimed,
                    ..
                } => {
                    if let Some(claimed) = claimed {
                        self.claim(&claimed);
                    }
                    match kind {
                        GroupKind::Gather => self.wake_gather_waiter(py, group, completed)?,
                        GroupKind::Race => self.wake_race_waiter(py, group, completed)?,
                    }
                }
            };
            if let Some(q) = queued_at {
                if woken_min.is_none_or(|m| q < m) {
                    woken_min = Some(q);
                }
            }
        }
        Ok(woken_min)
    }

    fn pop_live_semaphore_waiter(&mut self, sid: u64) -> Option<(Owner, KRef)> {
        loop {
            let waiter = self.semaphores.get_mut(&sid)?.waiters.pop_front()?;
            if self.is_owner_cancelled(waiter.0) {
                self.discard_k(waiter.1);
                continue;
            }
            return Some(waiter);
        }
    }

    fn grant_permit_to_next_waiter(&mut self, sid: u64) -> bool {
        let Some((owner, k)) = self.pop_live_semaphore_waiter(sid) else {
            return false;
        };
        if let Some(sem) = self.semaphores.get_mut(&sid) {
            sem.holders.push(owner);
        }
        let priority = self.task_priority(owner);
        self.enqueue(ReadyEntry::SemResume { owner, k, sid }, priority);
        true
    }

    fn return_inflight_permit(&mut self, sid: u64, cancelled_tid: Tid) {
        if let Some(sem) = self.semaphores.get_mut(&sid) {
            if let Some(index) = sem.holders.iter().position(|h| *h == Some(cancelled_tid)) {
                sem.holders.remove(index);
            }
        }
        if !self.grant_permit_to_next_waiter(sid) {
            if let Some(sem) = self.semaphores.get_mut(&sid) {
                sem.permits += 1;
            }
        }
    }

    // --- effect dispatch ----------------------------------------------------

    fn dispatch(&mut self, py: Python<'_>, current: Owner, kind: Kind, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        if self.spec().index_self_check {
            self.check_indexes(py)?;
        }
        self.drain(py)?;
        if matches!(kind, Kind::Wait | Kind::Gather | Kind::Race | Kind::AcquireSemaphore)
            && self.cancel_pending(current)
        {
            return self.recancel_at_wait(py, current, kind, effect, k);
        }
        match kind {
            Kind::ShieldEnter => {
                if let Some(task) = current.and_then(|tid| self.tasks.get_mut(&tid)) {
                    task.shield += 1;
                }
                self.resume_now(py, k, py.None())
            }
            Kind::ShieldExit => {
                if let Some(task) = current.and_then(|tid| self.tasks.get_mut(&tid)) {
                    task.shield = task.shield.saturating_sub(1);
                }
                self.resume_now(py, k, py.None())
            }
            Kind::Spawn => self.on_spawn(py, current, effect, k),
            Kind::TaskCompleted => self.on_task_completed(py, effect, k),
            Kind::Wait => self.on_wait(py, current, effect, k),
            Kind::Gather => self.on_gather(py, current, effect, k),
            Kind::Race => self.on_race(py, current, effect, k),
            Kind::Cancel => self.on_cancel(py, current, effect, k),
            Kind::Discard => self.on_discard(py, current, effect, k),
            Kind::CreatePromise => {
                let pid = self.alloc_promise(py, false);
                let registrar = self.core.registrar(py)?;
                let kwargs = PyDict::new(py);
                kwargs.set_item("_register", registrar)?;
                let handle = self
                    .spec()
                    .promise_cls
                    .bind(py)
                    .call_python_with(&(pid,).into_pyobject(py)?, Some(&kwargs))?;
                self.register_handle(
                    py,
                    WKey {
                        kind: WKind::Promise,
                        id: pid,
                    },
                    &handle,
                )?;
                self.resume_now(py, k, handle.unbind())
            }
            Kind::CompletePromise => self.on_settle_promise(py, current, effect, k, true),
            Kind::FailPromise => self.on_settle_promise(py, current, effect, k, false),
            Kind::CreateExternalPromise => {
                let pid = self.alloc_promise(py, true);
                let wake = self.spec().external_wake_of.bind(py).call_python((effect,))?;
                if !wake.is_none() {
                    if let Some(promise) = self.promises.get_mut(&pid) {
                        promise.wake = Some(wake.unbind());
                    }
                }
                let kwargs = PyDict::new(py);
                kwargs.set_item("_register", self.core.registrar(py)?)?;
                kwargs.set_item("_bind_cancel", self.core.cancel_binder(py)?)?;
                // The run its external-complete events name (emitted by ExternalPromise itself).
                kwargs.set_item("_run", self.spec().trace_run)?;
                let handle = self
                    .spec()
                    .external_promise_cls
                    .bind(py)
                    .call_python_with(&(pid, self.core.queue_obj(py)?).into_pyobject(py)?, Some(&kwargs))?;
                self.register_handle(
                    py,
                    WKey {
                        kind: WKind::Promise,
                        id: pid,
                    },
                    &handle,
                )?;
                self.resume_now(py, k, handle.unbind())
            }
            Kind::Introspection => {
                let dict = PyDict::new(py);
                dict.set_item("tasks", self.tasks.len())?;
                dict.set_item("promises", self.promises.len())?;
                dict.set_item("semaphores", self.semaphores.len())?;
                dict.set_item("waiters", self.waiters.len())?;
                dict.set_item("ready", self.ready.len())?;
                dict.set_item("handle_refs", self.handle_refs.len())?;
                dict.set_item(
                    "handle_ref_total",
                    self.handle_refs.values().map(Vec::len).sum::<usize>(),
                )?;
                self.resume_now(py, k, dict.into_any().unbind())
            }
            Kind::CreateSemaphore => {
                let permits: i64 = effect.getattr(pyo3::intern!(py, "permits"))?.extract()?;
                if permits < 1 {
                    return Err(PyValueError::new_err("permits must be >= 1"));
                }
                let sid = self.fresh_id(py);
                self.semaphores.insert(
                    sid,
                    SemEntry {
                        permits,
                        max_permits: permits,
                        waiters: VecDeque::new(),
                        holders: Vec::new(),
                    },
                );
                let handle = self.spec().semaphore_cls.bind(py).call_python((sid,))?.unbind();
                self.resume_now(py, k, handle)
            }
            Kind::AcquireSemaphore => {
                let sid = semaphore_id(py, effect)?;
                let sem = self
                    .semaphores
                    .get_mut(&sid)
                    .ok_or_else(|| key_error(sid.to_string()))?;
                if sem.permits > 0 {
                    sem.permits -= 1;
                    sem.holders.push(current);
                    return self.resume_now(py, k, py.None());
                }
                sem.waiters.push_back((current, k));
                Ok(Outcome::Ctrl(self.pick_next(py)?))
            }
            Kind::ReleaseSemaphore => {
                let sid = semaphore_id(py, effect)?;
                if !self.semaphores.contains_key(&sid) {
                    return Err(key_error(sid.to_string()));
                }
                let transferred = self.grant_permit_to_next_waiter(sid);
                let sem = self.semaphores.get_mut(&sid).expect("checked above");
                if !transferred && sem.permits >= sem.max_permits {
                    return Err(PyRuntimeError::new_err("semaphore released too many times"));
                }
                if let Some(index) = sem.holders.iter().position(|h| *h == current) {
                    sem.holders.remove(index);
                }
                if !transferred {
                    sem.permits += 1;
                }
                self.resume_now(py, k, py.None())
            }
        }
    }

    /// `r = yield Resume(k, value); return r`.
    fn resume_now(&mut self, py: Python<'_>, k: KRef, value: Py<PyAny>) -> PyResult<Outcome> {
        let k = self.take_k_or_empty(k);
        Ok(Outcome::Ctrl(DoCtrl::Resume {
            k,
            value: obj_value(py, &value),
        }))
    }

    /// `return (yield ResumeThrow(k, error))`.
    fn throw_now(&mut self, k: KRef, error: Py<PyAny>) -> Outcome {
        let k = self.take_k_or_empty(k);
        Outcome::Ctrl(DoCtrl::ResumeThrow {
            k,
            exception: Value::Opaque(PyShared::new(error)),
        })
    }

    fn on_spawn(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        // get_inner_boundaries(k): the boundary stack between the yield site
        // and this scheduler prompt (the last entry), innermost first.
        let (boundaries, spawn_site) = {
            let cont = self.conts.get(&k).expect("the performing continuation");
            let mut boundaries = cont.boundary_callables().ok_or_else(|| {
                PyRuntimeError::new_err("GetBoundaries: continuation has no detached fiber chain")
            })?;
            if let Some((last_kind, _)) = boundaries.last() {
                if *last_kind != BoundaryKind::Handler {
                    return Err(PyRuntimeError::new_err(
                        "get_inner_boundaries: expected the catching handler as the last \
                         chain entry, got kind='observer'",
                    ));
                }
                boundaries.pop();
            }
            // The spawn site: the name the spawner gave (`Spawn.site`), else the
            // innermost frame of the yield site.
            let named: Option<String> = match effect.getattr(pyo3::intern!(py, "site")) {
                Ok(site) => site.extract()?,
                Err(_) => None,
            };
            let spawn_site = named.or_else(|| {
                cont.first_source_location()
                    .map(|loc| format!("{}  {}:{}", loc.func_name, loc.source_file, loc.source_line))
            });
            (boundaries, spawn_site)
        };
        let program = effect.getattr(pyo3::intern!(py, "program"))?.unbind();
        // `_program_definition`, read here without calling into Python.
        let definition = match program.bind(py).cast::<PyCall>() {
            Ok(call) => call.get().function.get().function.clone_ref(py),
            Err(_) => program.bind(py).get_type().into_any().unbind(),
        };
        let priority: i64 = effect.getattr(pyo3::intern!(py, "priority"))?.extract()?;
        let daemon: bool = effect.getattr(pyo3::intern!(py, "daemon"))?.is_truthy()?;
        let tid = self.fresh_id(py);
        self.tasks.insert(
            tid,
            TaskEntry {
                status: Status::Pending,
                result: None,
                program: Some(program),
                priority,
                daemon,
                inner_boundaries: Some(boundaries),
                spawn_site: Some(spawn_site),
                settled: false,
                definition: Some(definition),
                retrieved: false,
                unretrieved: None,
                frames_kept_from: None,
                shield: 0,
            },
        );
        if traced() {
            // #4188: the parent (the task that performed Spawn — None for the root) and the child, so the
            // task tree can be rebuilt from the events.
            let site = self.site_of(Some(tid));
            self.trace_event(py, "spawned", |fields| {
                fields.set_item("tid", tid)?;
                fields.set_item("parent", current)?;
                fields.set_item("site", site)?;
                Ok(())
            });
        }
        self.enqueue(ReadyEntry::New { tid }, priority);
        let handle = self.spec().task_cls.bind(py).call_python((tid,))?;
        self.register_handle(
            py,
            WKey {
                kind: WKind::Task,
                id: tid,
            },
            &handle,
        )?;
        self.enqueue_resume(current, k, handle.unbind(), None);
        Ok(Outcome::Ctrl(self.pick_next(py)?))
    }

    fn on_task_completed(&mut self, py: Python<'_>, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let tid: Tid = effect.getattr(pyo3::intern!(py, "task_id"))?.extract()?;
        let r = effect.getattr(pyo3::intern!(py, "result"))?;
        let status = self
            .tasks
            .get(&tid)
            .map(|t| t.status)
            .ok_or_else(|| key_error(tid.to_string()))?;
        let error: Option<Bound<'_, PyAny>> = if let Ok(ok) = r.cast::<PyResultOk>() {
            let _ = ok;
            None
        } else if let Ok(err) = r.cast::<PyResultErr>() {
            Some(err.get().error.bind(py).clone())
        } else {
            let is_ok = r.hasattr("is_ok")? && r.call_python_method(pyo3::intern!(py, "is_ok"), ())?.is_truthy()?;
            if is_ok {
                None
            } else if r.hasattr("error")? {
                Some(r.getattr("error")?)
            } else {
                Some(r.clone())
            }
        };
        let cancelled_error = self.spec().task_cancelled_error.bind(py).clone();
        if status == Status::Cancelled {
            // A task dropped by the Cancel fallback ran to its end after all:
            // nothing reads its entry any more.
            self.release_task_refs(tid);
            self.settle_cancelled(tid);
        } else if status == Status::Cancelling
            && error
                .as_ref()
                .is_none_or(|e| e.is_instance(&cancelled_error).unwrap_or(false))
        {
            let error = match error {
                Some(e) => {
                    // The unwound TaskCancelledError's traceback holds the
                    // task's frames, and they hold its entry and the handles it
                    // touched — a cycle that keeps those handles alive (so
                    // their entries unswept) until a gc pass. Waiters only need
                    // the error type.
                    e.setattr(pyo3::intern!(py, "__traceback__"), py.None())?;
                    e.unbind()
                }
                None => self.spec().cancelled_error(py)?,
            };
            self.finish_cancelled(py, tid, error)?;
            self.settle_cancelled(tid);
        } else {
            match error {
                None => {
                    let value = r.getattr("value")?.unbind();
                    let task = self.tasks.get_mut(&tid).expect("checked above");
                    task.status = Status::Completed;
                    if let Some(old) = task.result.replace(value) {
                        self.bury(old);
                    }
                }
                Some(error) => {
                    let spawn_site = self
                        .tasks
                        .get(&tid)
                        .and_then(|t| t.spawn_site.clone())
                        .map(|site| match site {
                            Some(s) => s.into_pyobject(py).map(|s| s.into_any().unbind()),
                            None => Ok(py.None()),
                        })
                        .unwrap_or_else(|| Ok("".into_pyobject(py)?.into_any().unbind()))?;
                    // Nothing has claimed the outcome yet: describe the
                    // exception now, while the program and spawn site are
                    // still held.
                    let unretrieved = {
                        let task = self.tasks.get(&tid).expect("checked above");
                        if task.retrieved || error.is_instance(&cancelled_error)? {
                            None
                        } else {
                            let definition = task
                                .definition
                                .as_ref()
                                .map_or_else(|| py.None(), |d| d.clone_ref(py));
                            let site = task.spawn_site.clone().flatten();
                            Some(
                                self.spec()
                                    .describe_unretrieved_exception
                                    .bind(py)
                                    .call_python((tid, definition, site, &error))?
                                    .extract::<String>()?,
                            )
                        }
                    };
                    if error.is_instance_of::<PyBaseException>() {
                        if let Ok(tb) = error.getattr("__doeff_traceback__") {
                            let entry = PyDict::new(py);
                            entry.set_item("kind", "spawn_boundary")?;
                            entry.set_item("task_id", tid)?;
                            entry.set_item("spawn_site", spawn_site)?;
                            tb.call_python_method(pyo3::intern!(py, "insert"), (0, entry))?;
                        }
                    }
                    // The failure site's frames; the sweep lets go only of the
                    // waiter frames prepended to them (`queue_waiter_frames`).
                    let kept_from = traceback_at_failure(py, &error)?;
                    let task = self.tasks.get_mut(&tid).expect("checked above");
                    task.status = Status::Failed;
                    task.unretrieved = unretrieved;
                    let old_kept_from = task.frames_kept_from.replace(kept_from);
                    if let Some(old) = task.result.replace(error.unbind()) {
                        self.bury(old);
                    }
                    if let Some(old) = old_kept_from {
                        self.bury(old);
                    }
                }
            }
            self.wake_waiters(
                py,
                WKey {
                    kind: WKind::Task,
                    id: tid,
                },
            )?;
            self.release_task_refs(tid);
        }
        let next = self.pick_next(py)?;
        // The completing task's continuation is never resumed.
        self.discard_k(k);
        Ok(Outcome::Ctrl(next))
    }

    /// `current` is cancelled and outside `shielded`: its next wait raises
    /// (the Python version's `cancel_pending`, Cancel's docstring).
    fn cancel_pending(&self, current: Owner) -> bool {
        current
            .and_then(|tid| self.tasks.get(&tid))
            .is_some_and(|task| task.status == Status::Cancelling && task.shield == 0)
    }

    /// A cancelled task is cancelled again at every wait until it ends: a Try
    /// that turned the cancellation into Err does not let the task finish more
    /// waiting work. The external work it was about to wait on is stopped, as
    /// Cancel stops the work a parked task waits on (#498).
    fn recancel_at_wait(&mut self, py: Python<'_>, current: Owner, kind: Kind, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let error = self.spec().cancelled_error(py)?;
        let keys = self.waited_keys(py, kind, effect)?;
        let callbacks = self.cancel_abandoned_external_promises(py, &keys)?;
        if callbacks.is_empty() {
            return Ok(self.throw_now(k, error));
        }
        Ok(Outcome::RecancelCallbacks {
            k,
            callbacks,
            tid: current,
            error,
        })
    }

    /// The waitables a Wait / Gather / Race names (none for an AcquireSemaphore or a misused
    /// Wait / Gather / Race — its branch throws), the Python version's `waited_keys`.
    fn waited_keys(&self, py: Python<'_>, kind: Kind, effect: &Bound<'_, PyAny>) -> PyResult<Vec<WKey>> {
        let items: Vec<Bound<'_, PyAny>> = match kind {
            Kind::Wait => vec![effect.getattr(pyo3::intern!(py, "task"))?],
            Kind::Gather | Kind::Race => effect
                .getattr(pyo3::intern!(py, "tasks"))?
                .try_iter()?
                .collect::<PyResult<_>>()?,
            _ => return Ok(Vec::new()),
        };
        let mut keys = Vec::with_capacity(items.len());
        for item in &items {
            match self.waitable_key(py, effect, item) {
                Ok(key) => keys.push(key),
                Err(_) => return Ok(Vec::new()),
            }
        }
        Ok(keys)
    }

    fn on_wait(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let wk = self.waitable_key(py, effect, &effect.getattr(pyo3::intern!(py, "task"))?)?;
        self.mark_retrieved(wk);
        let (status, result) = self.waitable_status(py, wk)?;
        match status {
            Status::Completed => return self.resume_now(py, k, none_or(py, result)),
            Status::Failed => return Ok(self.throw_now(k, none_or(py, result))),
            Status::Cancelled => {
                let error = self.spec().cancelled_error(py)?;
                return Ok(self.throw_now(k, error));
            }
            _ => {}
        }
        let priority_obj = effect.getattr(pyo3::intern!(py, "priority"))?;
        let priority: Option<i64> = if priority_obj.is_none() {
            None
        } else {
            Some(priority_obj.extract()?)
        };
        let external = wk.kind == WKind::Promise
            && self.promises.get(&wk.id).is_some_and(|p| p.external);
        if external {
            if priority == Some(self.spec().priority_idle) {
                self.park_waiter(
                    wk,
                    WaiterEntry::Wait {
                        owner: current,
                        k,
                        wake_priority: None,
                    },
                );
            } else {
                let claimed = ClaimMark::new();
                self.park_waiter(
                    wk,
                    WaiterEntry::WaitExternal {
                        owner: current,
                        k,
                        claimed: claimed.clone(),
                        wake_priority: priority,
                    },
                );
                let shield = self.spec().priority_external_wait;
                self.enqueue(
                    ReadyEntry::WaitExternal {
                        owner: current,
                        wk,
                        claimed,
                    },
                    shield,
                );
            }
        } else {
            self.park_waiter(
                wk,
                WaiterEntry::Wait {
                    owner: current,
                    k,
                    wake_priority: priority,
                },
            );
        }
        Ok(Outcome::Ctrl(self.pick_next(py)?))
    }

    fn on_gather(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let tasks = effect.getattr(pyo3::intern!(py, "tasks"))?;
        let mut wks = Vec::new();
        for t in tasks.try_iter()? {
            wks.push(self.waitable_key(py, effect, &t?)?);
        }
        // Every task given to the Gather is claimed, also a sibling that fails
        // after the fail-fast (asyncio.gather retrieves it too).
        for wk in &wks {
            self.mark_retrieved(*wk);
        }
        let mut pending = Vec::new();
        for wk in &wks {
            let (status, result) = self.waitable_status(py, *wk)?;
            match status {
                Status::Failed => return Ok(self.throw_now(k, none_or(py, result))),
                Status::Cancelled => {
                    let error = self.spec().cancelled_error(py)?;
                    return Ok(self.throw_now(k, error));
                }
                s if !s.is_terminal() => pending.push(*wk),
                _ => {}
            }
        }
        if pending.is_empty() {
            let mut results = Vec::with_capacity(wks.len());
            for wk in &wks {
                results.push(none_or(py, self.waitable_status(py, *wk)?.1));
            }
            let list = PyList::new(py, results)?.into_any().unbind();
            return self.resume_now(py, k, list);
        }
        let group = self.next_group;
        self.next_group += 1;
        self.groups.insert(
            group,
            Group {
                owner: current,
                waiter_k: k,
                keys: wks,
                pending_keys: pending.clone(),
                remaining: pending.len(),
            },
        );
        for wk in pending {
            self.register_pending_waiter(wk, GroupKind::Gather, current, group, false);
        }
        Ok(Outcome::Ctrl(self.pick_next(py)?))
    }

    fn on_race(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let tasks: Vec<Bound<'_, PyAny>> = effect
            .getattr(pyo3::intern!(py, "tasks"))?
            .try_iter()?
            .collect::<PyResult<_>>()?;
        if tasks.is_empty() {
            let error = PyValueError::new_err("Race() requires at least one Task or Future to race");
            return Ok(self.throw_now(k, error.value(py).clone().into_any().unbind()));
        }
        // Every waitable is checked before any is read: a settled first one does not let a
        // program in a later place through.
        let wks: Vec<WKey> = tasks
            .iter()
            .map(|t| self.waitable_key(py, effect, t))
            .collect::<PyResult<_>>()?;
        // Every task given to the Race is claimed, also a loser that fails
        // after the Race was decided.
        for &wk in &wks {
            self.mark_retrieved(wk);
        }
        for &wk in &wks {
            let (status, result) = self.waitable_status(py, wk)?;
            match status {
                Status::Completed => return self.resume_now(py, k, none_or(py, result)),
                Status::Failed => return Ok(self.throw_now(k, none_or(py, result))),
                Status::Cancelled => {
                    let error = self.spec().cancelled_error(py)?;
                    return Ok(self.throw_now(k, error));
                }
                _ => {}
            }
        }
        let mut pending = Vec::new();
        for wk in wks {
            if !self.waitable_status(py, wk)?.0.is_terminal() {
                pending.push(wk);
            }
        }
        if !pending.is_empty() {
            // `priority` is the park mode (validated by Race itself): None or TaskPriority.IDLE.
            let priority_obj = effect.getattr(pyo3::intern!(py, "priority"))?;
            let park = !priority_obj.is_none()
                && priority_obj.extract::<i64>()? == self.spec().priority_idle;
            let group = self.next_group;
            self.next_group += 1;
            self.groups.insert(
                group,
                Group {
                    owner: current,
                    waiter_k: k,
                    keys: Vec::new(),
                    pending_keys: pending.clone(),
                    remaining: 0,
                },
            );
            for wk in pending {
                self.register_pending_waiter(wk, GroupKind::Race, current, group, park);
            }
        }
        Ok(Outcome::Ctrl(self.pick_next(py)?))
    }

    fn on_cancel(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef) -> PyResult<Outcome> {
        let tid = self.cancel_target(py, effect)?;
        self.mark_retrieved(WKey {
            kind: WKind::Task,
            id: tid,
        });
        let status = self.tasks.get(&tid).map(|t| t.status);
        let mut callbacks = Vec::new();
        match status {
            Some(Status::Pending) => {
                let error = self.spec().cancelled_error(py)?;
                self.finish_cancelled(py, tid, error)?;
            }
            Some(Status::Running) | Some(Status::Cancelling)
                if self.tasks.get(&tid).is_some_and(|t| t.shield > 0) =>
            {
                // Inside shielded(): nothing is thrown into the region; the
                // cancellation lands at the first wait after it (cancel_pending).
                self.tasks.get_mut(&tid).expect("present").status = Status::Cancelling;
            }
            Some(Status::Running) | Some(Status::Cancelling) => {
                self.tasks.get_mut(&tid).expect("present").status = Status::Cancelling;
                if current == Some(tid) {
                    let error = self.spec().cancelled_error(py)?;
                    return Ok(self.throw_now(k, error));
                }
                let parked_keys = self.keys_parked_by(tid);
                match self.detach_parked_continuation(tid) {
                    None => {
                        self.spec().logger.bind(py).call_python_method(
                            pyo3::intern!(py, "warning"),
                            (
                                "Cancel(task %s): the scheduler does not hold its continuation; \
                                 the task is dropped without running its except/finally blocks",
                                tid,
                            ),
                        )?;
                        let error = self.spec().cancelled_error(py)?;
                        self.finish_cancelled(py, tid, error)?;
                    }
                    Some(cont) => {
                        let error = self.spec().cancelled_error(py)?;
                        self.enqueue_raise(Some(tid), cont, error, None);
                    }
                }
                callbacks = self.cancel_abandoned_external_promises(py, &parked_keys)?;
            }
            _ => {}
        }
        if callbacks.is_empty() {
            return self.resume_now(py, k, py.None());
        }
        Ok(Outcome::CancelCallbacks { k, callbacks })
    }

    /// A hard kill (the Python `Discard` branch, line for line): the task's
    /// continuation is dropped, never resumed or thrown into, so no
    /// except/finally runs.
    fn on_discard(
        &mut self,
        py: Python<'_>,
        current: Owner,
        effect: &Bound<'_, PyAny>,
        k: KRef,
    ) -> PyResult<Outcome> {
        let tid = self.cancel_target(py, effect)?;
        self.mark_retrieved(WKey {
            kind: WKind::Task,
            id: tid,
        });
        let status = self.tasks.get(&tid).map(|t| t.status);
        let mut callbacks = Vec::new();
        match status {
            Some(Status::Pending) | Some(Status::Running) | Some(Status::Cancelling) => {
                if current == Some(tid) {
                    // Self-discard: this Discard is where the task ends; its
                    // continuation k is dropped and the next ready task runs.
                    let error = self.spec().cancelled_error(py)?;
                    self.finish_cancelled(py, tid, error)?;
                    self.settle_cancelled(tid);
                    self.discard_k(k);
                    return Ok(Outcome::Ctrl(self.pick_next(py)?));
                }
                // A pending task has no continuation yet (pick_next skips the
                // start of a cancelled task); a started one is detached from
                // wherever it is parked and dropped with it.
                let parked_keys = self.keys_parked_by(tid);
                let dropped = self.detach_parked_continuation(tid);
                if let Some(cont) = dropped {
                    self.discard_k(cont);
                }
                let error = self.spec().cancelled_error(py)?;
                self.finish_cancelled(py, tid, error)?;
                if dropped.is_some() {
                    // The continuation the scheduler held is dropped, so the
                    // task never runs again.
                    self.settle_cancelled(tid);
                }
                // Stop the external work the task was parked on (#498).
                callbacks = self.cancel_abandoned_external_promises(py, &parked_keys)?;
            }
            Some(Status::Completed) | Some(Status::Failed) | Some(Status::Cancelled) | None => {}
        }
        if callbacks.is_empty() {
            return self.resume_now(py, k, py.None());
        }
        Ok(Outcome::CancelCallbacks { k, callbacks })
    }

    fn on_settle_promise(&mut self, py: Python<'_>, current: Owner, effect: &Bound<'_, PyAny>, k: KRef, complete: bool) -> PyResult<Outcome> {
        let name = if complete { "CompletePromise" } else { "FailPromise" };
        let pid: u64 = effect
            .getattr(pyo3::intern!(py, "promise"))?
            .getattr(pyo3::intern!(py, "promise_id"))?
            .extract()?;
        let promise = self
            .promises
            .get(&pid)
            .ok_or_else(|| key_error(pid.to_string()))?;
        if promise.external {
            let how = if complete {
                "ExternalPromise.complete()"
            } else {
                "ExternalPromise.fail()"
            };
            let error = PyRuntimeError::new_err(format!(
                "{name} on external promise {pid}: resolve it through {how} instead"
            ));
            return Ok(self.throw_now(k, error.value(py).clone().into_any().unbind()));
        }
        if promise.status != Status::Pending {
            let error = PyRuntimeError::new_err(format!(
                "{name} on promise {pid} which is already {}",
                promise.status.name()
            ));
            return Ok(self.throw_now(k, error.value(py).clone().into_any().unbind()));
        }
        let value = if complete {
            effect.getattr(pyo3::intern!(py, "value"))?.unbind()
        } else {
            effect.getattr(pyo3::intern!(py, "error"))?.unbind()
        };
        // `CompletePromise(..., yield_to_woken=False)`: the completer keeps
        // its turn; FailPromise always yields.
        let yield_to_woken: bool = if complete {
            effect
                .getattr(pyo3::intern!(py, "yield_to_woken"))?
                .extract()?
        } else {
            true
        };
        let promise = self.promises.get_mut(&pid).expect("checked above");
        promise.status = if complete {
            Status::Completed
        } else {
            Status::Failed
        };
        if !complete {
            promise.frames_kept_from = Some(traceback_at_failure(py, value.bind(py))?);
        }
        promise.result = Some(value);
        let woken_min = self.wake_waiters(
            py,
            WKey {
                kind: WKind::Promise,
                id: pid,
            },
        )?;
        if !yield_to_woken {
            // The woken tasks are already queued and run when the completer
            // next waits.
            return self.resume_now(py, k, py.None());
        }
        let own = self.task_priority(current);
        let completer_priority = match woken_min {
            None => own,
            Some(w) => own.min(w),
        };
        self.enqueue_resume(current, k, py.None(), Some(completer_priority));
        Ok(Outcome::Ctrl(self.pick_next(py)?))
    }
}

fn none_or(py: Python<'_>, value: Option<Py<PyAny>>) -> Py<PyAny> {
    value.unwrap_or_else(|| py.None())
}

fn semaphore_id(py: Python<'_>, effect: &Bound<'_, PyAny>) -> PyResult<u64> {
    effect
        .getattr(pyo3::intern!(py, "semaphore"))?
        .getattr(pyo3::intern!(py, "sem_id"))?
        .extract()
}

fn blocked_dict<'py>(py: Python<'py>, blocked: &BTreeMap<u64, Vec<Tid>>) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (sid, tids) in blocked {
        dict.set_item(sid, PyList::new(py, tids)?)?;
    }
    Ok(dict)
}

/// The DoCtrl that starts task `tid`: its program re-wrapped with the
/// boundaries captured at the spawn site, run under the task's own scheduler
/// prompt by a task wrapper (the Python version's `make_handler(tid)(
/// wrap_task(tid, prog))`).
fn start_task(
    py: Python<'_>,
    core: &Arc<Core>,
    tid: Tid,
    program: Py<PyAny>,
    boundaries: Vec<(BoundaryKind, CallableRef)>,
) -> DoCtrl {
    let _ = py;
    let stream = TaskWrapStream {
        core: core.clone(),
        tid,
        phase: Phase::Start {
            program,
            boundaries,
        },
    };
    DoCtrl::WithHandler {
        handler: Value::Callable(core.handler(Some(tid))),
        body: Box::new(DoCtrl::Expand {
            expr: Box::new(DoCtrl::Pure {
                value: Value::Stream(IRStreamRef::new(Box::new(stream))),
            }),
        }),
    }
}

// ---------------------------------------------------------------------------
// The task wrapper (the Python version's `wrap_task`)
// ---------------------------------------------------------------------------

enum Phase {
    Start {
        program: Py<PyAny>,
        boundaries: Vec<(BoundaryKind, CallableRef)>,
    },
    /// Running the task's program (`result = yield prog`).
    Body,
    /// Performed `TaskCompleted(tid, Ok(result))` (never resumed).
    CompletedOk,
    /// Asked for the error-site execution context of `error`.
    Context {
        error: Py<PyAny>,
    },
    /// Performed `TaskCompleted(tid, Err(error))` (never resumed).
    CompletedErr,
    Done,
}

struct TaskWrapStream {
    core: Arc<Core>,
    tid: Tid,
    phase: Phase,
}

impl std::fmt::Debug for TaskWrapStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TaskWrapStream(task {})", self.tid)
    }
}

impl TaskWrapStream {
    fn task_completed(&self, py: Python<'_>, result: Bound<'_, PyAny>) -> PyResult<DoCtrl> {
        let cls = self.core.spec.effect_types[1].bind(py);
        let effect = cls.call_python((self.tid, result))?;
        Ok(DoCtrl::Perform {
            effect: Value::Opaque(PyShared::new(effect.unbind())),
        })
    }

    /// `except Exception as e` / `except (KeyboardInterrupt, SystemExit)` of
    /// the Python wrapper, for an error thrown at `yield prog` or at the
    /// `TaskCompleted(Ok)` perform (both inside its `try`).
    fn on_error_in_try(&mut self, py: Python<'_>, error: Bound<'_, PyAny>) -> StreamStep {
        if error.is_instance_of::<PyException>() {
            self.phase = Phase::Context {
                error: error.unbind(),
            };
            return StreamStep::Instruction(DoCtrl::GetExecutionContext);
        }
        if error.is_instance_of::<PyKeyboardInterrupt>() || error.is_instance_of::<PySystemExit>() {
            // #507: record the failure and wake the waiters directly, then
            // re-raise so the interrupt still unwinds out of the whole run.
            if let Ok(mut locked) = self.core.lock(py) {
                let tid = self.tid;
                let terminal = locked
                    .tasks
                    .get(&tid)
                    .map_or(true, |t| t.status.is_terminal());
                if !terminal {
                    let kept_from = traceback_at_failure(py, &error).unwrap_or_else(|err| {
                        err.write_unraisable(py, None);
                        py.None()
                    });
                    let task = locked.tasks.get_mut(&tid).expect("present");
                    task.status = Status::Failed;
                    let old = task.result.replace(error.clone().unbind());
                    let old_kept_from = task.frames_kept_from.replace(kept_from);
                    if let Some(old) = old {
                        locked.bury(old);
                    }
                    if let Some(old) = old_kept_from {
                        locked.bury(old);
                    }
                    let _ = locked.wake_waiters(
                        py,
                        WKey {
                            kind: WKind::Task,
                            id: tid,
                        },
                    );
                }
                locked.release_task_refs(tid);
                let graveyard = locked.take_graveyard();
                drop(locked);
                drop(graveyard);
            }
        }
        self.phase = Phase::Done;
        StreamStep::Error(Value::Opaque(PyShared::new(error.unbind())))
    }

    fn first_step(
        &mut self,
        py: Python<'_>,
        program: Py<PyAny>,
        boundaries: Vec<(BoundaryKind, CallableRef)>,
    ) -> StreamStep {
        match classify_python_object(py, program.bind(py)) {
            Ok(body) => {
                self.phase = Phase::Body;
                if boundaries.is_empty() {
                    return StreamStep::Instruction(body);
                }
                // Re-install the spawn site's handlers and observers in one
                // instruction (#3149): the VM builds the boundary fibers in one
                // step, innermost first, with one body fiber under them —
                // instead of one WithHandler / WithObserve (and an empty body
                // fiber) per layer.
                StreamStep::Instruction(DoCtrl::WithBoundaries {
                    boundaries: boundaries
                        .into_iter()
                        .map(|(kind, callable)| (kind, Value::Callable(callable)))
                        .collect(),
                    body: Box::new(body),
                })
            }
            Err(message) => {
                // The Python wrapper's `yield prog` of a value that is not a
                // DoExpr: the VM throws its classification message into the
                // wrapper as a RuntimeError, caught by `except Exception`.
                let mut message = message;
                for (kind, _) in boundaries.iter() {
                    message = match kind {
                        BoundaryKind::Handler => format!("WithHandler body: {message}"),
                        BoundaryKind::Observer => format!("WithObserve body: {message}"),
                    };
                }
                let shown = message
                    .clone()
                    .into_pyobject(py)
                    .ok()
                    .and_then(|s| s.repr().ok().map(|r| r.to_string()))
                    .unwrap_or(message);
                let error = PyRuntimeError::new_err(format!(
                    "VM error (non-exception value in Raise): {shown}"
                ));
                self.phase = Phase::Body;
                self.on_error_in_try(py, error.value(py).clone().into_any())
            }
        }
    }
}

impl IRStream for TaskWrapStream {
    fn resume(&mut self, value: Value) -> StreamStep {
        Python::attach(|py| {
            match std::mem::replace(&mut self.phase, Phase::Done) {
                Phase::Start {
                    program,
                    boundaries,
                } => self.first_step(py, program, boundaries),
                Phase::Body => {
                    let result = value_to_python(py, value);
                    let ok = match Bound::new(py, PyResultOk { value: result.unbind() }) {
                        Ok(ok) => ok.into_any(),
                        Err(err) => {
                            return StreamStep::Error(exception_value(py, err));
                        }
                    };
                    match self.task_completed(py, ok) {
                        Ok(ctrl) => {
                            self.phase = Phase::CompletedOk;
                            StreamStep::Instruction(ctrl)
                        }
                        Err(err) => {
                            self.phase = Phase::Body;
                            self.on_error_in_try(py, raised_object(py, &err).into_bound(py))
                        }
                    }
                }
                Phase::Context { error } => {
                    let ctx = value_to_python(py, value);
                    // Enrichment failures are ignored (`except Exception: pass`).
                    let _ = self
                        .core
                        .spec
                        .enrich_traceback
                        .bind(py)
                        .call_python((error.bind(py), py.None(), ctx));
                    self.complete_with_error(py, error)
                }
                Phase::CompletedOk | Phase::CompletedErr | Phase::Done => {
                    StreamStep::Done(Value::None)
                }
            }
        })
    }

    fn throw(&mut self, error: Value) -> StreamStep {
        Python::attach(|py| {
            let error = value_to_python(py, error);
            let error = if error.is_instance_of::<PyBaseException>() {
                error
            } else {
                let shown = error
                    .repr()
                    .map(|r| r.to_string())
                    .unwrap_or_else(|_| "<value>".to_string());
                PyRuntimeError::new_err(format!("VM error (non-exception value in Raise): {shown}"))
                    .value(py)
                    .clone()
                    .into_any()
            };
            match std::mem::replace(&mut self.phase, Phase::Done) {
                Phase::Start { .. } | Phase::Done | Phase::CompletedErr => {
                    StreamStep::Error(Value::Opaque(PyShared::new(error.unbind())))
                }
                Phase::Body | Phase::CompletedOk => self.on_error_in_try(py, error),
                Phase::Context { error: original } => {
                    // `except Exception: pass` around the context fetch.
                    if error.is_instance_of::<PyException>() {
                        self.complete_with_error(py, original)
                    } else {
                        StreamStep::Error(Value::Opaque(PyShared::new(error.unbind())))
                    }
                }
            }
        })
    }
}

impl TaskWrapStream {
    fn complete_with_error(&mut self, py: Python<'_>, error: Py<PyAny>) -> StreamStep {
        let err = match Bound::new(py, PyResultErr { error, captured_traceback: py.None() }) {
            Ok(err) => err.into_any(),
            Err(err) => return StreamStep::Error(exception_value(py, err)),
        };
        match self.task_completed(py, err) {
            Ok(ctrl) => {
                self.phase = Phase::CompletedErr;
                StreamStep::Instruction(ctrl)
            }
            Err(err) => StreamStep::Error(exception_value(py, err)),
        }
    }
}

// ---------------------------------------------------------------------------
// The prompt handler (one per task + the root)
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct SchedulerHandler {
    core: Arc<Core>,
    tid: Owner,
}

impl Callable for SchedulerHandler {
    fn call(&self, _args: Vec<Value>) -> Result<Value, VMError> {
        Err(VMError::type_error(
            "the scheduler prompt is dispatched by the VM, not called",
        ))
    }

    fn call_handler(&self, args: Vec<Value>) -> Result<DoCtrl, VMError> {
        let mut args = args.into_iter();
        let effect = args
            .next()
            .ok_or_else(|| VMError::internal("scheduler: missing effect"))?;
        let k = args
            .next()
            .ok_or_else(|| VMError::internal("scheduler: missing continuation"))?;
        self.core.handle(self.tid, effect, k)
    }

    fn name(&self) -> Option<String> {
        Some(HANDLER_QUALNAME.to_string())
    }

    fn accepts(&self, effect: &Value) -> bool {
        match effect {
            Value::Opaque(obj) => {
                if self.core.kind_of(obj).is_some() {
                    return true;
                }
                if traced() {
                    self.core.trace_passed(self.tid, obj);
                }
                false
            }
            _ => false,
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Python-facing classes
// ---------------------------------------------------------------------------

/// A scheduler prompt as a Python object (what `GetHandlers` / boundary
/// capture return for the scheduler, and what `WithHandler` accepts back).
/// Carries `__doeff_scheduler_prompt__` like the Python version's raw handler.
#[pyclass(name = "SchedulerPrompt", module = "doeff_vm.doeff_vm", frozen)]
pub struct PySchedulerPrompt {
    pub(crate) callable: CallableRef,
}

impl PySchedulerPrompt {
    pub(crate) fn wraps(callable: &CallableRef) -> bool {
        callable.as_any().is::<SchedulerHandler>()
    }
}

#[pymethods]
impl PySchedulerPrompt {
    #[getter(__doeff_scheduler_prompt__)]
    fn is_scheduler_prompt(&self) -> bool {
        true
    }

    #[getter(__qualname__)]
    fn qualname(&self) -> &'static str {
        HANDLER_QUALNAME
    }

    #[getter(__name__)]
    fn name(&self) -> &'static str {
        "raw_handler"
    }

    #[pyo3(signature = (*_args, **_kwargs))]
    fn __call__(
        &self,
        _args: &Bound<'_, PyTuple>,
        _kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<()> {
        Err(PyTypeError::new_err(
            "the scheduler prompt is dispatched by the VM; install it with WithHandler",
        ))
    }

    fn __repr__(&self) -> String {
        match self.callable.as_any().downcast_ref::<SchedulerHandler>() {
            Some(h) => match h.tid {
                Some(tid) => format!("<scheduler prompt of task {tid}>"),
                None => "<scheduler prompt of the root>".to_string(),
            },
            None => "<scheduler prompt>".to_string(),
        }
    }
}

#[pyclass(name = "SchedulerCore", module = "doeff_vm.doeff_vm", frozen)]
pub struct PySchedulerCore {
    core: Arc<Core>,
}

#[pymethods]
impl PySchedulerCore {
    #[new]
    fn new(spec: &Bound<'_, PyDict>) -> PyResult<Self> {
        let spec = Spec::from_dict(spec)?;
        if spec.handle_sweep_interval == 0 {
            return Err(PyValueError::new_err("HANDLE_SWEEP_INTERVAL must be >= 1"));
        }
        Ok(Self {
            core: Arc::new(Core {
                spec,
                state: Mutex::new(State::new()),
                external: Arc::new(ExternalQueue::new()),
                owner_thread: AtomicU64::new(0),
                type_cache: Mutex::new(HashMap::default()),
                registrar: Mutex::new(None),
                cancel_binder: Mutex::new(None),
                queue_obj: Mutex::new(None),
            }),
        })
    }

    /// The root prompt (the scheduler boundary of the root body).
    fn prompt(&self) -> PySchedulerPrompt {
        PySchedulerPrompt {
            callable: self.core.handler(None),
        }
    }

    /// `(abandoned ready entries, parked non-daemon waiters)` for the root
    /// close-out warning (#501).
    fn close_out_report(&self, py: Python<'_>) -> PyResult<(Vec<String>, Vec<String>)> {
        let locked = self.core.lock(py)?;
        Ok((
            locked.abandoned_ready_summary(),
            locked.live_parked_waiter_summary(false),
        ))
    }

    /// `(tasks to cancel, tasks to wait for)` at root return, for the close-out
    /// unwinding shared with the Python scheduler (
    /// #2690): the live non-daemon tasks — pending and running ones receive
    /// Cancel, and those already cancelling are only waited for (Cancel is not
    /// delivered twice). Ascending task ids, the order the Python scheduler
    /// walks its task table in.
    fn close_out_live_tasks(&self, py: Python<'_>) -> PyResult<(Vec<Tid>, Vec<Tid>)> {
        let locked = self.core.lock(py)?;
        let mut live: Vec<(Tid, Status)> = locked
            .tasks
            .iter()
            .filter(|(_, task)| {
                !task.daemon
                    && matches!(task.status, Status::Pending | Status::Running | Status::Cancelling)
            })
            .map(|(tid, task)| (*tid, task.status))
            .collect();
        live.sort_by_key(|(tid, _)| *tid);
        let to_cancel = live
            .iter()
            .filter(|(_, status)| *status != Status::Cancelling)
            .map(|(tid, _)| *tid)
            .collect();
        let to_wait = live.iter().map(|(tid, _)| *tid).collect();
        Ok((to_cancel, to_wait))
    }

    /// Lets go of what the run left in the scheduler — the tasks, promises,
    /// waiters, ready entries and the continuations it holds — once the root
    /// close-out is done. Each held continuation keeps
    /// its task's prompt (`SchedulerHandler`) and task wrapper, and both hold
    /// this core: a cycle of `Arc`s the cycle collector cannot see. Without
    /// this, a run that ended with a parked task (the sim clock's daemon
    /// driver, a race the close-out cancelled) kept its handler generators
    /// and everything they reach alive until the process ended.
    /// The state is dropped after the lock is released: dropping a
    /// continuation can finalize suspended generators (their `finally`
    /// blocks), which may touch the scheduler.
    fn end_run(&self, py: Python<'_>) -> PyResult<()> {
        let left = {
            let mut locked = self.core.lock(py)?;
            std::mem::replace(&mut *locked, State::new())
        };
        drop(left);
        Ok(())
    }

    /// `(named, total)` of the task exceptions nothing retrieved, for the
    /// run-end warning: the swept tasks' exceptions,
    /// then the entries still holding one, in task order.
    fn unretrieved_exceptions(&self, py: Python<'_>) -> PyResult<(Vec<String>, usize)> {
        let locked = self.core.lock(py)?;
        let mut remaining: Vec<(Tid, &String)> = locked
            .tasks
            .iter()
            .filter_map(|(tid, task)| task.unretrieved.as_ref().map(|text| (*tid, text)))
            .collect();
        remaining.sort_by_key(|(tid, _)| *tid);
        let total = locked.unretrieved_swept_count + remaining.len();
        let named = locked
            .unretrieved_swept
            .iter()
            .chain(remaining.into_iter().map(|(_, text)| text))
            .take(locked.spec().unretrieved_exceptions_named)
            .cloned()
            .collect();
        Ok((named, total))
    }
}

/// `Promise._register` / `ExternalPromise._register` of a Rust scheduler run.
#[pyclass(name = "SchedulerHandleRegistrar", module = "doeff_vm.doeff_vm", frozen)]
pub struct HandleRegistrar {
    core: Weak<Core>,
}

fn parse_wkey(key: &Bound<'_, PyAny>) -> PyResult<WKey> {
    let (kind, id): (String, u64) = key.extract()?;
    let kind = match kind.as_str() {
        "task" => WKind::Task,
        "promise" => WKind::Promise,
        other => {
            return Err(PyValueError::new_err(format!("unknown waitable kind {other:?}")));
        }
    };
    Ok(WKey { kind, id })
}

#[pymethods]
impl HandleRegistrar {
    fn __call__(&self, py: Python<'_>, key: &Bound<'_, PyAny>, handle: Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let Some(core) = self.core.upgrade() else {
            return Ok(handle.unbind());
        };
        let key = parse_wkey(key)?;
        let mut locked = core.lock(py)?;
        locked.register_handle(py, key, &handle)?;
        let graveyard = locked.take_graveyard();
        drop(locked);
        drop(graveyard);
        Ok(handle.unbind())
    }
}

/// `ExternalPromise._bind_cancel` of a Rust scheduler run.
#[pyclass(name = "SchedulerCancelBinder", module = "doeff_vm.doeff_vm", frozen)]
pub struct CancelBinder {
    core: Weak<Core>,
}

#[pymethods]
impl CancelBinder {
    fn __call__(&self, py: Python<'_>, pid: u64, callback: Py<PyAny>) -> PyResult<()> {
        let Some(core) = self.core.upgrade() else {
            return Err(PyRuntimeError::new_err("the scheduler run has ended"));
        };
        let run_now = {
            let mut locked = core.lock(py)?;
            let promise = locked
                .promises
                .get_mut(&pid)
                .ok_or_else(|| key_error(pid.to_string()))?;
            match promise.status {
                Status::Cancelled => true,
                Status::Pending => {
                    promise
                        .cancel_callbacks
                        .get_or_insert_with(Vec::new)
                        .push(callback.clone_ref(py));
                    false
                }
                _ => false,
            }
        };
        if run_now {
            callback.bind(py).call_python(())?;
        }
        Ok(())
    }
}

pub fn register(m: &Bound<'_, pyo3::types::PyModule>) -> PyResult<()> {
    m.add_class::<PySchedulerCore>()?;
    m.add_class::<PySchedulerPrompt>()?;
    m.add_class::<PyExternalQueue>()?;
    m.add_class::<HandleRegistrar>()?;
    m.add_class::<CancelBinder>()?;
    crate::bind_internal(m, pyo3::wrap_pyfunction!(set_scheduler_trace_installed, m)?)?;
    crate::bind_internal(m, pyo3::wrap_pyfunction!(set_scheduler_step_budget_armed, m)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{heapq, HeapItem, ReadyEntry};

    fn item(priority: i64, seq: u64) -> HeapItem {
        HeapItem {
            neg_priority: -priority,
            seq,
            entry: ReadyEntry::New { tid: seq },
        }
    }

    fn layout(heap: &[HeapItem]) -> Vec<u64> {
        heap.iter().map(|i| i.seq).collect()
    }

    /// The heap array matches CPython's `heapq` step for step (expected values
    /// produced by `heapq.heappush` / `list.pop(i)` + `heapq.heapify` /
    /// `heapq.heappop` on the same `(-priority, seq)` tuples), so diagnostics
    /// that list ready entries in array order read the same in both versions.
    #[test]
    fn heap_layout_matches_cpython_heapq() {
        let priorities = [10, 5, 20, 10, 0, 5, 20, 10, 5, 0, 20, 10];
        let mut heap = Vec::new();
        for (seq, priority) in priorities.iter().enumerate() {
            heapq::push(&mut heap, item(*priority, seq as u64));
        }
        assert_eq!(layout(&heap), vec![2, 10, 6, 7, 3, 11, 0, 1, 8, 9, 4, 5]);
        heap.remove(3);
        heapq::heapify(&mut heap);
        assert_eq!(layout(&heap), vec![2, 10, 6, 3, 11, 0, 1, 8, 9, 4, 5]);
        let mut popped = Vec::new();
        while let Some(i) = heapq::pop(&mut heap) {
            popped.push(i.seq);
        }
        assert_eq!(popped, vec![2, 6, 10, 0, 3, 11, 1, 5, 8, 4, 9]);
    }
}
