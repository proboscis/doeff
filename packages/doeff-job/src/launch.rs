//! How the worker starts a job's child process: the argv, the working directory and the child's environment, decided from the values the caller
//! hands over (the caller does the I/O). It was `doeff_cluster._worker.core.launch` (Hy); it lives here now and that module is gone.
//!
//! Three kinds of job are started:
//! - a job that runs from the prepared code tree (the worker's own `hy -m <entry>`, the worker's environment extended);
//! - a job that runs in an environment root (the root's venv `hy -m <entry>`, a replaced environment built from an allow list);
//! - a job that declares a binary (`JobSpec.binary`): the native watcher (`doeff-watch`) fetches the executable by its digest and runs it, and no
//!   Python process stands between the worker and the binary.
//!
//! Every string the old Hy built is built the same way here (the golden test in doeff-agent-tools holds the bytes of the argv, the environment and
//! the directories before and after the move).

use std::collections::{BTreeMap, BTreeSet};

use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyFloat, PyFrozenSet, PyTuple};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::fingerprint::{CHILD_ENTRY_PLACES, LEGACY_ENTRY_PLACE};
use crate::job_spec::JobSpec;

/// The place of the worker's own doeff where the child entries (`job_entry`, the shim) live: the first of the child entry places.
pub const WORKER_ENTRY_PLACE: &str = CHILD_ENTRY_PLACES[0];

/// The names of the worker's own environment that a job's child inherits (an environment-root job). Everything else (PYTHON*, HY_*, the other UV_*, LD_*,
/// VIRTUAL_ENV, variables that carry credentials) is not inherited. The build stores of the worker (DOEFF_WHEEL_CACHE, DOEFF_HY_CODE_STORE) and the
/// places of cargo and rustup are inherited so the child's `uv sync` reuses the worker's wheels and bytecode instead of building doeff-vm again.
pub const CHILD_ENV_ALLOWED: [&str; 19] = [
    "PATH", "HOME", "USER", "LOGNAME", "SHELL", "LANG", "LANGUAGE", "TZ", "TMPDIR", "TERM", "SSL_CERT_FILE", "SSL_CERT_DIR", "UV_CACHE_DIR",
    "UV_PYTHON_INSTALL_DIR", "DOEFF_WHEEL_CACHE", "DOEFF_HY_CODE_STORE", "CARGO_HOME", "RUSTUP_HOME", "CARGO_BUILD_BUILD_DIR",
];
/// Two more names are inherited: where a job's log lines are shipped (`DOEFF_JOB_LOG_OTLP`) and the attributes a deployment adds to them.
const CHILD_ENV_LOG: [&str; 2] = ["DOEFF_JOB_LOG_OTLP", "DOEFF_JOB_LOG_ATTRIBUTES"];
/// The prefixes of the names inherited as a family (the locale variables).
pub const CHILD_ENV_PREFIXES: [&str; 1] = ["LC_"];
/// Names that reach no job's child, whichever layer they come from (the worker's environment, `--pass-env`, the declaration, what the worker builds).
pub const WITHHELD_ENV_NAMES: [&str; 1] = ["CLAUDE_PROJECT_DIR"];
/// The variable that carries a task's declared memory to its child.
pub const TASK_MEMORY_MIB_VAR: &str = crate::context::var::TASK_MEMORY_MIB;
/// The directory of a root's venv, relative to the root's project.
const ROOT_VENV: &str = ".venv";

fn is_allowed_name(name: &str) -> bool {
    CHILD_ENV_ALLOWED.contains(&name) || CHILD_ENV_LOG.contains(&name) || CHILD_ENV_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

type Env = BTreeMap<String, String>;

// ---- posix paths (the same results as Python's posixpath for what the worker passes) ---------------------------------------------------------

/// `posixpath.normpath`.
pub fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let initial = if path.starts_with("//") && !path.starts_with("///") {
        2
    } else if path.starts_with('/') {
        1
    } else {
        0
    };
    let mut kept: Vec<&str> = Vec::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part != ".." || (initial == 0 && kept.is_empty()) || kept.last() == Some(&"..") {
            kept.push(part);
        } else if !kept.is_empty() {
            kept.pop();
        }
    }
    let joined = kept.join("/");
    let result = format!("{}{}", "/".repeat(initial), joined);
    if result.is_empty() {
        ".".to_string()
    } else {
        result
    }
}

/// `posixpath.join(a, b)` for two parts.
pub fn join(a: &str, b: &str) -> String {
    if b.starts_with('/') || a.is_empty() {
        b.to_string()
    } else if a.ends_with('/') {
        format!("{a}{b}")
    } else {
        format!("{a}/{b}")
    }
}

/// The root's venv: `<root>/.venv` (the venv sits outside the project's tree). The environment preparation (Hy, `runtime_env.root-venv`) spells the same place until it moves.
fn root_venv(root: &str) -> String {
    join(&normpath(root), ROOT_VENV)
}

