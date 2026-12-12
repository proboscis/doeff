//! The reading of a job's declaration row (the JSON the coordinator is sent, and the rows it persists) into a [`JobSpec`](crate::job_spec::JobSpec), with
//! the reasons a row is refused. It used to be Hy in doeff_cluster._coordinator.core.cluster_policy (`spec-of-declaration` and the refusals it calls); it
//! lives here now, and that module imports it.
//!
//! A row is a Python mapping read as JSON (`dict`, `list`, `str`, `int`, `float`, `bool`, `None`). The functions take the Python objects as they come, so
//! the refusal texts quote them with Python's `repr`, exactly as the Hy ones did. A row the coordinator cannot accept is a `BodyInvalid` (a `ValueError`
//! the receiving side turns into a 400); Hy hands the class over once with [`set_body_invalid`].
//!
//! Two kinds of job are declared: a Program job (`run.kind` = `service`: a packed Program the worker runs through the service entry) and a binary job
//! (`run.kind` = `binary`: a Rust executable the worker fetches by its sha256 and starts directly, with no Python under it).

use std::sync::Mutex;

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList, PyString, PyTuple};
use pyo3::IntoPyObjectExt;
use sha2::{Digest, Sha256};

use crate::fingerprint::LEGACY_ENTRY_PLACE;
use crate::job_spec::{BinarySpec, JobSpec};
use crate::pyjson::{self, Jv};

/// The name a binary job carries in `entry`: it is not a module, so no place spells it.
pub const BINARY_ENTRY: &str = "binary";

/// The capability a worker declares when it can start a binary job; a binary row has to need it.
pub const BINARY_CAPABILITY: &str = "binary-job";

/// The keys of a row's `run` the declarations of before 2026-09-27 had.
const OLD_RUN_KEYS: [&str; 3] = ["factory", "env", "config"];

/// The keys of the retired image-following rows.
const IMAGE_FOLLOW_KEYS: [&str; 3] = ["baseFrom", "base", "overlay"];

const RESERVED_ENV_PREFIXES: [&str; 5] = ["PYTHON", "HY_", "UV_", "LD_", "DOEFF_"];
const RESERVED_ENV_NAMES: [&str; 3] = ["PATH", "HOME", "VIRTUAL_ENV"];
const SECRET_ENV_SUFFIXES: [&str; 4] = ["_TOKEN", "_KEY", "_SECRET", "_PASSWORD"];
const PATH_ENV_SUFFIXES: [&str; 3] = ["_FILE", "_DIR", "_PATH"];

/// The class a refused row raises. Hy defines it (`_shared.intent.protocol.BodyInvalid`), so it is handed over once.
static BODY_INVALID: Mutex<Option<Py<PyAny>>> = Mutex::new(None);

/// Hand over the exception class a refused row raises (a `ValueError` subclass that takes the message).
#[pyfunction]
pub fn set_body_invalid(class: Bound<'_, PyAny>) {
    *BODY_INVALID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(class.unbind());
}

pub(crate) fn invalid(py: Python<'_>, message: String) -> PyErr {
    let class = BODY_INVALID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).as_ref().map(|c| c.clone_ref(py));
    match class {
        Some(class) => match class.bind(py).call1((message,)) {
            Ok(instance) => PyErr::from_value(instance),
            Err(error) => error,
        },
        None => PyRuntimeError::new_err(format!("the BodyInvalid class is not set (import doeff_cluster._shared.intent.protocol first): {message}")),
    }
}

// ----- reading a row -------------------------------------------------------------------------------------------------------------------------------

pub(crate) fn repr_of(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(obj.repr()?.to_string())
}

/// `row.get(key)`; an absent key and a `null` value both read as `None`.
pub(crate) fn get<'py>(row: &Bound<'py, PyAny>, key: &str) -> PyResult<Option<Bound<'py, PyAny>>> {
    let value = row.call_method1("get", (key,))?;
    Ok(if value.is_none() { None } else { Some(value) })
}

pub(crate) fn is_dict(obj: &Bound<'_, PyAny>) -> bool {
    obj.is_instance_of::<PyDict>()
}

