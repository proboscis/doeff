//! How a service's jobs are checked when they are written and turned into the rows the coordinator is sent. It used to be Hy in
//! doeff_cluster._shared.entry.service_build (`job` and `system-declaration`) with the rules they call in `job_rules`, `readiness_rules` and
//! `capabilities`; it lives here now, and those modules import it.
//!
//! What stays in Python is what needs Python objects: packing a Program (`encode-program`, its sha), the identity of the call, and the dataclasses
//! (`Job`, `System`). Python hands this module plain values: a job's fields as a dict, the Program's sha, the identity, and the JSON of the optional
//! fields. This module checks them and builds the row. Every refusal text is the one the Hy code gave (Python's `repr` and `str` are used on the values
//! the text quotes), so a sender reads the same reason.
//!
//! Two kinds of row are built: [`declaration_rows`] (a Program job, one row per job of a system) and [`binary_declaration_row`] (a binary job: the
//! executable's `ref`, `sha256` and `args`; nothing is filled in when one is missing).

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyFrozenSet, PyInt, PyList, PySet, PyString, PyTuple};

use crate::declaration::{as_text, binary_row_refusal, content_refusal, get, invalid, is_dict, repr_of};
use crate::wire;

/// The numbers of replicas a job can ask for (0 = withdrawn, 1 = running).
pub const REPLICAS_VALUES: [i64; 2] = [0, 1];

/// The forms a service's update can take.
pub const UPDATE_FORMS: [&str; 2] = ["recreate", "handoff"];

/// The fields a readiness can hold.
pub const READINESS_KEYS: [&str; 5] = ["windowSeconds", "handoffTimeoutSeconds", "retiredSeconds", "retiredLimit", "livenessSeconds"];

const IDLE_BUDGET_KEYS: [&str; 4] = ["cpuCores", "pssMB", "fromCpuCores", "fromPssMB"];

// ----- Python values ---------------------------------------------------------------------------------------------------------------------------------

fn py_str(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(obj.str()?.to_string())
}

/// An `int` that is not a `bool`.
pub(crate) fn is_int(obj: &Bound<'_, PyAny>) -> bool {
    obj.is_instance_of::<PyInt>() && !obj.is_instance_of::<PyBool>()
}

/// An `int` or a `float` that is not a `bool`.
fn is_real(obj: &Bound<'_, PyAny>) -> bool {
    (obj.is_instance_of::<PyInt>() || obj.is_instance_of::<PyFloat>()) && !obj.is_instance_of::<PyBool>()
}

fn is_finite(obj: &Bound<'_, PyAny>) -> PyResult<bool> {
    obj.py().import("math")?.call_method1("isfinite", (obj,))?.is_truthy()
}

fn text_repr(py: Python<'_>, text: &str) -> PyResult<String> {
    Ok(PyString::new(py, text).repr()?.to_string())
}

/// `str(list)` of a list of strings, the way Python's `"{}".format(list)` spells it.
fn list_str(py: Python<'_>, items: &[String]) -> PyResult<String> {
    py_str(PyList::new(py, items)?.as_any())
}

/// `dict.get(key)`: an absent key reads as `None` of Python.
pub(crate) fn dict_get<'py>(dict: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    dict.call_method1("get", (key,))
}

// ----- a job's memory and where it may run -----------------------------------------------------------------------------------------------------------

/// Why a job's memory (the peak it starts with and the value it settles at, in MiB) cannot be accepted (`None` when it can).
#[pyfunction]
pub fn memory_refusal(peak: &Bound<'_, PyAny>, settle: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let mut wrong = Vec::new();
    for (field, value) in [("peakMiB", peak), ("settleMiB", settle)] {
        if !(is_int(value) && value.ge(0)?) {
            wrong.push(field);
        }
    }
    if !wrong.is_empty() {
        return Ok(Some(format!("{} は 0 以上の整数(MiB)で必ず書く: peakMiB {}・settleMiB {}", wrong.join("・"), repr_of(peak)?, repr_of(settle)?)));
    }
    if settle.gt(peak)? {
        return Ok(Some(format!("settleMiB {} が peakMiB {} を越える — 落ち着いた値は起動の山以下", py_str(settle)?, py_str(peak)?)));
    }
    Ok(None)
}