// ---- markers ------------------------------------------------------------------------------------------------------------------------------

fn marker_of(text: Option<&str>) -> Option<Value> {
    text.and_then(|text| serde_json::from_str::<Value>(text).ok())
}

/// The place a child's entry module can be resolved under, read from the root's completion marker (`None` = no marker or an unreadable one). A marker
/// without the field was written by a worker that prepared the root before the field existed: its place is the legacy one.
#[pyfunction]
#[pyo3(signature = (text))]
pub fn entry_place_of_marker(text: Option<&str>) -> Option<String> {
    match marker_of(text) {
        Some(Value::Object(marker)) => match marker.get("entryPlace") {
            Some(Value::String(place)) => Some(place.clone()),
            _ => Some(LEGACY_ENTRY_PLACE.to_string()),
        },
        _ => None,
    }
}

/// The place of the entry name sent to a child: the root's place for an environment-root job, the worker's own place for a job that runs from a tree.
#[pyfunction]
#[pyo3(signature = (runtime_env, root_place))]
pub fn child_entry_place(runtime_env: Option<&str>, root_place: Option<&str>) -> Option<String> {
    if runtime_env.is_some_and(|text| !text.is_empty()) {
        root_place.map(str::to_string)
    } else {
        Some(WORKER_ENTRY_PLACE.to_string())
    }
}

/// The project directory `uv --project` takes, from the root and the declared environment (a JSON object).
fn project_dir_of(root: &str, declared: &Value) -> PyResult<String> {
    let project = declared.get("project").ok_or_else(|| PyKeyError::new_err("project"))?;
    let text = |key: &str| -> PyResult<String> {
        match project.get(key) {
            Some(Value::String(text)) => Ok(text.clone()),
            Some(other) => Ok(other.to_string()),
            None => Err(PyKeyError::new_err(key.to_string())),
        }
    };
    let path = text("path")?;
    let repo = text("repo")?;
    Ok(if path == "." { format!("{root}/{repo}") } else { format!("{root}/{repo}/{path}") })
}

/// The project directory of a root, from the root and the declared environment (`declared` as a Python object).
#[pyfunction]
pub fn env_project_dir(root: &str, declared: &Bound<'_, PyAny>) -> PyResult<String> {
    let json = declared.py().import("json")?.call_method1("dumps", (declared,))?.extract::<String>()?;
    let value: Value = serde_json::from_str(&json).map_err(|error| PyValueError::new_err(error.to_string()))?;
    project_dir_of(root, &value)
}

/// The root's venv, read from the completion marker's text: the field `venv` (relative to the root); a marker without it is a root prepared before the
/// venv moved out of the project tree, so it is the venv inside the declared project; an unreadable marker is the venv outside the tree.
#[pyfunction]
pub fn venv_of_marker(root: &str, text: Option<&str>) -> PyResult<String> {
    let marker = marker_of(text);
    if let Some(Value::Object(fields)) = &marker {
        if let Some(Value::String(venv)) = fields.get("venv") {
            return Ok(join(&normpath(root), venv));
        }
        if let Some(declared @ Value::Object(declared_fields)) = fields.get("env") {
            if matches!(declared_fields.get("project"), Some(Value::Object(_))) {
                let project_dir = project_dir_of(root, declared)?;
                return Ok(join(&normpath(&project_dir), ROOT_VENV));
            }
        }
    }
    Ok(root_venv(root))
}

/// The `hy` an environment-root job and the entry check start: the root's venv's `bin/hy`, started directly (not through `uv run`).
#[pyfunction]
pub fn project_hy(venv: &str) -> String {
    join(&join(venv, "bin"), "hy")
}

/// The environment `uv run` would have handed the child, derived from the one handed over: the venv's `bin` at the head of `PATH` and `VIRTUAL_ENV`.
#[pyfunction]
pub fn uv_run_environ<'py>(py: Python<'py>, venv: &str, env: Env) -> PyResult<Bound<'py, PyDict>> {
    let bin = join(venv, "bin");
    let path = env.get("PATH").cloned().unwrap_or_default();
    let mut out = env;
    out.insert("PATH".to_string(), if path.is_empty() { bin } else { format!("{bin}:{path}") });
    out.insert("VIRTUAL_ENV".to_string(), venv.to_string());
    env_dict(py, &out)
}

fn env_dict<'py>(py: Python<'py>, env: &Env) -> PyResult<Bound<'py, PyDict>> {
    let dict = PyDict::new(py);
    for (name, value) in env {
        dict.set_item(name, value)?;
    }
    Ok(dict)
}

// ---- the child's environment -------------------------------------------------------------------------------------------------------------

