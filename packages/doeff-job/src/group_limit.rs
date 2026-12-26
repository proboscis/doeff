//! How many tasks of a group run at once, as a system declares it.
//!
//! The constructor of a system, the resources of the coordinator and the reader of its saved state judge a limit by the rules here.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFrozenSet, PyList};

use crate::json_field::{is_count, is_filled_text, set_claimed, unknown_keys};

/// Where the tasks of a group are counted: on each worker, or on all of them together.
const TASK_LIMIT_SCOPES: [&str; 2] = ["cluster", "worker"];
/// The fields of a declared limit.
const GROUP_LIMIT_KEYS: [&str; 5] = ["scope", "limit", "perPart", "system", "cpuMillis"];

/// Why the limit `spec` declared for the group `name` is refused, or `None` when it holds.
///
/// `cpuMillis` is the CPU one task of the group takes; a group without it is counted at the default, so a bad value is refused and never falls back to it.
#[pyfunction]
pub fn group_limit_refusal(name: &Bound<'_, PyAny>, spec: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if !is_filled_text(name)? || name.contains("/")? {
        return Ok(Some(format!("組の名は「/」を含まない空でない文字列: {}", name.repr()?)));
    }
    let Ok(fields) = spec.cast::<PyDict>() else {
        return Ok(Some(format!("組 {name} の上限は {{scope limit perPart? system?}} の object: {}", spec.repr()?)));
    };
    if let Some(unknown) = unknown_keys(fields, &GROUP_LIMIT_KEYS)? {
        return Ok(Some(format!("組 {name} の上限の知らない欄: {unknown}")));
    }
    let field = |key: &str| fields.as_any().call_method1("get", (key,));
    let scope = field("scope")?;
    if !scope.extract::<&str>().is_ok_and(|scope| TASK_LIMIT_SCOPES.contains(&scope)) {
        let scopes = PyList::new(spec.py(), TASK_LIMIT_SCOPES)?;
        return Ok(Some(format!("組 {name} の scope は {} のどれか: {}", scopes.repr()?, scope.repr()?)));
    }
    let limit = field("limit")?;
    if !is_count(&limit, None)? {
        return Ok(Some(format!("組 {name} の limit は 1 以上の整数: {}", limit.repr()?)));
    }
    match (fields.get_item("perPart")?, fields.get_item("system")?, fields.get_item("cpuMillis")?) {
        (Some(per_part), _, _) if !per_part.is_instance_of::<PyBool>() => Ok(Some(format!("組 {name} の perPart は真偽値: {}", per_part.repr()?))),
        (_, Some(system), _) if !is_filled_text(&system)? => {
            Ok(Some(format!("組 {name} の system(組を宣言した系の名)は空でない文字列(持ち主の無い組は欄を置かない): {}", system.repr()?)))
        }
        (_, _, Some(cpu)) if !is_count(&cpu, None)? => {
            Ok(Some(format!("組 {name} の cpuMillis(task 1 本の CPU の申告)は 1 以上の整数(既定で数える組は欄を置かない): {}", cpu.repr()?)))
        }
        _ => Ok(None),
    }
}

/// A declared limit as the spec of its resource: what it does not say (per part, owner, CPU of a task) leaves no field.
#[pyfunction]
pub fn group_limit_spec<'py>(limit: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let spec = PyDict::new(limit.py());
    spec.set_item("scope", limit.getattr("scope")?)?;
    spec.set_item("limit", limit.getattr("limit")?)?;
    set_claimed(&spec, "perPart", &limit.getattr("per_part")?)?;
    set_claimed(&spec, "system", &limit.getattr("system")?)?;
    let cpu = limit.getattr("cpu_millis")?;
    if !cpu.is_none() {
        spec.set_item("cpuMillis", cpu)?;
    }
    Ok(spec)
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("TASK_LIMIT_SCOPES", PyFrozenSet::new(m.py(), TASK_LIMIT_SCOPES)?)?;
    m.add("GROUP_LIMIT_KEYS", PyFrozenSet::new(m.py(), GROUP_LIMIT_KEYS)?)?;
    m.add_function(wrap_pyfunction!(group_limit_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(group_limit_spec, m)?)
}