/// Why the reason a job is tied to one worker cannot be accepted (`None` when it can): a text that is not blank, or nothing.
#[pyfunction]
pub fn single_host_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    if value.is_instance_of::<PyString>() && value.call_method0("strip")?.is_truthy()? {
        return Ok(None);
    }
    Ok(Some(format!("singleHost は 1 台に縛る訳の空でない文字列か null: {}", repr_of(value)?)))
}

fn core_count(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(is_real(value) && is_finite(value)? && value.ge(0)?)
}

fn megabytes(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(is_int(value) && value.ge(0)?)
}

/// Why a job's idle budget (the JSON object of a row: the ceilings it may use when idle and the idle values they came from) cannot be accepted
/// (`None` when it can, and when there is none).
#[pyfunction]
pub fn idle_budget_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    let whole = match value.cast::<PyDict>() {
        Ok(dict) => dict.len() == IDLE_BUDGET_KEYS.len() && IDLE_BUDGET_KEYS.iter().all(|key| dict.contains(key).unwrap_or(false)),
        Err(_) => false,
    };
    if !whole {
        return Ok(Some(format!("idleBudget は鍵 {} の object か null: {}", IDLE_BUDGET_KEYS.join("・"), repr_of(value)?)));
    }
    let item = |key: &str| -> PyResult<Bound<'_, PyAny>> { value.get_item(key) };
    let (cpu, pss, from_cpu, from_pss) = (item("cpuCores")?, item("pssMB")?, item("fromCpuCores")?, item("fromPssMB")?);
    if core_count(&cpu)? && core_count(&from_cpu)? && megabytes(&pss)? && megabytes(&from_pss)? {
        if from_cpu.gt(&cpu)? {
            return Ok(Some(format!("idleBudget の fromCpuCores {} が cpuCores {} を越える — 元の暇な時の値は上限以下", py_str(&from_cpu)?, py_str(&cpu)?)));
        }
        if from_pss.gt(&pss)? {
            return Ok(Some(format!("idleBudget の fromPssMB {} が pssMB {} を越える — 元の暇な時の値は上限以下", py_str(&from_pss)?, py_str(&pss)?)));
        }
        return Ok(None);
    }
    let mut wrong = Vec::new();
    for (field, v) in [("cpuCores", &cpu), ("fromCpuCores", &from_cpu)] {
        if !core_count(v)? {
            wrong.push(field);
        }
    }
    for (field, v) in [("pssMB", &pss), ("fromPssMB", &from_pss)] {
        if !megabytes(v)? {
            wrong.push(field);
        }
    }
    Ok(Some(format!("idleBudget の {} は 0 以上の数(cpu は core の数・pss は MB の整数): {}", wrong.join("・"), repr_of(value)?)))
}

// ----- readiness -------------------------------------------------------------------------------------------------------------------------------------

/// Whether `text` is spelled the way a JSON number is: an optional minus, an integer part with no leading zero, an optional fraction, an optional exponent.
fn is_json_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    let digits = |from: usize| bytes[from..].iter().take_while(|b| b.is_ascii_digit()).count();
    if bytes.get(at) == Some(&b'-') {
        at += 1;
    }
    match bytes.get(at) {
        Some(b'0') => at += 1,
        Some(b'1'..=b'9') => at += digits(at),
        _ => return false,
    }
    if bytes.get(at) == Some(&b'.') {
        let n = digits(at + 1);
        if n == 0 {
            return false;
        }
        at += 1 + n;
    }
    if matches!(bytes.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let n = digits(at);
        if n == 0 {
            return false;
        }
        at += n;
    }
    at == bytes.len()
}

/// The value of an environment variable read as a JSON number (an integer spelling is an `int`, a fraction or an exponent a `float`); `None` when it is not
/// spelled as one or is not finite.
#[pyfunction]
pub fn environ_number<'py>(text: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let py = text.py();
    let Ok(string) = text.extract::<String>() else {
        let name = text.get_type().name()?;
        return Err(PyTypeError::new_err(format!("expected string or bytes-like object, got '{name}'")));
    };
    if !is_json_number(&string) {
        return Ok(None);
    }
    let number = py.import("json")?.call_method1("loads", (string,))?;
    Ok(if is_finite(&number)? { Some(number) } else { None })
}