fn layered(base: &Env, extra: &Env, declared: &Env, worker: &Env) -> Env {
    let mut merged: Env = base.iter().filter(|(name, _)| is_allowed_name(name)).map(|(k, v)| (k.clone(), v.clone())).collect();
    for layer in [extra, declared, worker] {
        merged.extend(layer.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    merged.retain(|name, _| !WITHHELD_ENV_NAMES.contains(&name.as_str()));
    merged
}

/// The child's environment of an environment-root job: the worker's environment (`base`) cut to the allow list and the locale family, then the worker's
/// context (`extra`), the declared variables and what the worker builds (`worker`), in that order; the withheld names are dropped from every layer.
/// `PYTHONPATH` is never set (imports resolve through the root's venv and its `.pth` files only).
#[pyfunction]
pub fn child_environment<'py>(py: Python<'py>, base: Env, extra: Env, declared: Env, worker: Env) -> PyResult<Bound<'py, PyDict>> {
    env_dict(py, &layered(&base, &extra, &declared, &worker))
}

/// The names of the variables the worker hands to a job's child, as the worker announces them (sorted): `base` and `extra` layered the same way, no
/// per-job names.
#[pyfunction]
pub fn child_environ_names<'py>(py: Python<'py>, base: Env, extra: Env) -> PyResult<Bound<'py, PyTuple>> {
    let merged = layered(&base, &extra, &Env::new(), &Env::new());
    PyTuple::new(py, merged.keys())
}

fn entries_of<'py>(py: Python<'py>, env: &Env) -> PyResult<Bound<'py, PyTuple>> {
    let entry_class = py.import("doeff_core_effects")?.getattr("EnvEntry")?;
    let mut entries = Vec::with_capacity(env.len());
    for (name, value) in env {
        let kwargs = PyDict::new(py);
        kwargs.set_item("name", name)?;
        kwargs.set_item("value", value)?;
        entries.push(entry_class.call((), Some(&kwargs))?);
    }
    PyTuple::new(py, entries)
}

// ---- the Program's cache file ------------------------------------------------------------------------------------------------------------

/// The cache file of a packed Program, by the Program's key under the worker's Program directory.
#[pyfunction]
pub fn program_file<'py>(program_dir: &Bound<'py, PyAny>, sha: &str) -> PyResult<Bound<'py, PyAny>> {
    program_dir.call_method1("__truediv__", (format!("{sha}.json"),))
}

/// The text of a cache file: what the child's entry reads, `{"blob": ..., "versions": ...}`.
#[pyfunction]
pub fn program_file_text<'py>(py: Python<'py>, blob: &str, versions: &Bound<'py, PyAny>) -> PyResult<String> {
    let dict = PyDict::new(py);
    dict.set_item("blob", blob)?;
    dict.set_item("versions", versions)?;
    py.import("json")?.call_method1("dumps", (dict,))?.extract()
}

/// Where a Program job's cache file is, relative to the Program directory: `<digest of the versions>/<sha>.json`. The digest is the first 16 hex digits of
/// the sha256 of the compact JSON of the ordered `[name, version]` pairs, so the same Program declared at another version is another file.
#[pyfunction]
pub fn spec_program_name(spec: &Bound<'_, JobSpec>) -> PyResult<String> {
    let s = spec.get();
    let program = s.program.as_deref().ok_or_else(|| PyValueError::new_err("the job has no Program"))?;
    let versions = s.versions.as_ref().ok_or_else(|| PyValueError::new_err("the Program job has no versions"))?;
    let pairs: Vec<Value> = versions.iter().map(|(k, v)| Value::Array(vec![Value::String(k.clone()), Value::String(v.clone())])).collect();
    let canonical = serde_json::to_string(&Value::Array(pairs)).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let digest = Sha256::digest(canonical.as_bytes());
    let hex: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{hex}/{program}.json"))
}

/// The path of a Program job's cache file under the worker's Program directory.
#[pyfunction]
pub fn spec_program_file<'py>(program_dir: &Bound<'py, PyAny>, spec: &Bound<'py, JobSpec>) -> PyResult<Bound<'py, PyAny>> {
    program_dir.call_method1("__truediv__", (spec_program_name(spec)?,))
}

// ---- decisions about a spec --------------------------------------------------------------------------------------------------------------

/// Whether a job outlives the worker: a `handoff` service with a retired lifetime stays running for that long when the worker goes (the others stop at once).
pub fn outlives_worker_of(spec: &JobSpec) -> bool {
    !spec.once && spec.handoff && spec.retired_ms.is_some()
}

/// Whether the job outlives the worker (see [`outlives_worker_of`]).
#[pyfunction]
pub fn outlives_worker(spec: &Bound<'_, JobSpec>) -> bool {
    outlives_worker_of(spec.get())
}

