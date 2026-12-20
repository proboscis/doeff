//! `JobSpec` — one job's declaration, shared by the coordinator (placement, replacement, the books), the worker (start, watch) and the SDK's simulated
//! environment. It used to be a frozen Hy dataclass in doeff_cluster._shared.intent.job_model; it lives here now and that module re-exports it, so every
//! caller keeps constructing it by keyword or position and reading its fields as attributes.
//!
//! Equality and hash are the fingerprint (`spec-hash`) alone: two specs that start the same process are equal, whatever else they carry (placement,
//! handover marks, ...). The fingerprint is computed once per value, on first read, and kept in the value.
//!
//! The record codec (doeff_cluster._foundation.record_codec) writes and reads any dataclass by `dataclasses.fields`, and the specs live inside persisted
//! records, so the class carries a `__dataclass_fields__` table with the same fields in the same order, and `__module__` stays the name the records were
//! written under. Both exist so a record written before the move still decodes and a record written now still decodes in the version before.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Mutex, OnceLock};

use pyo3::basic::CompareOp;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use pyo3::IntoPyObjectExt;

use crate::fingerprint::{self, Materials};

/// The fields in the order the constructor takes them (the order the Hy dataclass had), with whether the field is compared. Only the fingerprint
/// compares, so the flag is recorded for the `__dataclass_fields__` table, which tools read.
const FIELDS: [(&str, bool); 31] = [
    ("name", true),
    ("entry", true),
    ("args", true),
    ("revision", true),
    ("once", true),
    ("placement", false),
    ("handoff", false),
    ("ready_instance", false),
    ("handover", false),
    ("retired_ms", false),
    ("retired_limit", false),
    ("retired_held", false),
    ("elder_runs", false),
    ("detached", false),
    ("runtime_env", true),
    ("env_key", false),
    ("program", false),
    ("environ", true),
    ("keep_when_cut_off", false),
    ("hold_version", false),
    ("versions", false),
    ("content", false),
    ("peak_mib", false),
    ("cpu_share", false),
    ("priority", false),
    ("task_name", false),
    ("memory_mib", false),
    ("cold_start", false),
    ("warm_floor", false),
    ("binary", false),
    ("lapsed_instance", false),
];

/// How many leading fields have no default (name, entry, args, revision).
const REQUIRED_FIELDS: usize = 4;

/// The `JobHandover()` every spec without an explicit handover has. The class is Hy's (job_model defines it right after importing this module), so the
/// Hy side hands the shared default over once with [`set_default_handover`].
static DEFAULT_HANDOVER: Mutex<Option<Py<PyAny>>> = Mutex::new(None);

/// Hand over the value `JobSpec.handover` has when none was given (`JobHandover()` — the OWNED state with no holder).
#[pyfunction]
pub fn set_default_handover(handover: Bound<'_, PyAny>) {
    *DEFAULT_HANDOVER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handover.unbind());
}

pub(crate) fn default_handover(py: Python<'_>) -> PyResult<Py<PyAny>> {
    DEFAULT_HANDOVER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|handover| handover.clone_ref(py))
        .ok_or_else(|| PyRuntimeError::new_err("the default handover of JobSpec is not set (import doeff_cluster._shared.intent.job_model before using JobSpec)"))
}

fn pairs_to_py<'py>(py: Python<'py>, pairs: &[(String, String)]) -> PyResult<Bound<'py, PyTuple>> {
    let rows = pairs.iter().map(|(k, v)| PyTuple::new(py, [k, v])).collect::<PyResult<Vec<_>>>()?;
    PyTuple::new(py, rows)
}

/// The Rust executable a job declares (`run.binary` of the declaration): where to fetch it from (`source` — only `oci` is accepted today), the reference to
/// fetch (`ref`) and the sha256 of the file the worker checks before it runs it. Frozen; equal by its three fields. It carries the same
/// `__dataclass_fields__` table a JobSpec does, because it lives inside the specs the record codec persists.
#[pyclass(frozen, eq, hash, from_py_object, name = "BinarySpec", module = "doeff_job")]
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BinarySpec {
    #[pyo3(get)]
    pub source: String,
    #[pyo3(get, name = "ref")]
    pub ref_: String,
    #[pyo3(get)]
    pub sha256: String,
}

