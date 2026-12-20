//! The wire form of a job declaration: the coordinator's heartbeat reply carries one JSON object per job, and the worker reads it back into a [`JobSpec`].
//!
//! Both directions used to be Hy (`replies.spec-json` in the coordinator, `declared.declared-job-spec` in the worker); they live here now, so the
//! one place that spells the rows is the one place that reads them. A field that a job does not have is not written, so a row without a binary is the
//! same bytes it was before the field existed, and a reader that does not know a field skips it.
//!
//! The refusals (`cpuShare`, `warmFloor`) are the rules every sender, the coordinator and the worker apply to the same fields; the Hy rule module
//! re-exports them from here.

use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList, PyString, PyTuple};
use pyo3::{create_exception, IntoPyObjectExt};

use crate::job_spec::{default_handover, BinarySpec, JobSpec};

create_exception!(
    doeff_job,
    DeclaredReplyMalformed,
    PyValueError,
    "A heartbeat reply's job row cannot be read as a declaration: a field the worker needs is missing or has the wrong form."
);

/// The longest `warmFloor` list a job may declare.
const WARM_FLOOR_MAX: usize = 64;

fn malformed(message: String) -> PyErr {
    DeclaredReplyMalformed::new_err(message)
}

/// `str(value)` of an optional wire value (`None` when the row has no such key), the way Python's `str.format("{}")` spells it.
fn shown(value: &Option<Bound<'_, PyAny>>) -> PyResult<String> {
    match value {
        Some(value) => Ok(value.str()?.to_string()),
        None => Ok("None".to_string()),
    }
}

/// `repr(value)` of an optional wire value, the way `"{!r}"` spells it.
fn repr_of(value: &Option<Bound<'_, PyAny>>) -> PyResult<String> {
    match value {
        Some(value) => Ok(value.repr()?.to_string()),
        None => Ok("None".to_string()),
    }
}

// ---- refusals ---------------------------------------------------------------------------------------------------------------------------------

fn is_cpu_share_name(text: &str) -> bool {
    let mut chars = text.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok && text.chars().count() <= 32 && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Why a job's CPU share name `cpuShare` (absent = `None`) cannot be accepted, or `None` when it can. One rule for the sender, the coordinator and the worker.
#[pyfunction]
pub fn cpu_share_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    if let Ok(text) = value.cast::<PyString>() {
        if is_cpu_share_name(&text.to_string()) {
            return Ok(None);
        }
    }
    Ok(Some(format!(
        "cpuShare is a share name (1 to 32 of a-z, 0-9 and -, starting with a letter or a digit) or null: {}",
        value.repr()?
    )))
}