/// The seconds a job's container waits for the job to finish by itself after the worker is gone: the retired lifetime for a job that outlives the worker,
/// `None` (stop at once) for the others.
#[pyfunction]
pub fn orphan_seconds_of(spec: &Bound<'_, JobSpec>) -> Option<f64> {
    let s = spec.get();
    if outlives_worker_of(s) {
        s.retired_ms.map(|ms| ms as f64 / 1000.0)
    } else {
        None
    }
}

/// The environment variables the worker sets for a child process: the job, its revision, the attempt, the generation, the fingerprint, the placement, and
/// for an environment-root job the declaration and its key; a task that declared its memory gets that too.
#[pyfunction]
pub fn process_context_environ<'py>(py: Python<'py>, spec: &Bound<'py, JobSpec>, instance: &str, attempt: i64) -> PyResult<Bound<'py, PyDict>> {
    let s = spec.get();
    let out = PyDict::new(py);
    let vars = crate::context::job_vars(crate::context::JobFacts {
        job: &s.name,
        revision: &s.revision,
        attempt,
        instance,
        spec_hash: s.compute_fingerprint()?,
        placement: s.placement,
        runtime_env: s.runtime_env.as_deref(),
        env_key: s.env_key.as_deref(),
        task_memory_mib: s.memory_mib,
    });
    for (name, value) in vars {
        out.set_item(name, value)?;
    }
    Ok(out)
}

// ---- the shim's argv -----------------------------------------------------------------------------------------------------------------------

fn python_float_text(py: Python<'_>, value: f64) -> PyResult<String> {
    Ok(PyFloat::new(py, value).str()?.to_string())
}

/// What the head of the command is made of (see [`shim_argv`]).
struct ShimWords<'a> {
    python: &'a str,
    grace_ms: i64,
    stamp_lines: bool,
    notice_env: Option<&'a str>,
    orphan_seconds: Option<f64>,
    owner_socket: Option<&'a str>,
    exit_path: Option<&'a str>,
    native: Option<&'a str>,
    /// `(reference, sha256)` of a binary the native watcher fetches by its digest, and the directory it places binaries in.
    fetch: Option<(&'a str, &'a str, &'a str)>,
}

fn shim_words(py: Python<'_>, w: &ShimWords<'_>) -> PyResult<Vec<String>> {
    let mut argv: Vec<String> = Vec::new();
    match w.native {
        Some(native) => argv.push(native.to_string()),
        None => argv.extend([w.python.to_string(), "-B".to_string(), "-m".to_string(), format!("{WORKER_ENTRY_PLACE}.shim")]),
    }
    argv.push(python_float_text(py, w.grace_ms as f64 / 1000.0)?);
    if w.stamp_lines {
        argv.push("--stamp-lines".to_string());
    }
    if let Some(name) = w.notice_env {
        argv.extend(["--notice-env".to_string(), name.to_string()]);
    }
    if let Some(seconds) = w.orphan_seconds {
        argv.extend(["--orphan-seconds".to_string(), python_float_text(py, seconds)?]);
    }
    if let Some(socket) = w.owner_socket {
        argv.extend(["--owner-socket".to_string(), socket.to_string()]);
    }
    if let Some(path) = w.exit_path {
        argv.extend(["--exit-path".to_string(), path.to_string()]);
    }
    if let Some((reference, sha256, dir)) = w.fetch {
        argv.extend(["--fetch".to_string(), format!("{reference}@sha256:{sha256}"), "--binaries-dir".to_string(), dir.to_string()]);
    }
    argv.push("--".to_string());
    Ok(argv)
}

/// The head of the command that starts a job's child (and the entry check) under the shim or the native watcher `native` (when `None` the Python shim runs).
#[pyfunction]
#[pyo3(signature = (python, grace_ms, *, stamp_lines, notice_env, orphan_seconds=None, owner_socket=None, exit_path=None, native=None))]
#[allow(clippy::too_many_arguments)]
pub fn shim_argv<'py>(
    py: Python<'py>,
    python: &str,
    grace_ms: i64,
    stamp_lines: bool,
    notice_env: Option<&str>,
    orphan_seconds: Option<f64>,
    owner_socket: Option<&str>,
    exit_path: Option<&str>,
    native: Option<&str>,
) -> PyResult<Bound<'py, PyTuple>> {
    let words = shim_words(py, &ShimWords { python, grace_ms, stamp_lines, notice_env, orphan_seconds, owner_socket, exit_path, native, fetch: None })?;
    PyTuple::new(py, words)
}

// ---- JobLaunch -----------------------------------------------------------------------------------------------------------------------------