const BINARY_FIELDS: [(&str, bool); 3] = [("source", true), ("ref", true), ("sha256", true)];

#[pymethods]
impl BinarySpec {
    #[new]
    #[pyo3(signature = (source, r#ref, sha256))]
    fn new(source: String, r#ref: String, sha256: String) -> PyResult<Self> {
        if source != "oci" {
            return Err(PyValueError::new_err(format!("binary source must be oci: {source:?}")));
        }
        if r#ref.is_empty() || sha256.is_empty() {
            return Err(PyValueError::new_err("a binary needs ref and sha256"));
        }
        Ok(BinarySpec { source, ref_: r#ref, sha256 })
    }

    fn __repr__(&self) -> String {
        format!("BinarySpec(source={:?}, ref={:?}, sha256={:?})", self.source, self.ref_, self.sha256)
    }

    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyTuple>)> {
        let py = slf.py();
        let this = slf.get();
        Ok((slf.get_type().into_any(), PyTuple::new(py, [&this.source, &this.ref_, &this.sha256])?))
    }

    #[classattr]
    fn __dataclass_fields__(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
        dataclass_table(py, "BinarySpec", &BINARY_FIELDS, BINARY_FIELDS.len())
    }
}

/// The table `dataclasses.fields()` and `dataclasses.is_dataclass()` read, built by `dataclasses.make_dataclass` so the entries are real `Field` objects.
/// The first `required` fields have no default; the rest default to `None`.
fn dataclass_table<'py>(py: Python<'py>, name: &str, fields: &[(&str, bool)], required: usize) -> PyResult<Bound<'py, PyDict>> {
    let dataclasses = py.import("dataclasses")?;
    let object = py.import("builtins")?.getattr("object")?;
    let list = PyList::empty(py);
    for (index, (field_name, compared)) in fields.iter().enumerate() {
        let kwargs = PyDict::new(py);
        if index >= required {
            kwargs.set_item("default", py.None())?;
        }
        kwargs.set_item("compare", *compared)?;
        let field = dataclasses.call_method("field", (), Some(&kwargs))?;
        list.append((*field_name, &object, field))?;
    }
    let kwargs = PyDict::new(py);
    kwargs.set_item("frozen", true)?;
    let made = dataclasses.call_method("make_dataclass", (name, list), Some(&kwargs))?;
    let table = made.getattr("__dataclass_fields__")?;
    table.cast_into::<PyDict>().map_err(|_| PyRuntimeError::new_err("__dataclass_fields__ is not a dict"))
}

/// One job's declaration. Frozen: no field changes after the value is made; [`JobSpec::replace`] makes the changed copy.
#[pyclass(frozen, name = "JobSpec", module = "doeff_cluster._shared.intent.job_model")]
pub struct JobSpec {
    pub(crate) name: String,
    pub(crate) entry: String,
    pub(crate) args: Vec<String>,
    pub(crate) revision: String,
    pub(crate) once: bool,
    pub(crate) placement: Option<i64>,
    pub(crate) handoff: bool,
    pub(crate) ready_instance: Option<String>,
    pub(crate) handover: Option<Py<PyAny>>,
    pub(crate) retired_ms: Option<i64>,
    pub(crate) retired_limit: Option<i64>,
    pub(crate) retired_held: Vec<String>,
    pub(crate) elder_runs: bool,
    pub(crate) detached: bool,
    pub(crate) runtime_env: Option<String>,
    pub(crate) env_key: Option<String>,
    pub(crate) program: Option<String>,
    pub(crate) environ: Vec<(String, String)>,
    pub(crate) keep_when_cut_off: bool,
    pub(crate) hold_version: bool,
    pub(crate) versions: Option<Vec<(String, String)>>,
    pub(crate) content: Option<String>,
    pub(crate) peak_mib: Option<i64>,
    pub(crate) cpu_share: Option<String>,
    pub(crate) priority: i64,
    pub(crate) task_name: Option<String>,
    pub(crate) memory_mib: Option<i64>,
    pub(crate) cold_start: bool,
    pub(crate) warm_floor: Vec<String>,
    pub(crate) binary: Option<BinarySpec>,
    /// The generation name of the process the coordinator found unresponsive (a Ready-counted process whose readiness lapsed for the readiness's
    /// `livenessSeconds`): the worker retires that process without waiting for it to end and starts the same spec again. Not in the fingerprint.
    pub(crate) lapsed_instance: Option<String>,
    /// The fingerprint, computed on the first read.
    pub(crate) fingerprint: OnceLock<String>,
}