pub(crate) fn is_list(obj: &Bound<'_, PyAny>) -> bool {
    obj.is_instance_of::<PyList>()
}

pub(crate) fn as_text(obj: &Bound<'_, PyAny>) -> Option<String> {
    if obj.is_instance_of::<PyString>() {
        obj.extract::<String>().ok()
    } else {
        None
    }
}

/// A non-empty string.
pub(crate) fn as_name(obj: &Option<Bound<'_, PyAny>>) -> Option<String> {
    obj.as_ref().and_then(as_text).filter(|text| !text.is_empty())
}

pub(crate) fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn text_of(value: &Option<Bound<'_, PyAny>>) -> PyResult<String> {
    match value {
        Some(value) => repr_of(value),
        None => Ok("None".to_string()),
    }
}

// ----- small rules the declaration reading shares with other readers ---------------------------------------------------------------------------------

/// A JSON value that is an object of strings to strings (the shape of `run.versions` and of the versions a worker reports).
#[pyfunction]
pub fn is_text_map(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    let Ok(dict) = value.cast::<PyDict>() else { return Ok(false) };
    Ok(dict.iter().all(|(k, v)| k.is_instance_of::<PyString>() && v.is_instance_of::<PyString>()))
}

/// A mapping of names to values → the tuple of `(name, value)` pairs in name order (the form `JobSpec.environ` and `JobSpec.versions` take), so the
/// comparison and the fingerprint read one order.
#[pyfunction]
pub fn environ_pairs<'py>(environ: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyTuple>> {
    let py = environ.py();
    let names = py.import("builtins")?.call_method1("sorted", (environ,))?;
    let mut rows = Vec::new();
    for name in names.try_iter()? {
        let name = name?;
        let value = environ.get_item(&name)?;
        rows.push(PyTuple::new(py, [name, value])?);
    }
    PyTuple::new(py, rows)
}

/// Why a content key cannot be accepted (`None` when it can): absent, or 1 to 128 of ASCII letters, digits and `. _ : -`.
#[pyfunction]
pub fn content_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    if let Some(text) = as_text(value) {
        let ok = (1..=128).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
        if ok {
            return Ok(None);
        }
    }
    Ok(Some(format!("content は中身の鍵(英数字と . _ : - の 1〜128 字)か null: {}", repr_of(value)?)))
}

/// The most the readiness lets a retired process live, in ms (`None` when it is not written).
#[pyfunction]
pub fn retired_lifetime_ms<'py>(readiness: Option<&Bound<'py, PyAny>>) -> PyResult<Option<Bound<'py, PyAny>>> {
    let Some(readiness) = readiness.filter(|r| !r.is_none()) else { return Ok(None) };
    let Some(seconds) = get(readiness, "retiredSeconds")? else { return Ok(None) };
    let py = seconds.py();
    let millis = 1000i64.into_pyobject(py)?.into_any().mul(&seconds)?;
    Ok(Some(py.import("builtins")?.getattr("int")?.call1((millis,))?))
}

/// How many retired processes the readiness lets stay at once (`None` when it is not written).
#[pyfunction]
pub fn retired_limit_of<'py>(readiness: Option<&Bound<'py, PyAny>>) -> PyResult<Option<Bound<'py, PyAny>>> {
    match readiness.filter(|r| !r.is_none()) {
        None => Ok(None),
        Some(readiness) => get(readiness, "retiredLimit"),
    }
}

// ----- environment variables ----------------------------------------------------------------------------------------------------------------------

fn is_env_var_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'A'..=b'Z')) && bytes.all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