/// Why a readiness field written as the name of an environment variable cannot be read (`None` when it can): the name has to be in the job's environ and
/// its value has to be spelled as a JSON number. A readiness that is not a dict is refused by [`readiness_refusal`], not here.
#[pyfunction]
pub fn readiness_environ_refusal(readiness: &Bound<'_, PyAny>, environ: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = readiness.py();
    let Ok(readiness) = readiness.cast::<PyDict>() else { return Ok(None) };
    for (key, value) in readiness.iter() {
        if !value.is_instance_of::<PyString>() {
            continue;
        }
        if !environ.contains(&value)? {
            let held = py.import("builtins")?.call_method1("sorted", (environ,))?;
            return Ok(Some(format!("readiness の {} が名指す {} は job の :environ に無い(在るのは {})", py_str(&key)?, py_str(&value)?, py_str(&held)?)));
        }
        let given = environ.get_item(&value)?;
        if environ_number(&given)?.is_none() {
            return Ok(Some(format!("readiness の {} が名指す environ {} の値は JSON の数の綴り: {}", py_str(&key)?, py_str(&value)?, repr_of(&given)?)));
        }
    }
    Ok(None)
}

/// A readiness with the fields written as environment variable names replaced by the number the variable holds (what the coordinator is sent: the fields
/// are numbers). A readiness that is not a dict is returned as it is.
#[pyfunction]
pub fn readiness_from_environ<'py>(readiness: &Bound<'py, PyAny>, environ: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = readiness.py();
    let Ok(source) = readiness.cast::<PyDict>() else { return Ok(readiness.clone()) };
    let read = PyDict::new(py);
    for (key, value) in source.iter() {
        if value.is_instance_of::<PyString>() {
            read.set_item(&key, environ_number(&environ.get_item(&value)?)?)?;
        } else {
            read.set_item(&key, &value)?;
        }
    }
    Ok(read.into_any())
}

fn positive_number(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(is_real(value) && value.gt(0)?)
}

/// An `int` above 0 that is not a `bool`.
pub(crate) fn positive_integer(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(is_int(value) && value.gt(0)?)
}

/// Why a declaration's readiness (`None` or a dict) cannot be accepted given the service's update form (`None` when it can).
#[pyfunction]
pub fn readiness_refusal(readiness: &Bound<'_, PyAny>, update: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = readiness.py();
    if readiness.is_none() {
        return Ok(None);
    }
    let Ok(held) = readiness.cast::<PyDict>() else {
        return Ok(Some(format!("readiness は dict: {}", repr_of(readiness)?)));
    };
    if !positive_number(&dict_get(held.as_any(), "windowSeconds")?)? {
        return Ok(Some(format!("readiness は windowSeconds(正の数)を持つ dict: {}", repr_of(readiness)?)));
    }
    let mut unknown: Vec<String> = Vec::new();
    for key in held.keys().iter() {
        if !as_text(&key).is_some_and(|text| READINESS_KEYS.contains(&text.as_str())) {
            unknown.push(py_str(&key)?);
        }
    }
    if !unknown.is_empty() {
        unknown.sort();
        let writable: Vec<String> = READINESS_KEYS.iter().map(|k| (*k).to_string()).collect();
        return Ok(Some(format!("readiness の知らない欄: {}(書ける欄 = {})", list_str(py, &unknown)?, list_str(py, &writable)?)));
    }
    let handoff = update.eq("handoff")?;
    for (field, kind) in [("handoffTimeoutSeconds", 'n'), ("retiredSeconds", 'n'), ("retiredLimit", 'i'), ("livenessSeconds", 'n')] {
        if !held.contains(field)? {
            continue;
        }
        let value = held.get_item(field)?.ok_or_else(|| PyValueError::new_err("readiness field vanished"))?;
        let ok = if kind == 'n' { positive_number(&value)? } else { positive_integer(&value)? };
        if !ok {
            let what = if kind == 'n' { "は正の数" } else { "は正の整数" };
            return Ok(Some(format!("readiness の {field} {what}: {}", repr_of(&value)?)));
        }
        if !handoff {
            return Ok(Some(format!("{field} は update = handoff の Service だけが持つ(いまの update = {})", repr_of(update)?)));
        }
    }
    Ok(None)
}