/// How a job's child process is started: `argv` the command; `cwd` the working directory; `env` and `env_mode` the child's environment as `StartProcess`
/// takes it (a tree job extends the worker's environment, an environment-root job replaces it); `work_dir` a directory emptied and made again before the
/// start (environment-root jobs only); `last_used` the file written before the start that marks the root as used (same); `entry_args` the arguments after the
/// entry module (the job's args and the packed Program's `--program`); `entry_env` the environment an entry runs in (environment-root jobs only).
#[pyclass(frozen, eq, name = "JobLaunch", module = "doeff_job")]
pub struct JobLaunch {
    #[pyo3(get)]
    argv: Py<PyAny>,
    #[pyo3(get)]
    cwd: String,
    #[pyo3(get)]
    env: Py<PyAny>,
    #[pyo3(get)]
    env_mode: Py<PyAny>,
    #[pyo3(get)]
    work_dir: Option<String>,
    #[pyo3(get)]
    last_used: Option<String>,
    #[pyo3(get)]
    entry_args: Py<PyAny>,
    #[pyo3(get)]
    entry_env: Py<PyAny>,
}

impl PartialEq for JobLaunch {
    fn eq(&self, other: &Self) -> bool {
        Python::attach(|py| {
            let same = |a: &Py<PyAny>, b: &Py<PyAny>| a.bind(py).eq(b.bind(py)).unwrap_or(false);
            same(&self.argv, &other.argv)
                && self.cwd == other.cwd
                && same(&self.env, &other.env)
                && same(&self.env_mode, &other.env_mode)
                && self.work_dir == other.work_dir
                && self.last_used == other.last_used
                && same(&self.entry_args, &other.entry_args)
                && same(&self.entry_env, &other.entry_env)
        })
    }
}

#[pymethods]
impl JobLaunch {
    #[new]
    #[pyo3(signature = (argv, cwd, env, env_mode, work_dir, last_used, entry_args=None, entry_env=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        argv: Bound<'_, PyAny>,
        cwd: String,
        env: Bound<'_, PyAny>,
        env_mode: Bound<'_, PyAny>,
        work_dir: Option<String>,
        last_used: Option<String>,
        entry_args: Option<Bound<'_, PyAny>>,
        entry_env: Option<Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let empty = || -> PyResult<Py<PyAny>> { Ok(PyTuple::empty(py).into_any().unbind()) };
        Ok(JobLaunch {
            argv: argv.unbind(),
            cwd,
            env: env.unbind(),
            env_mode: env_mode.unbind(),
            work_dir,
            last_used,
            entry_args: match entry_args {
                Some(value) => value.unbind(),
                None => empty()?,
            },
            entry_env: match entry_env {
                Some(value) => value.unbind(),
                None => empty()?,
            },
        })
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        Ok(format!(
            "JobLaunch(argv={}, cwd={:?}, env={}, env_mode={}, work_dir={:?}, last_used={:?}, entry_args={}, entry_env={})",
            self.argv.bind(py).repr()?,
            self.cwd,
            self.env.bind(py).repr()?,
            self.env_mode.bind(py).repr()?,
            self.work_dir,
            self.last_used,
            self.entry_args.bind(py).repr()?,
            self.entry_env.bind(py).repr()?
        ))
    }
}

fn strings_to_tuple<'py>(py: Python<'py>, items: &[String]) -> PyResult<Bound<'py, PyTuple>> {
    PyTuple::new(py, items)
}

fn concat<'py>(py: Python<'py>, parts: &[&Bound<'py, PyTuple>]) -> PyResult<Bound<'py, PyTuple>> {
    let mut all: Vec<Bound<'py, PyAny>> = Vec::new();
    for part in parts {
        for item in part.iter() {
            all.push(item);
        }
    }
    PyTuple::new(py, all)
}

/// Whether a job declares an environment root (a runtime environment with content).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EnvRoot {
    Absent,
    Declared,
}

impl EnvRoot {
    /// A runtime environment with content declares a root; an empty or missing one does not.
    fn of(runtime_env: Option<&str>) -> Self {
        runtime_env.filter(|text| !text.is_empty()).map_or(Self::Absent, |_| Self::Declared)
    }

    /// A binary job runs without an environment root, so a declared one refuses it.
    fn permits_binary(self) -> Result<(), LaunchRefusal> {
        match self {
            Self::Absent => Ok(()),
            Self::Declared => Err(LaunchRefusal::EnvRootAlso),
        }
    }
}

/// Why a binary job cannot start, in the order the three are named when several hold.
#[derive(Debug, PartialEq, Eq)]
pub enum LaunchRefusal {
    EnvRootAlso,
    NoNativeWatcher,
    NoBinariesDir,
}

impl LaunchRefusal {
    /// The text naming the job `name` and what is missing.
    fn text(&self, name: &str) -> String {
        match self {
            Self::EnvRootAlso => format!("the job {name} declares both a binary and an environment root"),
            Self::NoNativeWatcher => format!("the binary job {name} needs the native watcher (doeff-watch)"),
            Self::NoBinariesDir => format!("the binary job {name} needs the directory binaries are placed in"),
        }
    }
}