/// Why a name cannot be a child environment variable: `(kind, detail)` (`None` when it can). The kinds are the spellings of
/// doeff_cluster._shared.intent.runtime_env_model.InvalidKind.
#[pyfunction]
pub fn env_var_name_problem(name: &Bound<'_, PyAny>) -> PyResult<Option<(&'static str, String)>> {
    let Some(text) = as_text(name).filter(|t| is_env_var_name(t)) else {
        return Ok(Some(("invalid-name", format!("環境変数の名は英大文字・数字・_: {}", repr_of(name)?))));
    };
    if RESERVED_ENV_NAMES.contains(&text.as_str()) || RESERVED_ENV_PREFIXES.iter().any(|p| text.starts_with(p)) {
        return Ok(Some(("reserved-env-var", format!("worker が組む環境変数は宣言で置けない: {text}"))));
    }
    if SECRET_ENV_SUFFIXES.iter().any(|s| text.ends_with(s)) && !PATH_ENV_SUFFIXES.iter().any(|s| text.ends_with(s)) {
        return Ok(Some((
            "secret-env-var",
            format!("秘密の中身を名指す環境変数は置けない(宣言と task は coordinator の状態に残る — 秘密は file の path の名 {} で運ぶ): {text}", PATH_ENV_SUFFIXES.join("・")),
        )));
    }
    Ok(None)
}

/// Why a child's environment (a mapping of names to strings) cannot be accepted (`None` when it can).
#[pyfunction]
pub fn child_environ_refusal(environ: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let Ok(dict) = environ.cast::<PyDict>() else {
        return Ok(Some(format!("environ は環境変数の名 → 文字列の dict: {}", repr_of(environ)?)));
    };
    for (name, value) in dict.iter() {
        if !value.is_instance_of::<PyString>() {
            return Ok(Some(format!("environ の {} の値は文字列: {}", name.str()?, repr_of(&value)?)));
        }
        if let Some((kind, detail)) = env_var_name_problem(&name)? {
            return Ok(Some(format!("environ の {}: {kind}: {detail}", name.str()?)));
        }
    }
    Ok(None)
}

/// Why a row's or a task's environ cannot be accepted (`None` when it can): the child-environment rule, and no name the runtime env's `envVars` also set
/// (`declared` is that list of names).
#[pyfunction]
pub fn environ_refusal(environ: &Bound<'_, PyAny>, declared: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if let Some(problem) = child_environ_refusal(environ)? {
        return Ok(Some(problem));
    }
    let py = environ.py();
    let mut clash: Vec<String> = Vec::new();
    for name in environ.try_iter()? {
        let name = name?;
        if declared.contains(&name)? {
            clash.push(name.extract::<String>()?);
        }
    }
    if clash.is_empty() {
        return Ok(None);
    }
    clash.sort();
    let listed = PyList::new(py, &clash)?;
    Ok(Some(format!("environ の {} は実行環境の env-vars と同じ名 — どちらか 1 つで宣言する", repr_of(listed.as_any())?)))
}

/// The environ rule of a task body (`POST /tasks`, `PUT /detached`): the same rule a service row follows, against the names `runtime.envVars` sets.
#[pyfunction]
pub fn task_environ_refusal(environ: &Bound<'_, PyAny>, runtime: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = environ.py();
    let empty = PyDict::new(py);
    let environ = if environ.is_none() { empty.as_any() } else { environ };
    if !is_dict(environ) {
        return Ok(Some(format!("environ は環境変数の名 → 文字列の object: {}", repr_of(environ)?)));
    }
    let mut declared = Vec::new();
    if is_dict(runtime) {
        let vars = runtime.call_method1("get", ("envVars", PyList::empty(py)))?;
        for var in vars.try_iter()? {
            let var = var?;
            if is_dict(&var) {
                declared.push(var.call_method1("get", ("name",))?);
            }
        }
    }
    environ_refusal(environ, PyList::new(py, declared)?.as_any())
}

// ----- the rows ---------------------------------------------------------------------------------------------------------------------------------------

/// The reason a row without a `run` is refused: the job a worker would start from a raw entry and arguments is not accepted any more.
#[pyfunction]
pub fn raw_entry_refusal(item: &Bound<'_, PyAny>) -> PyResult<String> {
    Ok(format!(
        "生の entry の job(entry {}・args {}・run が無い)は受け付けない — job は Program の値 1 つで宣言する(defsystem と declare・ADR-DOE-CLUSTER-001 R1)",
        text_of(&get(item, "entry")?)?,
        text_of(&get(item, "args")?)?
    ))
}