// ----- capabilities ----------------------------------------------------------------------------------------------------------------------------------

/// Why one capability name cannot be accepted (`None` when it can): lower-case letters, digits, `.` and `-`, and not the old `key=value` label form.
#[pyfunction]
pub fn capability_refusal(py: Python<'_>, name: &str) -> PyResult<Option<String>> {
    if name.contains('=') {
        return Ok(Some(format!("能力の名 {} は label の形(鍵=値)— 置き場所ではなく要る能力の名を書く(ADR-DOE-CLUSTER-001 R4b)", text_repr(py, name)?)));
    }
    let mut bytes = name.bytes();
    let well_formed = matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9')) && bytes.all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'));
    if !well_formed {
        return Ok(Some(format!("能力の名 {} は小文字・数字・`.`・`-` だけで書く", text_repr(py, name)?)));
    }
    Ok(None)
}

/// A JSON list of capability names → the names as a sorted tuple with none twice. An old label object, anything that is not a list of names, or a name
/// that cannot be accepted is a `BodyInvalid` (`what` names the field in the reason).
#[pyfunction]
pub fn capabilities_of<'py>(value: &Bound<'py, PyAny>, what: &str) -> PyResult<Bound<'py, PyTuple>> {
    let py = value.py();
    if is_dict(value) {
        return Err(invalid(py, format!("{what} が label の object {} — 旧い requires / labels の形は受け付けない。能力の名の列で書く(ADR-DOE-CLUSTER-001 R4b)", repr_of(value)?)));
    }
    let listed = value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>() || value.is_instance_of::<PySet>() || value.is_instance_of::<PyFrozenSet>();
    if !listed {
        return Err(invalid(py, format!("{what} は能力の名の列: {}", repr_of(value)?)));
    }
    let mut names: Vec<String> = Vec::new();
    for name in value.try_iter()? {
        let name = name?;
        let Some(text) = name.cast::<PyString>().ok().and_then(|_| name.extract::<String>().ok()) else {
            return Err(invalid(py, format!("{what}: 能力の名は文字列: {}", repr_of(&name)?)));
        };
        if let Some(problem) = capability_refusal(py, &text)? {
            return Err(invalid(py, format!("{what}: {problem}")));
        }
        names.push(text);
    }
    names.sort();
    names.dedup();
    PyTuple::new(py, names)
}

// ----- a job written in a system ---------------------------------------------------------------------------------------------------------------------

fn refuse(message: String) -> PyErr {
    PyValueError::new_err(message)
}

/// What a checked job gives back: its capabilities (a sorted tuple), its `environ` as given (a dict) and the names filled in when it is declared.
type Checked<'py> = (Bound<'py, PyTuple>, Bound<'py, PyAny>, Bound<'py, PyFrozenSet>);