/// The native watcher and the directory a binary job's executable is placed in.
pub struct BinaryPlace<'a> {
    native_watch: &'a str,
    binaries_dir: &'a str,
}

/// The place a binary job starts from, or the first refusal. The one definition of the three refusals: [`job_launch`] raises it as a `ValueError` and
/// the host asks it through [`launch_refusal`] before any child process is made.
pub fn binary_place<'a>(root: EnvRoot, native_watch: Option<&'a str>, binaries_dir: Option<&'a str>) -> Result<BinaryPlace<'a>, LaunchRefusal> {
    root.permits_binary()
        .and_then(|()| native_watch.ok_or(LaunchRefusal::NoNativeWatcher))
        .and_then(|native_watch| binaries_dir.ok_or(LaunchRefusal::NoBinariesDir).map(|binaries_dir| BinaryPlace { native_watch, binaries_dir }))
}

/// The refusal text for a job spec, as the host asks it before it starts the job (`None` = it can start).
#[pyfunction]
#[pyo3(signature = (spec, native_watch=None, binaries_dir=None))]
pub fn launch_refusal(spec: &Bound<'_, JobSpec>, native_watch: Option<&str>, binaries_dir: Option<&str>) -> Option<String> {
    let s = spec.get();
    let refused = binary_place(EnvRoot::of(s.runtime_env.as_deref()), native_watch, binaries_dir).err();
    s.binary.as_ref().and(refused).map(|refusal| refusal.text(&s.name))
}