/// The runtime env of a row as the normalized JSON text jobs are compared by (`None` when the row has none).
#[pyfunction]
pub fn declared_runtime_env(item: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let Some(value) = get(item, "runtimeEnv")? else { return Ok(None) };
    Ok(Some(pyjson::dumps(&pyjson::from_py(&value)?, true, true)))
}

/// A Program job's identity: the first 16 hex digits of the sha256 of the compact JSON of `run.identity` and `run.versions`.
#[pyfunction]
pub fn identity_hash(run: &Bound<'_, PyAny>) -> PyResult<String> {
    let py = run.py();
    let identity = run.get_item("identity")?;
    let versions = match get(run, "versions")? {
        Some(versions) => versions,
        None if run.contains("versions")? => py.None().into_bound(py),
        None => PyDict::new(py).into_any(),
    };
    let material = Jv::Dict(vec![("identity".to_string(), pyjson::from_py(&identity)?), ("versions".to_string(), pyjson::from_py(&versions)?)]);
    let digest = Sha256::digest(pyjson::dumps(&material, true, false).as_bytes());
    Ok(digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect())
}

/// What the two kinds of row refuse in common: the forms of before the Program value, and the image-following keys.
fn old_form_refusal(item: &Bound<'_, PyAny>, run: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let mut old = Vec::new();
    for key in OLD_RUN_KEYS {
        if run.contains(key)? {
            old.push(key);
        }
    }
    if !old.is_empty() {
        return Ok(Some(format!("旧い宣言の形(run の {})は受け付けない — Program の値 1 つで宣言し直す(ADR-DOE-CLUSTER-001 R1・R3b)", old.join("・"))));
    }
    if get(item, "requires")?.is_some() {
        return Ok(Some("旧い宣言の形(requires)は受け付けない — 要る能力 needs で宣言し直す(R4b)".to_string()));
    }
    let mut follows = Vec::new();
    for key in IMAGE_FOLLOW_KEYS {
        if get(item, key)?.is_some() {
            follows.push(key);
        }
    }
    if !follows.is_empty() {
        return Ok(Some(format!(
            "Program の job は {} を持たない(image の版を追う形 — 詰めた commit と別の commit で解くことになる)",
            follows.join("・")
        )));
    }
    Ok(None)
}

/// The names the row's runtime env sets in `envVars` (what `environ` must not repeat).
fn declared_env_names<'py>(item: &Bound<'py, PyAny>) -> PyResult<Vec<Bound<'py, PyAny>>> {
    let mut names = Vec::new();
    if let Some(runtime) = get(item, "runtimeEnv")?.filter(is_dict) {
        if let Some(vars) = get(&runtime, "envVars")?.filter(is_list) {
            for var in vars.try_iter()? {
                let var = var?;
                if is_dict(&var) {
                    names.push(var.get_item("name")?);
                }
            }
        }
    }
    Ok(names)
}

/// Why a Program job's row cannot be accepted (`None` when it can). `run` is the row's `run`, which the caller has read as a JSON object.
#[pyfunction]
pub fn program_row_refusal(item: &Bound<'_, PyAny>, run: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = item.py();
    let empty = PyDict::new(py);
    let environ = if item.contains("environ")? { item.get_item("environ")? } else { empty.as_any().clone() };
    let declared = declared_env_names(item)?;
    let program = get(run, "program")?;
    let identity = get(run, "identity")?;
    let versions = if run.contains("versions")? { run.get_item("versions")? } else { empty.as_any().clone() };
    if let Some(problem) = old_form_refusal(item, run)? {
        return Ok(Some(problem));
    }
    let program_ok = program.as_ref().and_then(as_text).is_some_and(|text: String| is_sha256_hex(text.as_str()));
    if !program_ok {
        return Ok(Some(format!("run.program は詰めた Program の置き場のキー(64 桁の sha256): {}", text_of(&program)?)));
    }
    let identity_ok = identity.as_ref().is_some_and(|i| is_dict(i) && get(i, "function").ok().flatten().and_then(|f| as_text(&f)).is_some());
    if !identity_ok {
        return Ok(Some("run.identity(呼んだ関数の参照と引数)が無い".to_string()));
    }
    if !is_text_map(&versions)? {
        return Ok(Some(format!("run.versions は部品の名 → 版の文字列の object: {}", repr_of(&versions)?)));
    }
    if !is_dict(&environ) {
        return Ok(Some(format!("environ は文字列の鍵と値の object: {}", repr_of(&environ)?)));
    }
    let content = get(item, "content")?.unwrap_or_else(|| py.None().into_bound(py));
    if let Some(problem) = content_refusal(&content)? {
        return Ok(Some(problem));
    }
    environ_refusal(&environ, PyList::new(py, declared)?.as_any())
}