fn is_module_name(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|part| {
            let mut chars = part.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Why a job's `warmFloor` (absent = `None`: the module names the floor's waiting child reads ahead of time) cannot be accepted, or `None` when it can.
/// A declaration that also sets `coldStart` is refused: the two marks say opposite things about the same job.
#[pyfunction]
#[pyo3(signature = (value, cold_start=None))]
pub fn warm_floor_refusal(value: &Bound<'_, PyAny>, cold_start: Option<&Bound<'_, PyAny>>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    if !(value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>()) {
        return Ok(Some(format!("warmFloor is a list of module names or null: {}", value.repr()?)));
    }
    let items: Vec<Bound<'_, PyAny>> = value.try_iter()?.collect::<PyResult<_>>()?;
    if items.len() > WARM_FLOOR_MAX {
        return Ok(Some(format!("warmFloor holds at most {WARM_FLOOR_MAX} modules: {} given", items.len())));
    }
    let mut names: Vec<String> = Vec::with_capacity(items.len());
    for item in &items {
        match item.cast::<PyString>() {
            Ok(text) if is_module_name(&text.to_string()) => names.push(text.to_string()),
            _ => {
                return Ok(Some(format!("an element of warmFloor is a module name (identifiers joined by dots): {}", value.repr()?)));
            }
        }
    }
    let mut sorted = names.clone();
    sorted.sort();
    sorted.dedup();
    if sorted.len() != names.len() {
        return Ok(Some(format!("a module name of warmFloor appears twice: {}", value.repr()?)));
    }
    if !names.is_empty() && cold_start.is_some_and(is_true) {
        return Ok(Some("warmFloor and coldStart do not go together (the mark that forks from the floor's waiting child and the mark that does not)".to_string()));
    }
    Ok(None)
}

fn is_true(value: &Bound<'_, PyAny>) -> bool {
    value.is_instance_of::<PyBool>() && value.is_truthy().unwrap_or(false)
}

// ---- JobSpec -> row ---------------------------------------------------------------------------------------------------------------------------

/// The reading of a job's handover typestate: the state's value (`owned`, `handed`, `succeeded`, `abandoned`) and the holder, if any.
fn handover_parts(py: Python<'_>, spec: &JobSpec) -> PyResult<(String, Option<String>)> {
    let handover = match &spec.handover {
        Some(handover) => handover.bind(py).clone(),
        None => default_handover(py)?.into_bound(py),
    };
    let state: String = handover.getattr("state")?.getattr("value")?.extract()?;
    let by: Option<String> = handover.getattr("by")?.extract()?;
    Ok((state, by))
}

/// One job's declaration as the row the coordinator sends in the heartbeat reply. A field a job does not have is left out.
///
/// `handover_state` says the receiving worker declared the capability `handover-state`: it gets the one field `handover` (an owned job has none); a worker
/// that did not gets the older `supersededBy` and `handoffAbandoned` (the two spellings are never sent to the same worker).
#[pyfunction]
#[pyo3(signature = (spec, handover_state=false))]
pub fn spec_json<'py>(spec: &Bound<'py, JobSpec>, handover_state: bool) -> PyResult<Bound<'py, PyDict>> {
    let py = spec.py();
    let s = spec.get();
    let row = PyDict::new(py);
    row.set_item("name", &s.name)?;
    row.set_item("entry", &s.entry)?;
    row.set_item("args", PyList::new(py, &s.args)?)?;
    row.set_item("revision", &s.revision)?;
    row.set_item("once", s.once)?;
    // A Program job: the key of its packed Program, the senders' versions (the child's entry compares them) and its environment.
    if s.program.as_deref().is_some_and(|program| !program.is_empty()) {
        row.set_item("program", s.program.as_deref())?;
        let versions = PyDict::new(py);
        for (name, version) in s.versions.iter().flatten() {
            versions.set_item(name, version)?;
        }
        row.set_item("versions", versions)?;
    }
    if !s.environ.is_empty() {
        let environ = PyDict::new(py);
        for (name, value) in &s.environ {
            environ.set_item(name, value)?;
        }
        row.set_item("environ", environ)?;
    }
    if let Some(content) = &s.content {
        row.set_item("content", content)?;
    }
    if let Some(placement) = s.placement {
        row.set_item("placement", placement)?;
    }
    if let Some(runtime_env) = &s.runtime_env {
        row.set_item("runtimeEnv", py.import("json")?.call_method1("loads", (runtime_env,))?)?;
    }
    if s.handoff {
        row.set_item("handoff", true)?;
        row.set_item("readyInstance", &s.ready_instance)?;
        if let Some(lapsed) = &s.lapsed_instance {
            row.set_item("lapsedInstance", lapsed)?;
        }
        let (state, by) = handover_parts(py, s)?;
        if handover_state {
            if state != "owned" {
                let handover = PyDict::new(py);
                handover.set_item("state", &state)?;
                if let Some(by) = &by {
                    handover.set_item("by", by)?;
                }
                row.set_item("handover", handover)?;
            }
        } else {
            if state == "abandoned" {
                row.set_item("handoffAbandoned", true)?;
            }
            match (state.as_str(), &by) {
                ("succeeded", Some(by)) => row.set_item("supersededBy", by)?,
                ("handed", by) => row.set_item("supersededBy", format!("generation:{}", by.as_deref().unwrap_or("")))?,
                _ => {}
            }
        }
        if s.hold_version {
            row.set_item("holdVersion", true)?;
        }
    }
    if s.elder_runs {
        row.set_item("elderRuns", true)?;
    }
    if s.handoff {
        if let Some(retired_ms) = s.retired_ms {
            row.set_item("retiredMs", retired_ms)?;
        }
        if let Some(retired_limit) = s.retired_limit {
            row.set_item("retiredLimit", retired_limit)?;
        }
        if !s.retired_held.is_empty() {
            row.set_item("retiredHeld", PyList::new(py, &s.retired_held)?)?;
        }
    }
    if s.keep_when_cut_off {
        row.set_item("keepWhenCutOff", true)?;
    }
    // The declared memory peak is in every row: the worker's memory watch refuses a row without it.
    row.set_item("peakMiB", s.peak_mib)?;
    if let Some(cpu_share) = &s.cpu_share {
        row.set_item("cpuShare", cpu_share)?;
    }
    if s.cold_start {
        row.set_item("coldStart", true)?;
    }
    if !s.warm_floor.is_empty() {
        row.set_item("warmFloor", PyList::new(py, &s.warm_floor)?)?;
    }
    if let Some(binary) = &s.binary {
        let found = PyDict::new(py);
        found.set_item("source", &binary.source)?;
        found.set_item("ref", &binary.ref_)?;
        found.set_item("sha256", &binary.sha256)?;
        row.set_item("binary", found)?;
    }
    Ok(row)
}