#[allow(clippy::too_many_arguments)]
fn check_job<'py>(
    py: Python<'py>,
    name: &str,
    replicas: &Bound<'py, PyAny>,
    update: &Bound<'py, PyAny>,
    peak_mib: &Bound<'py, PyAny>,
    settle_mib: &Bound<'py, PyAny>,
    single_host: &Bound<'py, PyAny>,
    idle_budget: &Bound<'py, PyAny>,
    cpu_share: &Bound<'py, PyAny>,
    cold_start: &Bound<'py, PyAny>,
    warm_floor: &Bound<'py, PyAny>,
    schedule_problem: &Bound<'py, PyAny>,
    needs: &Bound<'py, PyAny>,
    environ: &Bound<'py, PyAny>,
    filled: &Bound<'py, PyAny>,
    readiness: &Bound<'py, PyAny>,
) -> PyResult<Checked<'py>> {
    let in_values = REPLICAS_VALUES.iter().try_fold(false, |found, v| Ok::<_, PyErr>(found || replicas.eq(*v)?))?;
    if !in_values {
        return Err(refuse(format!("job {name} の :replicas は (0, 1) のどれか(0 = 取り下げ・1 = 動かす): {}", repr_of(replicas)?)));
    }
    let known_update = UPDATE_FORMS.iter().try_fold(false, |found, v| Ok::<_, PyErr>(found || update.eq(*v)?))?;
    if !known_update {
        return Err(refuse(format!("job {name} の :update は ('recreate', 'handoff') のどれか: {}", repr_of(update)?)));
    }
    let memory_problem = match memory_refusal(peak_mib, settle_mib)? {
        Some(problem) => Some(problem),
        None => single_host_refusal(single_host)?,
    };
    if let Some(problem) = memory_problem {
        return Err(refuse(format!("job {name} の :peak-mib・:settle-mib・:single-host: {problem}")));
    }
    if let Some(problem) = idle_budget_refusal(idle_budget)? {
        return Err(refuse(format!("job {name} の :idle-budget: {problem}")));
    }
    if !schedule_problem.is_none() {
        return Err(refuse(format!("job {name} の :schedule: {}", py_str(schedule_problem)?)));
    }
    if let Some(problem) = wire::cpu_share_refusal(cpu_share)? {
        return Err(refuse(format!("job {name} の :cpu-share: {problem}")));
    }
    let floor: Bound<'py, PyAny> = if warm_floor.is_truthy()? { py.import("builtins")?.getattr("list")?.call1((warm_floor,))? } else { py.None().into_bound(py) };
    if let Some(problem) = wire::warm_floor_refusal(&floor, Some(cold_start))? {
        return Err(refuse(format!("job {name} の :warm-floor: {problem}")));
    }
    let asked: Bound<'py, PyAny> = if needs.is_none() { PyList::empty(py).into_any() } else { needs.clone() };
    let caps = capabilities_of(&asked, &format!("job {name} の :needs"))?;
    if caps.is_empty() {
        return Err(refuse(format!("job {name} の :needs が空 — 要る能力の名を 1 つ以上書く(ADR-DOE-CLUSTER-001 R4b)")));
    }
    if !(environ.is_none() || is_dict(environ)) {
        return Err(PyTypeError::new_err(format!("job {name} の :environ は文字列の鍵と値の dict: {}", repr_of(environ)?)));
    }
    let environ_given: Bound<'py, PyAny> = if environ.is_none() { PyDict::new(py).into_any() } else { environ.clone() };
    let filled_given = if filled.is_none() { PyFrozenSet::empty(py)? } else { PyFrozenSet::new(py, filled.try_iter()?.collect::<PyResult<Vec<_>>>()?)? };
    let mut strangers: Vec<String> = Vec::new();
    let mut defaulted: Vec<String> = Vec::new();
    for filled_name in filled_given.iter() {
        if !environ_given.contains(&filled_name)? {
            strangers.push(py_str(&filled_name)?);
        } else if environ_given.get_item(&filled_name)?.is_truthy()? {
            defaulted.push(py_str(&filled_name)?);
        }
    }
    strangers.sort();
    defaulted.sort();
    if !strangers.is_empty() {
        return Err(refuse(format!("job {name} の宣言の時に埋める名 {} が :environ に無い", list_str(py, &strangers)?)));
    }
    if !defaulted.is_empty() {
        return Err(refuse(format!("job {name} の宣言の時に埋める名 {} が既定の値を持つ — 埋める名の既定は空", list_str(py, &defaulted)?)));
    }
    let problem = match readiness_environ_refusal(readiness, &environ_given)? {
        Some(problem) => Some(problem),
        None => readiness_refusal(&readiness_from_environ(readiness, &environ_given)?, update)?,
    };
    if let Some(problem) = problem {
        return Err(refuse(format!("job {name} の :readiness: {problem}")));
    }
    Ok((caps, environ_given, filled_given))
}