impl JobSpec {
    pub(crate) fn compute_fingerprint(&self) -> PyResult<&str> {
        if let Some(known) = self.fingerprint.get() {
            return Ok(known);
        }
        let materials = Materials {
            name: &self.name,
            entry: &self.entry,
            args: &self.args,
            revision: &self.revision,
            once: self.once,
            runtime_env: self.runtime_env.as_deref(),
            environ: &self.environ,
            content: self.content.as_deref(),
            binary: self.binary.as_ref().map(|b| (b.source.as_str(), b.ref_.as_str(), b.sha256.as_str())),
        };
        let made = fingerprint::fingerprint(&materials).map_err(PyValueError::new_err)?;
        Ok(self.fingerprint.get_or_init(|| made))
    }

    /// Every field as the Python object a reader sees, in constructor order.
    fn values<'py>(&self, py: Python<'py>) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let handover = match &self.handover {
            Some(handover) => handover.bind(py).clone(),
            None => default_handover(py)?.into_bound(py),
        };
        let versions = match &self.versions {
            Some(pairs) => pairs_to_py(py, pairs)?.into_any(),
            None => py.None().into_bound(py),
        };
        Ok(vec![
            self.name.clone().into_bound_py_any(py)?,
            self.entry.clone().into_bound_py_any(py)?,
            PyTuple::new(py, &self.args)?.into_any(),
            self.revision.clone().into_bound_py_any(py)?,
            self.once.into_bound_py_any(py)?,
            self.placement.into_bound_py_any(py)?,
            self.handoff.into_bound_py_any(py)?,
            self.ready_instance.clone().into_bound_py_any(py)?,
            handover,
            self.retired_ms.into_bound_py_any(py)?,
            self.retired_limit.into_bound_py_any(py)?,
            PyTuple::new(py, &self.retired_held)?.into_any(),
            self.elder_runs.into_bound_py_any(py)?,
            self.detached.into_bound_py_any(py)?,
            self.runtime_env.clone().into_bound_py_any(py)?,
            self.env_key.clone().into_bound_py_any(py)?,
            self.program.clone().into_bound_py_any(py)?,
            pairs_to_py(py, &self.environ)?.into_any(),
            self.keep_when_cut_off.into_bound_py_any(py)?,
            self.hold_version.into_bound_py_any(py)?,
            versions,
            self.content.clone().into_bound_py_any(py)?,
            self.peak_mib.into_bound_py_any(py)?,
            self.cpu_share.clone().into_bound_py_any(py)?,
            self.priority.into_bound_py_any(py)?,
            self.task_name.clone().into_bound_py_any(py)?,
            self.memory_mib.into_bound_py_any(py)?,
            self.cold_start.into_bound_py_any(py)?,
            PyTuple::new(py, &self.warm_floor)?.into_any(),
            self.binary.clone().into_bound_py_any(py)?,
            self.lapsed_instance.clone().into_bound_py_any(py)?,
        ])
    }
}