/// How a job's child process is started, decided from the values handed over (the host does the I/O).
///
/// The child's context (`DOEFF_WORKER_*`) is built by [`process_context_environ`]; a Program job gets its packed Program's file as an argument and as the
/// variable `program_env` names. An environment-root job starts the root's venv's `hy` directly with a replaced environment cut from the allow list
/// (`allowed_env` is the worker's environment cut to it, read by the caller); every other job gets the code tree's `PYTHONPATH` (`layout`) and extends the
/// worker's environment. A job that declares a binary starts the native watcher (`native_watch`), which fetches the executable into `binaries_dir` by its
/// digest and runs it: a binary job has no Python process under the worker, and it is refused (before anything starts) when the native watcher or the
/// directory is missing, or when the job also declares an environment root.
#[pyfunction]
#[pyo3(signature = (spec, code_path, instance, attempt, *, entry, venv, python, hy_command, extra_env, layout, allowed_env, worker_pid, program_path, program_env, work_dir, shim_grace_ms, notice_env, owner_socket=None, exit_path=None, native_watch=None, binaries_dir=None))]
#[allow(clippy::too_many_arguments)]
pub fn job_launch<'py>(
    py: Python<'py>,
    spec: &Bound<'py, JobSpec>,
    code_path: &str,
    instance: &str,
    attempt: i64,
    entry: &str,
    venv: Option<&str>,
    python: &str,
    hy_command: &str,
    extra_env: Env,
    layout: &Bound<'py, PyAny>,
    allowed_env: Env,
    worker_pid: i64,
    program_path: Option<&str>,
    program_env: &str,
    work_dir: &str,
    shim_grace_ms: i64,
    notice_env: &str,
    owner_socket: Option<&str>,
    exit_path: Option<&str>,
    native_watch: Option<&str>,
    binaries_dir: Option<&str>,
) -> PyResult<JobLaunch> {
    let s = spec.get();
    let context: Env = process_context_environ(py, spec, instance, attempt)?.extract()?;
    let mut worker_env = context;
    worker_env.insert(crate::context::var::PID.to_string(), worker_pid.to_string());
    if let Some(path) = program_path.filter(|path| !path.is_empty()) {
        worker_env.insert(program_env.to_string(), path.to_string());
    }
    let program_args: Vec<String> = match program_path.filter(|path| !path.is_empty()) {
        Some(path) => vec!["--program".to_string(), path.to_string()],
        None => Vec::new(),
    };
    let environ: Env = s.environ.iter().cloned().collect();
    let orphan = orphan_seconds_of(spec);
    let args_tuple = strings_to_tuple(py, &s.args)?;
    let program_tuple = strings_to_tuple(py, &program_args)?;
    let entry_args = concat(py, &[&args_tuple, &program_tuple])?;
    let root = EnvRoot::of(s.runtime_env.as_deref());
    let env_mode_class = py.import("doeff_core_effects")?.getattr("EnvMode")?;

    if let Some(binary) = &s.binary {
        let place = binary_place(root, native_watch, binaries_dir).map_err(|refusal| PyValueError::new_err(refusal.text(&s.name)))?;
        let fetch = Some((binary.ref_.as_str(), binary.sha256.as_str(), place.binaries_dir));
        let words = ShimWords { python, grace_ms: shim_grace_ms, stamp_lines: true, notice_env: Some(notice_env), orphan_seconds: orphan, owner_socket, exit_path, native: Some(place.native_watch), fetch };
        let shim = PyTuple::new(py, shim_words(py, &words)?)?;
        let mut env: Env = extra_env;
        env.extend(environ);
        env.extend(worker_env);
        env.retain(|name, _| !WITHHELD_ENV_NAMES.contains(&name.as_str()));
        return Ok(JobLaunch {
            argv: concat(py, &[&shim, &args_tuple])?.into_any().unbind(),
            cwd: code_path.to_string(),
            env: entries_of(py, &env)?.into_any().unbind(),
            env_mode: env_mode_class.getattr("EXTEND")?.unbind(),
            work_dir: None,
            last_used: None,
            entry_args: entry_args.into_any().unbind(),
            entry_env: PyTuple::empty(py).into_any().unbind(),
        });
    }

    let words = ShimWords { python, grace_ms: shim_grace_ms, stamp_lines: true, notice_env: Some(notice_env), orphan_seconds: orphan, owner_socket, exit_path, native: native_watch, fetch: None };
    let shim = PyTuple::new(py, shim_words(py, &words)?)?;
    if root == EnvRoot::Declared {
        let declared: Value = serde_json::from_str(s.runtime_env.as_deref().unwrap_or("{}")).map_err(|error| PyValueError::new_err(error.to_string()))?;
        let mut declared_env: Env = Env::new();
        if let Some(Value::Array(vars)) = declared.get("envVars") {
            for var in vars {
                let name = var.get("name").and_then(Value::as_str).ok_or_else(|| PyKeyError::new_err("name"))?;
                let value = var.get("value").and_then(Value::as_str).ok_or_else(|| PyKeyError::new_err("value"))?;
                declared_env.insert(name.to_string(), value.to_string());
            }
        }
        declared_env.extend(environ);
        let child_env = layered(&allowed_env, &extra_env, &declared_env, &worker_env);
        let venv = venv.ok_or_else(|| PyValueError::new_err(format!("the venv path of the root {code_path} of the environment-root job {} was not handed over", s.name)))?;
        let bin = join(venv, "bin");
        let mut entry_env = child_env;
        let path = entry_env.get("PATH").cloned().unwrap_or_default();
        entry_env.insert("PATH".to_string(), if path.is_empty() { bin } else { format!("{bin}:{path}") });
        entry_env.insert("VIRTUAL_ENV".to_string(), venv.to_string());
        let entries = entries_of(py, &entry_env)?;
        let root_hy = project_hy(venv);
        let tail = strings_to_tuple(py, &[root_hy, "-m".to_string(), entry.to_string()])?;
        return Ok(JobLaunch {
            argv: concat(py, &[&shim, &tail, &args_tuple, &program_tuple])?.into_any().unbind(),
            cwd: work_dir.to_string(),
            env: entries.clone().into_any().unbind(),
            env_mode: env_mode_class.getattr("REPLACE")?.unbind(),
            work_dir: Some(work_dir.to_string()),
            last_used: Some(format!("{code_path}/.last-used")),
            entry_args: entry_args.into_any().unbind(),
            entry_env: entries.into_any().unbind(),
        });
    }

    // A tree job: the worker's environment is extended; the names that must reach no child are dropped from what is added (the worker's own environment,
    // which is inherited whole, is kept clean by the deployment's template).
    let mut tree_env: Env = extra_env;
    tree_env.extend(environ);
    tree_env.insert("PYTHONPATH".to_string(), layout.call_method1("pythonpath", (code_path,))?.extract::<String>()?);
    tree_env.extend(worker_env);
    tree_env.retain(|name, _| !WITHHELD_ENV_NAMES.contains(&name.as_str()));
    let tail = strings_to_tuple(py, &[hy_command.to_string(), "-m".to_string(), entry.to_string()])?;
    Ok(JobLaunch {
        argv: concat(py, &[&shim, &tail, &args_tuple, &program_tuple])?.into_any().unbind(),
        cwd: code_path.to_string(),
        env: entries_of(py, &tree_env)?.into_any().unbind(),
        env_mode: env_mode_class.getattr("EXTEND")?.unbind(),
        work_dir: None,
        last_used: None,
        entry_args: entry_args.into_any().unbind(),
        entry_env: PyTuple::empty(py).into_any().unbind(),
    })
}

/// What a child of a worker reads from its environment, as the typed reader reads it ([`crate::context::WorkerContext`]), as a dict. A variable that
/// is missing or has the wrong type raises `ValueError` naming every such variable; nothing is defaulted.
#[pyfunction]
pub fn worker_context_of_environ<'py>(py: Python<'py>, environ: BTreeMap<String, String>) -> PyResult<Bound<'py, PyDict>> {
    let context = crate::context::WorkerContext::from_lookup(&|name| environ.get(name).cloned())
        .map_err(|error| PyValueError::new_err(error.to_string()))?;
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