/// Why a binary job's row cannot be accepted (`None` when it can): the executable (`run.binary` — source, ref, sha256) and its argv (`run.args`) have to be
/// written whole, nothing of a Program job (a runtime env, a packed Program) sits beside them, the content key is the executable's sha256, and the row
/// needs the capability a worker declares when it can start one.
#[pyfunction]
pub fn binary_row_refusal(item: &Bound<'_, PyAny>, run: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let py = item.py();
    if let Some(problem) = old_form_refusal(item, run)? {
        return Ok(Some(problem));
    }
    if get(item, "runtimeEnv")?.is_some() {
        return Ok(Some("binary の job は runtimeEnv を持たない(宣言した実行 file 1 つだけで起こす — 実行環境は置かない)".to_string()));
    }
    if get(run, "program")?.is_some() {
        return Ok(Some("binary の job は run.program を持たない(Program の job と並べない)".to_string()));
    }
    let Some(binary) = get(run, "binary")? else {
        return Ok(Some("run.binary(source・ref・sha256)が無い".to_string()));
    };
    if !is_dict(&binary) {
        return Ok(Some(format!("run.binary は JSON の object: {}", repr_of(&binary)?)));
    }
    for (field, what) in [("source", "取り寄せ元の種類(oci)"), ("ref", "取り寄せる先の参照"), ("sha256", "実行 file の sha256")] {
        if get(&binary, field)?.is_none() {
            return Ok(Some(format!("run.binary.{field}({what})が無い")));
        }
    }
    let source = get(&binary, "source")?;
    if as_text(source.as_ref().unwrap_or(&py.None().into_bound(py))).as_deref() != Some("oci") {
        return Ok(Some(format!("run.binary.source は oci だけ受ける: {}", text_of(&source)?)));
    }
    let reference = get(&binary, "ref")?;
    if as_name(&reference).is_none() {
        return Ok(Some(format!("run.binary.ref は空でない文字列: {}", text_of(&reference)?)));
    }
    let sha256 = get(&binary, "sha256")?;
    let Some(sha) = sha256.as_ref().and_then(as_text).filter(|t| is_sha256_hex(t)) else {
        return Ok(Some(format!("run.binary.sha256 は実行 file の sha256(64 桁の 16 進): {}", text_of(&sha256)?)));
    };
    if let Some(args) = get(run, "args")? {
        let strings = is_list(&args) && args.try_iter()?.all(|a| a.is_ok_and(|a| a.is_instance_of::<PyString>()));
        if !strings {
            return Ok(Some(format!("run.args は文字列の列(binary へ渡す argv): {}", repr_of(&args)?)));
        }
    }
    let content = get(item, "content")?;
    if as_text(content.as_ref().unwrap_or(&py.None().into_bound(py))).as_deref() != Some(format!("sha256:{sha}").as_str()) {
        return Ok(Some(format!("binary の job の content は sha256:<run.binary.sha256>(実行 file の中身の鍵): {}", text_of(&content)?)));
    }
    let needs_it = match get(item, "needs")? {
        Some(needs) if is_list(&needs) => needs.contains(BINARY_CAPABILITY)?,
        _ => false,
    };
    if !needs_it {
        return Ok(Some(format!("binary の job は needs に {BINARY_CAPABILITY} を書く(その能力を名乗る worker にだけ置く)")));
    }
    let empty = PyDict::new(py);
    let environ = if item.contains("environ")? { item.get_item("environ")? } else { empty.as_any().clone() };
    if !is_dict(&environ) {
        return Ok(Some(format!("environ は文字列の鍵と値の object: {}", repr_of(&environ)?)));
    }
    environ_refusal(&environ, PyList::empty(py).as_any())
}

