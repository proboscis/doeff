//! How many tasks of a group run at once: the limit a system declares, which a task joins by naming the group.
//!
//! The sender, the coordinator and the reader of its saved state judge both sides by the rules here.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFrozenSet, PyList, PySet, PyString};

use crate::service_build::{dict_get, positive_integer};

/// Where the tasks of a group are counted: on each worker, or on all of them together.
const TASK_LIMIT_SCOPES: [&str; 2] = ["cluster", "worker"];
/// The fields of a declared limit.
const GROUP_LIMIT_KEYS: [&str; 5] = ["scope", "limit", "perPart", "system", "cpuMillis"];
/// The fields of one group a task names.
const TASK_LIMIT_KEYS: [&str; 2] = ["group", "part"];

/// `names` sorted and written as a Python list, or `None` when there is none.
fn sorted_names<'py>(names: impl Iterator<Item = Bound<'py, PyAny>>) -> PyResult<Option<String>> {
    let names: Vec<_> = names.collect();
    let Some(first) = names.first() else { return Ok(None) };
    let sorted = PyList::new(first.py(), &names)?;
    sorted.sort()?;
    Ok(Some(sorted.repr()?.to_string()))
}

/// The keys of `object` outside `known`, written by [`sorted_names`].
fn unknown_keys(object: &Bound<'_, PyDict>, known: &[&str]) -> PyResult<Option<String>> {
    sorted_names(object.keys().iter().filter(|key| !key.extract::<&str>().is_ok_and(|key| known.contains(&key))))
}

/// Whether `value` is a text that is not empty.
fn is_filled_text(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(value.is_instance_of::<PyString>() && value.is_truthy()?)
}

/// Writes `value` as the field `name` of `object`, or no field when the value is empty (zero and false are empty): that claim was not made.
pub fn write_claim(object: &Bound<'_, PyDict>, name: &str, value: &Bound<'_, PyAny>) -> PyResult<()> {
    if value.is_truthy()? {
        object.set_item(name, value)
    } else {
        Ok(())
    }
}

/// The value of the field `name` when `object` has the field and the value does not fit it.
fn misfit<'py>(object: &Bound<'py, PyDict>, name: &str, fits: fn(&Bound<'py, PyAny>) -> PyResult<bool>) -> PyResult<Option<Bound<'py, PyAny>>> {
    match object.get_item(name)? {
        Some(value) if !fits(&value)? => Ok(Some(value)),
        _ => Ok(None),
    }
}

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
    let scope = dict_get(spec, "scope")?;
    if !scope.extract::<&str>().is_ok_and(|scope| TASK_LIMIT_SCOPES.contains(&scope)) {
        let scopes = PyList::new(spec.py(), TASK_LIMIT_SCOPES)?;
        return Ok(Some(format!("組 {name} の scope は {} のどれか: {}", scopes.repr()?, scope.repr()?)));
    }
    let limit = dict_get(spec, "limit")?;
    if !positive_integer(&limit)? {
        return Ok(Some(format!("組 {name} の limit は 1 以上の整数: {}", limit.repr()?)));
    }
    if let Some(per_part) = misfit(fields, "perPart", |value| Ok(value.is_instance_of::<PyBool>()))? {
        return Ok(Some(format!("組 {name} の perPart は真偽値: {}", per_part.repr()?)));
    }
    if let Some(system) = misfit(fields, "system", is_filled_text)? {
        return Ok(Some(format!("組 {name} の system(組を宣言した系の名)は空でない文字列(持ち主の無い組は欄を置かない): {}", system.repr()?)));
    }
    if let Some(cpu) = misfit(fields, "cpuMillis", positive_integer)? {
        return Ok(Some(format!("組 {name} の cpuMillis(task 1 本の CPU の申告)は 1 以上の整数(既定で数える組は欄を置かない): {}", cpu.repr()?)));
    }
    Ok(None)
}

/// A declared limit as the spec of its resource: what it does not say (per part, owner, CPU of a task) leaves no field.
#[pyfunction]
pub fn group_limit_spec<'py>(limit: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let spec = PyDict::new(limit.py());
    spec.set_item("scope", limit.getattr("scope")?)?;
    spec.set_item("limit", limit.getattr("limit")?)?;
    write_claim(&spec, "perPart", &limit.getattr("per_part")?)?;
    write_claim(&spec, "system", &limit.getattr("system")?)?;
    let cpu = limit.getattr("cpu_millis")?;
    if !cpu.is_none() {
        spec.set_item("cpuMillis", cpu)?;
    }
    Ok(spec)
}

/// Why one named group is refused, or `None` when it names a group and at most a part of it.
///
/// The limit itself is declared by the system, so a claim that carries one is refused.
fn task_limit_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let Ok(claim) = value.cast::<PyDict>() else {
        return Ok(Some(format!("limits の 1 つは {{group part?}} の object: {}", value.repr()?)));
    };
    if let Some(unknown) = unknown_keys(claim, &TASK_LIMIT_KEYS)? {
        return Ok(Some(format!(
            "limits の 1 つは組の名 group(と区分 part)だけを名乗る — 上限の値と範囲は系の宣言(:task-limits)が持つ。受けない欄: {unknown}"
        )));
    }
    let group = dict_get(value, "group")?;
    if !is_filled_text(&group)? {
        return Ok(Some(format!("limits の group は空でない文字列: {}", group.repr()?)));
    }
    if let Some(part) = misfit(claim, "part", is_filled_text)? {
        return Ok(Some(format!("limits の part は空でない文字列(区分を名乗らない時は欄を置かない): {}", part.repr()?)));
    }
    Ok(None)
}

/// Why the groups a task names are refused, or `None` when they are left out or each holds and none is named twice.
#[pyfunction]
pub fn task_limits_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    let Ok(claims) = value.cast::<PyList>() else {
        return Ok(Some(format!("limits は {{group part?}} の object の列: {}", value.repr()?)));
    };
    let (seen, twice) = (PySet::empty(value.py())?, PySet::empty(value.py())?);
    for claim in claims {
        if let Some(refusal) = task_limit_refusal(&claim)? {
            return Ok(Some(refusal));
        }
        let group = claim.get_item("group")?;
        if seen.contains(&group)? {
            twice.add(group)?;
        } else {
            seen.add(group)?;
        }
    }
    Ok(sorted_names(twice.iter())?.map(|names| format!("limits に同じ組が 2 度ある: {names}")))
}

/// The groups a task names as the list of a request or of a saved row (a group named without a part has no `part` field).
#[pyfunction]
pub fn task_limits_json<'py>(limits: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    let claims = PyList::empty(limits.py());
    for limit in limits.try_iter()? {
        let (limit, claim) = (limit?, PyDict::new(limits.py()));
        claim.set_item("group", limit.getattr("group")?)?;
        write_claim(&claim, "part", &limit.getattr("part")?)?;
        claims.append(claim)?;
    }
    Ok(claims)
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("TASK_LIMIT_SCOPES", PyFrozenSet::new(m.py(), TASK_LIMIT_SCOPES)?)?;
    m.add("GROUP_LIMIT_KEYS", PyFrozenSet::new(m.py(), GROUP_LIMIT_KEYS)?)?;
    m.add_function(wrap_pyfunction!(group_limit_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(group_limit_spec, m)?)?;
    m.add_function(wrap_pyfunction!(task_limits_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_limits_json, m)?)
}