/// The constants the worker reads, as Python values (a frozenset of the allowed names, the prefixes as a tuple).
pub fn add_constants(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    let allowed: BTreeSet<&str> = CHILD_ENV_ALLOWED.iter().chain(CHILD_ENV_LOG.iter()).copied().collect();
    m.add("CHILD_ENV_ALLOWED", PyFrozenSet::new(py, allowed)?)?;
    m.add("CHILD_ENV_PREFIXES", PyTuple::new(py, CHILD_ENV_PREFIXES)?)?;
    m.add("WITHHELD_ENV_NAMES", PyFrozenSet::new(py, WITHHELD_ENV_NAMES)?)?;
    m.add("WORKER_ENTRY_PLACE", WORKER_ENTRY_PLACE)?;
    m.add("TASK_MEMORY_MIB_VAR", TASK_MEMORY_MIB_VAR)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binary_job_is_refused_for_each_of_the_three_missing_things_and_named() {
        let refusal = |root, native, dir| binary_place(root, native, dir).err().map(|why| why.text("runner"));
        let (absent, declared) = (EnvRoot::Absent, EnvRoot::Declared);
        assert_eq!(refusal(declared, Some("/w"), Some("/b")).as_deref(), Some("the job runner declares both a binary and an environment root"));
        assert_eq!(refusal(absent, None, Some("/b")).as_deref(), Some("the binary job runner needs the native watcher (doeff-watch)"));
        assert_eq!(refusal(absent, Some("/w"), None).as_deref(), Some("the binary job runner needs the directory binaries are placed in"));
        assert_eq!(refusal(absent, Some("/w"), Some("/b")), None);
        // Several things missing at once: the first of the three, in this order, is the one named.
        assert_eq!(refusal(declared, None, None).as_deref(), Some("the job runner declares both a binary and an environment root"));
        assert_eq!(refusal(absent, None, None).as_deref(), Some("the binary job runner needs the native watcher (doeff-watch)"));
    }

    #[test]
    fn an_environment_root_is_declared_only_by_a_non_empty_runtime_environment() {
        assert!(EnvRoot::of(None) == EnvRoot::Absent && EnvRoot::of(Some("")) == EnvRoot::Absent);
        assert!(EnvRoot::of(Some("{}")) == EnvRoot::Declared);
    }

    #[test]
    fn normpath_matches_posixpath() {
        for (input, expected) in [
            ("", "."),
            (".", "."),
            ("/", "/"),
            ("//", "//"),
            ("///", "/"),
            ("/a/b/", "/a/b"),
            ("/a//b/./c/..", "/a/b"),
            ("a/../..", ".."),
            ("/..", "/"),
            ("../a", "../a"),
            ("a/b/../../..", ".."),
            ("//a", "//a"),
            ("///a", "/a"),
        ] {
            assert_eq!(normpath(input), expected, "{input:?}");
        }
    }

    #[test]
    fn join_matches_posixpath() {
        assert_eq!(join("a", "b"), "a/b");
        assert_eq!(join("a/", "b"), "a/b");
        assert_eq!(join("a", "/b"), "/b");
        assert_eq!(join("", "b"), "b");
        assert_eq!(root_venv("/x//y/"), "/x/y/.venv");
    }

    #[test]
    fn the_allow_list_takes_the_names_and_the_prefixes_and_the_log_names() {
        for name in ["PATH", "HOME", "LC_ALL", "LC_CTYPE", "DOEFF_JOB_LOG_OTLP", "CARGO_BUILD_BUILD_DIR"] {
            assert!(is_allowed_name(name), "{name}");
        }
        for name in ["PYTHONPATH", "VIRTUAL_ENV", "LD_LIBRARY_PATH", "UV_PROJECT", "AWS_SECRET_KEY", "CLAUDE_PROJECT_DIR"] {
            assert!(!is_allowed_name(name), "{name}");
        }
    }

    #[test]
    fn layers_override_in_order_and_the_withheld_names_leave_every_layer() {
        let env = |pairs: &[(&str, &str)]| -> Env { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let merged = layered(
            &env(&[("PATH", "/bin"), ("PYTHONPATH", "x"), ("LC_ALL", "C"), ("CLAUDE_PROJECT_DIR", "p")]),
            &env(&[("A", "extra"), ("PATH", "/extra")]),
            &env(&[("A", "declared"), ("CLAUDE_PROJECT_DIR", "q")]),
            &env(&[("B", "worker")]),
        );
        assert_eq!(merged, env(&[("A", "declared"), ("B", "worker"), ("LC_ALL", "C"), ("PATH", "/extra")]));
    }
}