/// Check the fields of a job written in a system (`job`): every rule, in the order the Hy constructor ran them, then the capabilities (a sorted tuple), the
/// `environ` as given (a dict; empty when none was given) and the names filled in when the job is declared come back. A refusal is a `ValueError` naming
/// the job and the field; a name list that is not one is a `BodyInvalid`. `schedule_problem` is the reason the job's schedule was refused, `None` when it
/// was not (the schedule's cron rule is still read where it is shared with the next-fire search).
#[pyfunction]
#[pyo3(signature = (name, replicas, update, peak_mib, settle_mib, single_host, idle_budget, cpu_share, cold_start, warm_floor, schedule_problem, needs, environ, filled, readiness))]
#[allow(clippy::too_many_arguments)]
pub fn job_check<'py>(
    name: &str,
    replicas: &Bound<'py, PyAny>,
    update: &Bound<'py, PyAny>,
    peak_mib: &Bound<'py, PyAny>,
    settle_mib: &Bound<'py, PyAny>,
    single_host: &Bound<'py, PyAny>,
    idle_budget: &Bound<'py, PyAny>,
    cpu_share: &Bound<'py, PyAny>,
    cold_start: &Bound<'py, PyAny>,
    warm_floor: &Bound<'py, PyAny>,
    schedule_problem: &Bound<'py, PyAny>,
    needs: &Bound<'py, PyAny>,
    environ: &Bound<'py, PyAny>,
    filled: &Bound<'py, PyAny>,
    readiness: &Bound<'py, PyAny>,
) -> PyResult<Checked<'py>> {
    check_job(
        replicas.py(),
        name,
        replicas,
        update,
        peak_mib,
        settle_mib,
        single_host,
        idle_budget,
        cpu_share,
        cold_start,
        warm_floor,
        schedule_problem,
        needs,
        environ,
        filled,
        readiness,
    )
}

// ----- the rows --------------------------------------------------------------------------------------------------------------------------------------

fn required<'py>(job: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    job.get_item(key).map_err(|_| PyValueError::new_err(format!("a job's fields lack {key}")))
}

fn optional<'py>(job: &Bound<'py, PyAny>, key: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    get(job, key)
}

/// A job's environment with the override a system declares for it laid over (the override wins).
fn environ_with_overlay<'py>(py: Python<'py>, own: &Bound<'py, PyAny>, overlay: &Bound<'py, PyAny>, name: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let merged = PyDict::new(py);
    merged.update(own.cast::<PyDict>()?.as_mapping())?;
    let laid = dict_get(overlay, &py_str(name)?)?;
    if !laid.is_none() {
        merged.update(laid.cast::<PyDict>()?.as_mapping())?;
    }
    Ok(merged)
}