/// A text-or-null field of a row; another type is a refused row.
#[pyfunction]
pub fn optional_text_field(value: &Bound<'_, PyAny>, field: &str) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    match as_text(value) {
        Some(text) => Ok(Some(text)),
        None => Err(invalid(value.py(), format!("{field} は文字列か null: {}", repr_of(value)?))),
    }
}

/// A declaration row → the spec of the job a worker starts. A Program job (`run.kind` = `service`) starts the service entry with the Program's identity;
/// a binary job (`run.kind` = `binary`) starts the executable `run.binary` names with `run.args`. A row without a `run` (the raw entry and arguments) and
/// a kind it does not know are refused, with the reason in a `BodyInvalid`.
#[pyfunction]
pub fn spec_of_declaration<'py>(item: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = item.py();
    let run = get(item, "run")?;
    if !item.contains("revision")? {
        return Err(invalid(py, "本文に revision が無い".to_string()));
    }
    let revision = item.get_item("revision")?;
    let runtime = declared_runtime_env(item)?;
    let name = get(item, "name")?;
    if as_name(&name).is_none() {
        return Err(invalid(py, format!("Service の名前は空でない文字列: {}", text_of(&name)?)));
    }
    let Some(run) = run else { return Err(invalid(py, raw_entry_refusal(item)?)) };
    if !is_dict(&run) {
        return Err(invalid(py, format!("run は JSON の object: {}", repr_of(&run)?)));
    }
    if !matches!(as_text(&revision), Some(text) if !text.is_empty()) {
        return Err(invalid(py, format!("revision は空でない文字列: {}", repr_of(&revision)?)));
    }
    let kind = get(&run, "kind")?;
    let kind_text = kind.as_ref().and_then(as_text);
    let (refusal, binary) = match kind_text.as_deref() {
        Some("service") => (program_row_refusal(item, &run)?, false),
        Some("binary") => (binary_row_refusal(item, &run)?, true),
        _ => return Err(invalid(py, format!("知らない run.kind: {}", text_of(&kind)?))),
    };
    if let Some(refusal) = refusal {
        return Err(invalid(py, refusal));
    }
    let name = as_name(&name).unwrap_or_default();
    let readiness = get(item, "readiness")?;
    let held = readiness.as_ref().filter(|r| is_dict(r));
    let handoff = get(item, "update")?.is_some_and(|u| as_text(&u).as_deref() == Some("handoff"));
    let kwargs = PyDict::new(py);
    kwargs.set_item("handoff", handoff)?;
    kwargs.set_item("retired_ms", if handoff { retired_lifetime_ms(held)? } else { None })?;
    kwargs.set_item("retired_limit", if handoff { retired_limit_of(held)? } else { None })?;
    let environ = get(item, "environ")?;
    kwargs.set_item("environ", match environ.as_ref().filter(|e| is_dict(e)) {
        Some(environ) => environ_pairs(environ)?,
        None => PyTuple::empty(py),
    })?;
    kwargs.set_item("content", get(item, "content")?)?;
    kwargs.set_item("cpu_share", get(item, "cpuShare")?.filter(|share| share.is_instance_of::<PyString>()))?;
    kwargs.set_item("cold_start", get(item, "coldStart")?.is_some_and(|c| c.is_instance_of::<PyBool>() && c.extract::<bool>().unwrap_or(false)))?;
    let warm_floor = get(item, "warmFloor")?;
    let warm_floor = match warm_floor.filter(|w| w.is_truthy().unwrap_or(true)) {
        Some(floor) => py.import("builtins")?.getattr("tuple")?.call1((floor,))?,
        None => PyTuple::empty(py).into_any(),
    };
    kwargs.set_item("warm_floor", warm_floor)?;
    let entry;
    let args: Bound<'py, PyAny>;
    if binary {
        entry = BINARY_ENTRY.to_string();
        let given = get(&run, "args")?;
        args = match given {
            Some(argv) => py.import("builtins")?.getattr("tuple")?.call1((argv,))?,
            None => PyTuple::empty(py).into_any(),
        };
        let binary_field = run.get_item("binary")?;
        let spec = py.get_type::<BinarySpec>().call1((binary_field.get_item("source")?, binary_field.get_item("ref")?, binary_field.get_item("sha256")?))?;
        kwargs.set_item("binary", spec)?;
    } else {
        entry = format!("{LEGACY_ENTRY_PLACE}.job_entry");
        args = PyTuple::new(py, ["service".to_string(), "--identity".to_string(), identity_hash(&run)?])?.into_any();
        kwargs.set_item("runtime_env", runtime)?;
        kwargs.set_item("program", get(&run, "program")?)?;
        let versions = run.get_item("versions").ok().filter(is_dict);
        kwargs.set_item("versions", match versions {
            Some(versions) => environ_pairs(&versions)?,
            None => PyTuple::empty(py),
        })?;
    }
    let spec_class = py.get_type::<JobSpec>();
    let positional = PyTuple::new(py, [name.into_bound_py_any(py)?, entry.into_bound_py_any(py)?, args, revision])?;
    spec_class.call(positional, Some(&kwargs))
}