// ---- row -> JobSpec ---------------------------------------------------------------------------------------------------------------------------

/// A mapping's items as a tuple of `(name, value)` pairs in name order (the form `JobSpec.environ` and `JobSpec.versions` have).
fn sorted_pairs<'py>(py: Python<'py>, mapping: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>> {
    let dict = mapping.cast::<PyDict>()?;
    let keys = dict.keys();
    keys.sort()?;
    let mut pairs = Vec::with_capacity(keys.len());
    for key in keys.iter() {
        let value = dict.get_item(&key)?.ok_or_else(|| PyKeyError::new_err(key.to_string()))?;
        pairs.push(PyTuple::new(py, [key, value])?);
    }
    PyTuple::new(py, pairs)
}

/// The handover typestate a row carries: the field `handover` of a newer coordinator, or the `handoffAbandoned` and `supersededBy` of an older one.
fn handover_of_row<'py>(py: Python<'py>, job: &Bound<'py, PyDict>, name: &Option<Bound<'py, PyAny>>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let default = default_handover(py)?.into_bound(py);
    let handover_class = default.get_type();
    let state_class = default.getattr("state")?.get_type();
    let make = |state: Bound<'py, PyAny>, by: Option<String>| -> PyResult<Option<Bound<'py, PyAny>>> {
        let kwargs = PyDict::new(py);
        kwargs.set_item("state", state)?;
        kwargs.set_item("by", by)?;
        Ok(Some(handover_class.call((), Some(&kwargs))?))
    };
    let state_named = |text: &str| state_class.call1((text,));
    let raw = job.get_item("handover")?.filter(|value| !value.is_none());
    if let Some(raw) = raw {
        let Ok(raw) = raw.cast::<PyDict>() else {
            return Err(malformed(format!("the heartbeat reply's job {} has a handover that is not an object: {}", shown(name)?, raw.repr()?)));
        };
        let state_text = raw.get_item("state")?;
        let by = raw.get_item("by")?;
        let mut known = Vec::new();
        for member in state_class.try_iter()? {
            known.push(member?.getattr("value")?.extract::<String>()?);
        }
        let state_name = state_text.as_ref().and_then(|text| text.cast::<PyString>().ok().map(|text| text.to_string()));
        let Some(state_name) = state_name.filter(|text| known.contains(text)) else {
            return Err(malformed(format!("the heartbeat reply's job {} has a handover.state that cannot be read: {}", shown(name)?, repr_of(&state_text)?)));
        };
        let by = by.and_then(|by| by.extract::<String>().ok());
        return make(state_named(&state_name)?, by);
    }
    // An older coordinator's reply: no field `handover`, but `handoffAbandoned` and `supersededBy`.
    if job.get_item("handoffAbandoned")?.is_some_and(|flag| flag.is_truthy().unwrap_or(false)) {
        return make(state_named("abandoned")?, None);
    }
    if let Some(superseded) = job.get_item("supersededBy")?.filter(|value| !value.is_none()) {
        return match superseded.extract::<String>() {
            Ok(text) => match text.strip_prefix("generation:") {
                Some(by) => make(state_named("handed")?, Some(by.to_string())),
                None => make(state_named("succeeded")?, Some(text)),
            },
            Err(_) => make(state_named("succeeded")?, None),
        };
    }
    Ok(None)
}