/// The rows of a system's jobs: what the coordinator is sent for each (`system-declaration`). Each job is a dict of what Python knows: `name`, `needs`,
/// `replicas`, `readiness`, `update`, `environ`, `peakMiB`, `settleMiB`, `singleHost`, `idleBudget` and `schedule` (the JSON of the budget and of the
/// schedule, or `None`), `cpuShare`, `coldStart`, `warmFloor`, and the packed Program's `program` (its sha), `identity` and `describe`. `contents` maps a job's
/// name to the key of what its process reads; `runtime_env` is the JSON of the declared runtime environment and `declared_vars` the names it sets. A job
/// whose environ and the runtime environment set the same name, a content key for a job the system does not have, and a readiness that cannot be read are
/// a `ValueError` naming the job.
#[pyfunction]
#[pyo3(signature = (system_name, jobs, revision, versions, overlay, contents, runtime_env, declared_vars))]
#[allow(clippy::too_many_arguments)]
pub fn declaration_rows<'py>(
    system_name: &str,
    jobs: &Bound<'py, PyAny>,
    revision: &Bound<'py, PyAny>,
    versions: &Bound<'py, PyAny>,
    overlay: &Bound<'py, PyAny>,
    contents: &Bound<'py, PyAny>,
    runtime_env: &Bound<'py, PyAny>,
    declared_vars: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let py = jobs.py();
    let mut job_names: Vec<Bound<'py, PyAny>> = Vec::new();
    for job in jobs.try_iter()? {
        job_names.push(required(&job?, "name")?);
    }
    let mut strangers: Vec<String> = Vec::new();
    for key in contents.try_iter()? {
        let key = key?;
        let mut known = false;
        for job_name in &job_names {
            if job_name.eq(&key)? {
                known = true;
            }
        }
        if !known {
            strangers.push(py_str(&key)?);
        }
    }
    if !strangers.is_empty() {
        strangers.sort();
        return Err(refuse(format!("contents の job {} は系 {system_name} に無い", list_str(py, &strangers)?)));
    }
    for entry in contents.call_method0("items")?.try_iter()? {
        let entry = entry?;
        let (job_name, key) = (entry.get_item(0)?, entry.get_item(1)?);
        if let Some(problem) = content_refusal(&key)? {
            return Err(refuse(format!("job {} の {problem}", py_str(&job_name)?)));
        }
    }
    let rows = PyList::empty(py);
    for job in jobs.try_iter()? {
        let job = job?;
        let name = required(&job, "name")?;
        let name_text = py_str(&name)?;
        let own = required(&job, "environ")?;
        let mut clash: Vec<String> = Vec::new();
        for var in own.try_iter()? {
            let var = var?;
            if declared_vars.contains(&var)? {
                clash.push(py_str(&var)?);
            }
        }
        if !clash.is_empty() {
            clash.sort();
            return Err(refuse(format!("job {name_text} の :environ {} は実行環境の env-vars と同じ名 — 子の環境変数はどちらか 1 つで宣言する", list_str(py, &clash)?)));
        }
        let job_environ = environ_with_overlay(py, &own, overlay, &name)?;
        let readiness = required(&job, "readiness")?;
        let update = required(&job, "update")?;
        let problem = match readiness_environ_refusal(&readiness, job_environ.as_any())? {
            Some(problem) => Some(problem),
            None => readiness_refusal(&readiness_from_environ(&readiness, job_environ.as_any())?, &update)?,
        };
        if let Some(problem) = problem {
            return Err(refuse(format!("job {name_text} の :readiness(environ の上書きを重ねた後): {problem}")));
        }
        let needs = py.import("builtins")?.call_method1("sorted", (required(&job, "needs")?,))?;
        let run = PyDict::new(py);
        run.set_item("kind", "service")?;
        run.set_item("program", required(&job, "program")?)?;
        run.set_item("identity", required(&job, "identity")?)?;
        run.set_item("versions", versions)?;
        run.set_item("describe", required(&job, "describe")?)?;
        let row = PyDict::new(py);
        row.set_item("name", &name)?;
        row.set_item("revision", revision)?;
        row.set_item("needs", needs)?;
        row.set_item("replicas", required(&job, "replicas")?)?;
        row.set_item("run", run)?;
        row.set_item("environ", &job_environ)?;
        row.set_item("peakMiB", required(&job, "peakMiB")?)?;
        row.set_item("settleMiB", required(&job, "settleMiB")?)?;
        if let Some(host) = optional(&job, "singleHost")? {
            row.set_item("singleHost", host)?;
        }
        if let Some(budget) = optional(&job, "idleBudget")? {
            row.set_item("idleBudget", budget)?;
        }
        if let Some(share) = optional(&job, "cpuShare")? {
            row.set_item("cpuShare", share)?;
        }
        if required(&job, "coldStart")?.is_truthy()? {
            row.set_item("coldStart", true)?;
        }
        let floor = required(&job, "warmFloor")?;
        if floor.is_truthy()? {
            row.set_item("warmFloor", py.import("builtins")?.getattr("list")?.call1((floor,))?)?;
        }
        if let Some(schedule) = optional(&job, "schedule")? {
            row.set_item("schedule", schedule)?;
        }
        if readiness.is_truthy()? {
            let read = readiness_from_environ(&readiness, job_environ.as_any())?;
            if is_dict(&read) {
                row.set_item("readiness", read)?;
            }
        }
        if !update.eq("recreate")? {
            row.set_item("update", &update)?;
        }
        if contents.contains(&name)? {
            row.set_item("content", contents.get_item(&name)?)?;
        }
        if !runtime_env.is_none() {
            row.set_item("runtimeEnv", runtime_env)?;
        }
        rows.append(row)?;
    }
    Ok(rows)
}