/// Why the simulated host does not start a job's row (`None` when it starts it). The simulation reads a declaration and runs Program rows on a virtual
/// clock; a row that declares a Rust executable (`binary`) has no Program to run and no real process to start, so the simulated host starts nothing
/// for it and says which row it left alone and why. A row with no name cannot be told apart in the log, so it is refused as well.
///
/// The decision is here (not in the host's Hy) so the host only asks and carries the answer out.
#[must_use]
pub fn sim_start_refusal_of(name: &str, binary: Option<(&str, &str)>) -> Option<String> {
    if name.is_empty() {
        return Some("a job row has no name: the simulated host starts nothing for it".to_string());
    }
    binary.map(|(reference, sha256)| {
        format!(
            "job {name}: a binary row is not started by the simulated host (it declares {reference} sha256 {sha256}); the simulation reads the declaration only"
        )
    })
}

/// [`sim_start_refusal_of`] for a [`JobSpec`]: the simulated host's answer for this row.
#[pyfunction]
pub fn sim_start_refusal(spec: &JobSpec) -> Option<String> {
    sim_start_refusal_of(&spec.name, spec.binary.as_ref().map(|b| (b.ref_.as_str(), b.sha256.as_str())))
}

/// The path the simulated host gives a Program job's packed Program (`<sha>.json` under a fixed directory of the simulated machine — the same shape as the
/// worker's cache file, so a record header can read the key from it); a row without a Program has no path (the empty string).
#[pyfunction]
#[must_use]
pub fn sim_program_path(sha: Option<&str>) -> String {
    sha.map_or_else(String::new, |sha| format!("/sim/programs/{sha}.json"))
}

#[cfg(test)]
mod sim_start_tests {
    use super::{sim_program_path, sim_start_refusal_of};

    #[test]
    fn a_program_row_is_started() {
        assert_eq!(sim_start_refusal_of("svc", None), None);
    }

    #[test]
    fn a_binary_row_is_not_started_and_the_reason_names_the_row_and_the_executable() {
        let reason = sim_start_refusal_of("tool", Some(("registry.example/jobs", "bb"))).unwrap();
        assert!(reason.contains("job tool"), "{reason}");
        assert!(reason.contains("registry.example/jobs") && reason.contains("sha256 bb"), "{reason}");
    }

    #[test]
    fn a_row_with_no_name_is_refused_whether_or_not_it_is_a_binary() {
        assert!(sim_start_refusal_of("", None).is_some());
        assert!(sim_start_refusal_of("", Some(("r", "s"))).is_some());
    }

    #[test]
    fn a_program_has_its_cache_file_path_and_a_row_without_one_has_none() {
        assert_eq!(sim_program_path(Some("abc")), "/sim/programs/abc.json");
        assert_eq!(sim_program_path(None), "");
    }
}