#[pymethods]
impl JobSpec {
    /// `name`, `entry` and `revision` are required (a job without them cannot be started), and a Program job (`program` set) needs the senders' versions:
    /// the worker's Program cache file is per version, so without them it cannot tell which file to read.
    #[new]
    #[pyo3(signature = (
        name, entry, args, revision, once=false, placement=None, handoff=false, ready_instance=None, handover=None, retired_ms=None,
        retired_limit=None, retired_held=Vec::new(), elder_runs=false, detached=false, runtime_env=None, env_key=None, program=None,
        environ=Vec::new(), keep_when_cut_off=false, hold_version=false, versions=None, content=None, peak_mib=None, cpu_share=None,
        priority=0, task_name=None, memory_mib=None, cold_start=false, warm_floor=Vec::new(), binary=None, lapsed_instance=None
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        name: String,
        entry: String,
        args: Vec<String>,
        revision: String,
        once: bool,
        placement: Option<i64>,
        handoff: bool,
        ready_instance: Option<String>,
        handover: Option<Py<PyAny>>,
        retired_ms: Option<i64>,
        retired_limit: Option<i64>,
        retired_held: Vec<String>,
        elder_runs: bool,
        detached: bool,
        runtime_env: Option<String>,
        env_key: Option<String>,
        program: Option<String>,
        environ: Vec<(String, String)>,
        keep_when_cut_off: bool,
        hold_version: bool,
        versions: Option<Vec<(String, String)>>,
        content: Option<String>,
        peak_mib: Option<i64>,
        cpu_share: Option<String>,
        priority: i64,
        task_name: Option<String>,
        memory_mib: Option<i64>,
        cold_start: bool,
        warm_floor: Vec<String>,
        binary: Option<BinarySpec>,
        lapsed_instance: Option<String>,
    ) -> PyResult<Self> {
        if name.is_empty() || entry.is_empty() || revision.is_empty() {
            return Err(PyValueError::new_err("a job needs name, entry and revision"));
        }
        if program.is_some() && versions.is_none() {
            return Err(PyValueError::new_err(format!("the Program job {name} needs the senders' versions")));
        }
        Ok(JobSpec {
            name,
            entry,
            args,
            revision,
            once,
            placement,
            handoff,
            ready_instance,
            handover,
            retired_ms,
            retired_limit,
            retired_held,
            elder_runs,
            detached,
            runtime_env,
            env_key,
            program,
            environ,
            keep_when_cut_off,
            hold_version,
            versions,
            content,
            peak_mib,
            cpu_share,
            priority,
            task_name,
            memory_mib,
            cold_start,
            warm_floor,
            binary,
            lapsed_instance,
            fingerprint: OnceLock::new(),
        })
    }

    #[getter]
    fn name(&self) -> &str {
        &self.name
    }
    #[getter]
    fn entry(&self) -> &str {
        &self.entry
    }
    #[getter]
    fn args<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, &self.args)
    }
    #[getter]
    fn revision(&self) -> &str {
        &self.revision
    }
    #[getter]
    fn once(&self) -> bool {
        self.once
    }
    #[getter]
    fn placement(&self) -> Option<i64> {
        self.placement
    }
    #[getter]
    fn handoff(&self) -> bool {
        self.handoff
    }
    #[getter]
    fn ready_instance(&self) -> Option<&str> {
        self.ready_instance.as_deref()
    }
    #[getter]
    fn handover(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.handover {
            Some(handover) => Ok(handover.clone_ref(py)),
            None => default_handover(py),
        }
    }
    #[getter]
    fn retired_ms(&self) -> Option<i64> {
        self.retired_ms
    }
    #[getter]
    fn retired_limit(&self) -> Option<i64> {
        self.retired_limit
    }
    #[getter]
    fn retired_held<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, &self.retired_held)
    }
    #[getter]
    fn elder_runs(&self) -> bool {
        self.elder_runs
    }
    #[getter]
    fn detached(&self) -> bool {
        self.detached
    }
    #[getter]
    fn runtime_env(&self) -> Option<&str> {
        self.runtime_env.as_deref()
    }
    #[getter]
    fn env_key(&self) -> Option<&str> {
        self.env_key.as_deref()
    }
    #[getter]
    fn program(&self) -> Option<&str> {
        self.program.as_deref()
    }
    #[getter]
    fn environ<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        pairs_to_py(py, &self.environ)
    }
    #[getter]
    fn keep_when_cut_off(&self) -> bool {
        self.keep_when_cut_off
    }
    #[getter]
    fn hold_version(&self) -> bool {
        self.hold_version
    }
    #[getter]
    fn versions<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyTuple>>> {
        self.versions.as_ref().map(|pairs| pairs_to_py(py, pairs)).transpose()
    }
    #[getter]
    fn content(&self) -> Option<&str> {
        self.content.as_deref()
    }
    #[getter]
    fn peak_mib(&self) -> Option<i64> {
        self.peak_mib
    }
    #[getter]
    fn cpu_share(&self) -> Option<&str> {
        self.cpu_share.as_deref()
    }
    #[getter]
    fn priority(&self) -> i64 {
        self.priority
    }
    #[getter]
    fn task_name(&self) -> Option<&str> {
        self.task_name.as_deref()
    }
    #[getter]
    fn memory_mib(&self) -> Option<i64> {
        self.memory_mib
    }
    #[getter]
    fn cold_start(&self) -> bool {
        self.cold_start
    }
    #[getter]
    fn warm_floor<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, &self.warm_floor)
    }

    #[getter]
    fn binary(&self) -> Option<BinarySpec> {
        self.binary.clone()
    }
    /// The generation name of the process the coordinator found unresponsive (the worker retires it and starts the same spec again), or `None`.
    #[getter]
    fn lapsed_instance(&self) -> Option<&str> {
        self.lapsed_instance.as_deref()
    }

    /// The fingerprint `spec-hash`: the first 16 hex digits of the sha256 of the fields that decide what process runs (name, entry, args, revision, once,
    /// runtime env, environ — or the content key in place of the revision and the repos' commits). Computed once per value.
    #[getter]
    fn fingerprint(&self) -> PyResult<String> {
        self.compute_fingerprint().map(str::to_string)
    }

    /// `entry` spelled under `place` (one of the child entry places; `None` or a name outside them leaves it unchanged). The worker sends the child the name
    /// under the root's place; the fingerprint spells it under the legacy place, so renaming the place does not restart a service.
    #[pyo3(signature = (place))]
    fn entry_at(&self, place: Option<&str>) -> String {
        fingerprint::entry_at(&self.entry, place)
    }

    /// A copy with the given fields changed (the way to "set" a field of a frozen value). The checks of the constructor run again.
    #[pyo3(signature = (**changes))]
    fn replace<'py>(slf: &Bound<'py, Self>, changes: Option<&Bound<'py, PyDict>>) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let kwargs = PyDict::new(py);
        for ((name, _), value) in FIELDS.iter().zip(slf.get().values(py)?) {
            kwargs.set_item(name, value)?;
        }
        if let Some(changes) = changes {
            kwargs.update(changes.as_mapping())?;
        }
        slf.get_type().call((), Some(&kwargs))
    }

    fn __richcmp__(&self, other: &Self, op: CompareOp) -> PyResult<bool> {
        let same = self.compute_fingerprint()? == other.compute_fingerprint()?;
        match op {
            CompareOp::Eq => Ok(same),
            CompareOp::Ne => Ok(!same),
            _ => Err(pyo3::exceptions::PyTypeError::new_err("JobSpec has no order")),
        }
    }

    fn __hash__(&self) -> PyResult<u64> {
        let mut hasher = DefaultHasher::new();
        self.compute_fingerprint()?.hash(&mut hasher);
        Ok(hasher.finish())
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let mut parts = Vec::with_capacity(FIELDS.len());
        for ((name, _), value) in FIELDS.iter().zip(self.values(py)?) {
            parts.push(format!("{name}={}", value.repr()?));
        }
        Ok(format!("JobSpec({})", parts.join(", ")))
    }

    /// Copy and pickle: rebuild from the positional fields.
    fn __reduce__<'py>(slf: &Bound<'py, Self>) -> PyResult<(Bound<'py, PyAny>, Bound<'py, PyTuple>)> {
        let py = slf.py();
        Ok((slf.get_type().into_any(), PyTuple::new(py, slf.get().values(py)?)?))
    }

    /// The table `dataclasses.fields()` and `dataclasses.is_dataclass()` read — the record codec writes the specs inside persisted records by it.
    /// Built by `dataclasses.make_dataclass` so the entries are real `Field` objects.
    #[classattr]
    fn __dataclass_fields__(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
        dataclass_table(py, "JobSpec", &FIELDS, REQUIRED_FIELDS)
    }
}

/// The fingerprint of a spec (`spec-hash`).
#[pyfunction]
pub fn spec_hash(spec: &JobSpec) -> PyResult<String> {
    spec.compute_fingerprint().map(str::to_string)
}