/// The row of a binary job: the executable (`ref` to fetch, its `sha256`) and the `args` it is started with. Nothing is filled in: a missing or ill-formed
/// `ref`, `sha256` or `args` is a `ValueError` saying which, and the row that is built has to be one the coordinator's reading accepts
/// ([`binary_row_refusal`]) — the content key is the executable's sha256 and the job needs `binary-job`, which the caller writes in `needs`.
#[pyfunction]
#[pyo3(signature = (name, revision, needs, replicas, reference, sha256, args, environ, peak_mib, settle_mib, single_host=None, update=None, readiness=None, cpu_share=None, cold_start=false, warm_floor=None))]
#[allow(clippy::too_many_arguments)]
pub fn binary_declaration_row<'py>(
    name: &str,
    revision: &Bound<'py, PyAny>,
    needs: &Bound<'py, PyAny>,
    replicas: &Bound<'py, PyAny>,
    reference: &Bound<'py, PyAny>,
    sha256: &Bound<'py, PyAny>,
    args: &Bound<'py, PyAny>,
    environ: &Bound<'py, PyAny>,
    peak_mib: &Bound<'py, PyAny>,
    settle_mib: &Bound<'py, PyAny>,
    single_host: Option<&Bound<'py, PyAny>>,
    update: Option<&Bound<'py, PyAny>>,
    readiness: Option<&Bound<'py, PyAny>>,
    cpu_share: Option<&Bound<'py, PyAny>>,
    cold_start: bool,
    warm_floor: Option<&Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyDict>> {
    let py = revision.py();
    let none = py.None().into_bound(py);
    for (field, value, what) in [("ref", reference, "取り寄せる先の参照"), ("sha256", sha256, "実行 file の sha256"), ("args", args, "binary へ渡す argv の列(引数が無ければ空の列を書く)")] {
        if value.is_none() {
            return Err(refuse(format!("binary の job {name} の {field}({what})が無い — 既定の値では埋めない")));
        }
    }
    let recreate = PyString::new(py, "recreate").into_any();
    let update = update.filter(|u| !u.is_none()).unwrap_or(&recreate);
    let readiness = readiness.unwrap_or(&none);
    let cold = PyBool::new(py, cold_start).to_owned().into_any();
    let (caps, environ_given, _) = check_job(
        py,
        name,
        replicas,
        update,
        peak_mib,
        settle_mib,
        single_host.unwrap_or(&none),
        &none,
        cpu_share.unwrap_or(&none),
        &cold,
        warm_floor.unwrap_or(&none),
        &none,
        needs,
        environ,
        &none,
        readiness,
    )?;
    let binary = PyDict::new(py);
    binary.set_item("source", "oci")?;
    binary.set_item("ref", reference)?;
    binary.set_item("sha256", sha256)?;
    let run = PyDict::new(py);
    run.set_item("kind", "binary")?;
    run.set_item("binary", binary)?;
    run.set_item("args", args)?;
    let row = PyDict::new(py);
    row.set_item("name", name)?;
    row.set_item("revision", revision)?;
    row.set_item("needs", caps.to_list())?;
    row.set_item("replicas", replicas)?;
    row.set_item("run", &run)?;
    row.set_item("environ", &environ_given)?;
    row.set_item("peakMiB", peak_mib)?;
    row.set_item("settleMiB", settle_mib)?;
    if let Some(host) = single_host.filter(|h| !h.is_none()) {
        row.set_item("singleHost", host)?;
    }
    if let Some(share) = cpu_share.filter(|s| !s.is_none()) {
        row.set_item("cpuShare", share)?;
    }
    if cold_start {
        row.set_item("coldStart", true)?;
    }
    if let Some(floor) = warm_floor.filter(|w| w.is_truthy().unwrap_or(false)) {
        row.set_item("warmFloor", py.import("builtins")?.getattr("list")?.call1((floor,))?)?;
    }
    if readiness.is_truthy()? {
        let read = readiness_from_environ(readiness, &environ_given)?;
        if is_dict(&read) {
            row.set_item("readiness", read)?;
        }
    }
    if !update.eq("recreate")? {
        row.set_item("update", update)?;
    }
    if let Some(text) = as_text(sha256) {
        row.set_item("content", format!("sha256:{text}"))?;
    }
    if let Some(problem) = binary_row_refusal(row.as_any(), run.as_any())? {
        return Err(refuse(format!("binary の job {name}: {problem}")));
    }
    Ok(row)
}