/// The binary a row declares: `{"source", "ref", "sha256"}` or absent.
fn binary_of_row<'py>(py: Python<'py>, job: &Bound<'py, PyDict>, name: &Option<Bound<'py, PyAny>>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let Some(raw) = job.get_item("binary")?.filter(|value| !value.is_none()) else {
        return Ok(None);
    };
    let bad = |why: &str| malformed(format!("the heartbeat reply's job {} has a binary that {why}: {}", shown(name).unwrap_or_default(), raw.repr().map(|r| r.to_string()).unwrap_or_default()));
    let Ok(fields) = raw.cast::<PyDict>() else {
        return Err(bad("is not an object"));
    };
    let mut texts: Vec<String> = Vec::with_capacity(3);
    for key in ["source", "ref", "sha256"] {
        match fields.get_item(key)?.and_then(|value| value.extract::<String>().ok()) {
            Some(text) => texts.push(text),
            None => return Err(bad(&format!("has no text field {key}"))),
        }
    }
    py.get_type::<BinarySpec>().call1((texts[0].as_str(), texts[1].as_str(), texts[2].as_str())).map(Some).map_err(|error| bad(&error.value(py).to_string()))
}

/// One job row of the heartbeat reply as the `JobSpec` the worker starts.
///
/// `draining` is the reply's flag that this worker is draining: it holds every job's version (the worker neither prepares nor starts a version declared
/// during the drain). It has no default on purpose, so a new reader that forgets it fails at the call. `placed` is where the runtime environment of the
/// row puts the job: an object with `revision`, `runtime_env` and `env_key` (the caller works it out from the row's `runtimeEnv`; a row without one needs
/// none and the revision is the row's).
///
/// A Program job's row without `versions`, and any row whose `peakMiB` is not an integer of 0 or more, is refused as [`DeclaredReplyMalformed`]: the first
/// is an older coordinator's reply (raise the coordinator before the workers); a resident job always has a declared memory peak, which the memory watch
/// takes as its base size.
#[pyfunction]
#[pyo3(signature = (job, draining, placed=None))]
pub fn declared_job_spec<'py>(
    py: Python<'py>,
    job: &Bound<'py, PyDict>,
    draining: bool,
    placed: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let name = job.get_item("name")?;
    let versions = job.get_item("versions")?;
    let program_row = job.contains("program")?;
    if program_row && !versions.as_ref().is_some_and(|versions| versions.is_instance_of::<PyDict>()) {
        return Err(malformed(format!(
            "the heartbeat reply's Program job {} has no versions (an object of name to version): {} - an older coordinator's reply (raise the coordinator before the workers)",
            shown(&name)?,
            repr_of(&versions)?
        )));
    }
    let peak = job.get_item("peakMiB")?;
    let peak_ok = match &peak {
        Some(peak) => peak.is_instance_of::<pyo3::types::PyInt>() && !peak.is_instance_of::<PyBool>() && peak.ge(0)?,
        None => false,
    };
    if !peak_ok {
        return Err(malformed(format!(
            "the heartbeat reply's job {} has a peakMiB (its declared memory peak) that is not an integer of 0 or more: {} - a job without a declared peak is not accepted",
            shown(&name)?,
            repr_of(&peak)?
        )));
    }

    let (revision, runtime_env, env_key): (Bound<'py, PyAny>, Bound<'py, PyAny>, Bound<'py, PyAny>) = match placed {
        Some(placed) => (placed.getattr("revision")?, placed.getattr("runtime_env")?, placed.getattr("env_key")?),
        None => {
            if job.get_item("runtimeEnv")?.is_some_and(|declared| !declared.is_none()) {
                return Err(PyValueError::new_err("a job row with a runtimeEnv needs its placement (revision, runtime_env, env_key)"));
            }
            let revision = job.get_item("revision")?.ok_or_else(|| PyKeyError::new_err("revision"))?;
            let revision = if revision.is_truthy()? { revision } else { "".into_bound_py_any(py)? };
            (revision, py.None().into_bound(py), py.None().into_bound(py))
        }
    };

    let row = |key: &str| job.get_item(key);
    let flag = |key: &str| -> PyResult<bool> { Ok(row(key)?.is_some_and(|value| value.is_truthy().unwrap_or(false))) };
    let strict = |key: &str| -> PyResult<bool> { Ok(row(key)?.is_some_and(|value| is_true(&value))) };
    let tuple_of = |key: &str| -> PyResult<Bound<'py, PyAny>> {
        match row(key)?.filter(|value| !value.is_none()) {
            Some(value) => Ok(py.get_type::<PyTuple>().call1((value,))?),
            None => Ok(PyTuple::empty(py).into_any()),
        }
    };

    let kwargs = PyDict::new(py);
    kwargs.set_item("once", flag("once")?)?;
    kwargs.set_item("placement", row("placement")?)?;
    kwargs.set_item("handoff", flag("handoff")?)?;
    kwargs.set_item("ready_instance", row("readyInstance")?)?;
    kwargs.set_item("lapsed_instance", row("lapsedInstance")?)?;
    kwargs.set_item("runtime_env", runtime_env)?;
    kwargs.set_item("env_key", env_key)?;
    kwargs.set_item("handover", handover_of_row(py, job, &name)?)?;
    kwargs.set_item("retired_ms", row("retiredMs")?)?;
    kwargs.set_item("retired_limit", row("retiredLimit")?)?;
    kwargs.set_item("retired_held", tuple_of("retiredHeld")?)?;
    kwargs.set_item("elder_runs", flag("elderRuns")?)?;
    kwargs.set_item("program", row("program")?)?;
    kwargs.set_item("versions", match &versions {
        Some(versions) if program_row => Some(sorted_pairs(py, versions)?),
        _ => None,
    })?;
    kwargs.set_item("environ", match row("environ")? {
        Some(environ) => sorted_pairs(py, &environ)?,
        None => PyTuple::empty(py),
    })?;
    kwargs.set_item("keep_when_cut_off", strict("keepWhenCutOff")?)?;
    kwargs.set_item("hold_version", draining || strict("holdVersion")?)?;
    kwargs.set_item("content", row("content")?)?;
    kwargs.set_item("peak_mib", peak)?;
    let share = row("cpuShare")?;
    let share = match share {
        Some(share) if share.is_instance_of::<PyString>() && cpu_share_refusal(&share)?.is_none() => Some(share),
        _ => None,
    };
    kwargs.set_item("cpu_share", share)?;
    kwargs.set_item("cold_start", strict("coldStart")?)?;
    let warm_floor = row("warmFloor")?;
    let cold_start = row("coldStart")?;
    let floor_ok = match &warm_floor {
        Some(floor) => warm_floor_refusal(floor, cold_start.as_ref())?.is_none(),
        None => true,
    };
    kwargs.set_item("warm_floor", if floor_ok { tuple_of("warmFloor")? } else { PyTuple::empty(py).into_any() })?;
    kwargs.set_item("binary", binary_of_row(py, job, &name)?)?;

    let entry = job.get_item("entry")?.ok_or_else(|| PyKeyError::new_err("entry"))?;
    let name_value = name.ok_or_else(|| PyKeyError::new_err("name"))?;
    let args = tuple_of("args")?;
    py.get_type::<JobSpec>().call((name_value, entry, args, revision), Some(&kwargs))
}
