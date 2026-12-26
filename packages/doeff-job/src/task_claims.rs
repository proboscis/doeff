//! What a detached task may claim about how it is run, and how each claim is spelled in the body of its request.
//!
//! The sender and the coordinator judge a claim by the same rules, so a claim the coordinator would refuse never leaves the sender. An older coordinator
//! drops the fields it does not know, so a claim that was not made leaves no field behind.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyList, PySet, PyString};

use crate::json_field::{is_count, is_filled_text, is_integer, set_claimed, sorted_names, unknown_keys};

/// The longest notification target (characters).
const TASK_NOTIFY_MAX_LENGTH: usize = 200;
/// The largest memory need (MiB). It catches a number written in bytes or KiB; the coordinator judges the need against the machines.
const TASK_MEMORY_MAX_MIB: i64 = 1024 * 1024;
/// The longest shape or family of a task (characters). A shape is kept on every row, so the whole text of a command is refused.
const TASK_SHAPE_MAX_LENGTH: usize = 200;
/// The longest a task may ask to wait in the queue (30 days, in seconds). It catches a number written in milliseconds.
const TASK_QUEUE_LIMIT_MAX_SECONDS: i64 = 30 * 24 * 3600;
/// The fields of one claimed group.
const TASK_LIMIT_KEYS: [&str; 2] = ["group", "part"];

/// Whether Python calls `c` a space: the separators U+001C to U+001F are spaces there and not in Rust.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Whether `value` is a text of at most [`TASK_SHAPE_MAX_LENGTH`] printable characters.
fn is_shape_text(value: &Bound<'_, PyAny>) -> PyResult<bool> {
    Ok(value.is_instance_of::<PyString>() && value.len()? <= TASK_SHAPE_MAX_LENGTH && value.call_method0("isprintable")?.is_truthy()?)
}

/// Why the claimed order of placing is refused, or `None` when it is left out or an integer.
#[pyfunction]
pub fn task_priority_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || is_integer(value) {
        return Ok(None);
    }
    Ok(Some(format!("priority は整数(大きいほど先に置く・負 = 背景の仕事): {}", value.repr()?)))
}

/// Why the notification target is refused, or `None` when it is left out or a short text without a space.
///
/// Its reader picks its own lines by the first word, so a space may not split the target.
#[pyfunction]
pub fn task_notify_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    let fits = match value.cast::<PyString>() {
        Ok(text) => text.len()? <= TASK_NOTIFY_MAX_LENGTH && !text.to_string_lossy().contains(is_space),
        Err(_) => value.is_none(),
    };
    if fits {
        return Ok(None);
    }
    Ok(Some(format!("notify は空白を持たない {TASK_NOTIFY_MAX_LENGTH} 字までの文字列(終わりの知らせ先): {}", value.repr()?)))
}

/// Why the claim to be run again after its worker is lost is refused, or `None` when it is left out or a truth value.
#[pyfunction]
pub fn task_rerun_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || value.is_instance_of::<PyBool>() {
        return Ok(None);
    }
    Ok(Some(format!("rerun は真偽の値(担い手が消えた時の走らせ直しの名乗り): {}", value.repr()?)))
}

/// Why the claim that the task may be stopped to make room is refused, or `None` when it holds.
///
/// A stopped task goes back to the queue only when it is `rerun`; without that claim its work would be lost.
#[pyfunction]
pub fn task_preemptible_refusal(value: &Bound<'_, PyAny>, rerun: bool) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    match value.cast::<PyBool>() {
        Err(_) => Ok(Some(format!("preemptible は真偽の値(場所を譲るため止めてよい名乗り): {}", value.repr()?))),
        Ok(claim) => {
            let lost = claim.is_true() && !rerun;
            Ok(lost.then(|| "preemptible を名乗る task は rerun も名乗る(止めた task は走らせ直しの道で列へ戻る)".to_owned()))
        }
    }
}

/// Why the claimed shape of the work is refused, or `None` when it is left out or a short printable text.
#[pyfunction]
pub fn task_shape_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || is_shape_text(value)? {
        return Ok(None);
    }
    Ok(Some(format!("shape は {TASK_SHAPE_MAX_LENGTH} 字以下の表示できる字の文字列(仕事の形): {}", value.repr()?)))
}

/// Why the claimed family of shapes is refused, or `None` when it is left out or a short printable text next to a `shape`.
#[pyfunction]
pub fn task_family_refusal(value: &Bound<'_, PyAny>, shape: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() {
        return Ok(None);
    }
    if !is_shape_text(value)? {
        return Ok(Some(format!("family は {TASK_SHAPE_MAX_LENGTH} 字以下の表示できる字の文字列(仕事の形の族): {}", value.repr()?)));
    }
    if value.is_truthy()? && !is_filled_text(shape)? {
        return Ok(Some(format!("family {} は shape(仕事の形)と一緒にだけ名乗れる", value.repr()?)));
    }
    Ok(None)
}

/// Why the claimed memory need (MiB) is refused, or `None` when it is left out or in range.
#[pyfunction]
pub fn task_memory_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || is_count(value, Some(TASK_MEMORY_MAX_MIB))? {
        return Ok(None);
    }
    Ok(Some(format!("memoryMiB は 1 以上 {TASK_MEMORY_MAX_MIB} 以下の整数(task 1 本の memory の山の MiB): {}", value.repr()?)))
}

/// Why the claim to be placed without a look at the free room is refused, or `None` when it is left out or a truth value.
#[pyfunction]
pub fn task_ungated_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || value.is_instance_of::<PyBool>() {
        return Ok(None);
    }
    Ok(Some(format!("ungated は真偽の値(測った空きの門の外で置く名乗り): {}", value.repr()?)))
}

/// Why the claims of a detached task on the free room are refused together, or `None` when they hold.
///
/// A task inside the gate must state its memory need. A task outside it (`ungated`) states none, since the room is not judged, and claims a group instead:
/// the limit of the group keeps such tasks from filling a machine.
#[pyfunction]
pub fn task_room_claim_refusal(ungated: bool, memory: &Bound<'_, PyAny>, group_count: usize) -> PyResult<Option<String>> {
    match (ungated, memory.is_none()) {
        (false, true) => Ok(Some("memoryMiB(task 1 本の memory の山の MiB)が無い — 切り離した task は memory の要りを名乗る".to_owned())),
        (false, false) => task_memory_refusal(memory),
        (true, false) => Ok(Some(format!(
            "測った空きの門の外の task(ungated)は memory の要りを名乗らない — 置き先は空きを判じない: memoryMiB {}",
            memory.repr()?
        ))),
        (true, true) => Ok((group_count < 1)
            .then(|| "測った空きの門の外の task(ungated)は同時数を系の宣言の組で限る — 組(limits)を 1 つ以上名乗る".to_owned())),
    }
}

/// Why the claimed limit on the wait in the queue (seconds) is refused, or `None` when it is left out or in range.
#[pyfunction]
pub fn task_queue_limit_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || is_count(value, Some(TASK_QUEUE_LIMIT_MAX_SECONDS))? {
        return Ok(None);
    }
    Ok(Some(format!("queueLimitSeconds は 1 以上 {TASK_QUEUE_LIMIT_MAX_SECONDS} 以下の整数(queued のまま待ってよい秒): {}", value.repr()?)))
}

/// Why one claimed group is refused, or `None` when it names a group and at most a part of it.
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
    let group = claim.as_any().call_method1("get", ("group",))?;
    if !is_filled_text(&group)? {
        return Ok(Some(format!("limits の group は空でない文字列: {}", group.repr()?)));
    }
    match claim.get_item("part")? {
        Some(part) if !is_filled_text(&part)? => {
            Ok(Some(format!("limits の part は空でない文字列(区分を名乗らない時は欄を置かない): {}", part.repr()?)))
        }
        _ => Ok(None),
    }
}

/// Why the claimed groups are refused, or `None` when they are left out or each holds and none is claimed twice.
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
        if seen.contains(&group)? { twice.add(group)? } else { seen.add(group)? }
    }
    Ok(sorted_names(twice.iter())?.map(|names| format!("limits に同じ組が 2 度ある: {names}")))
}

/// One claimed group as the object of a request or of a saved row.
fn task_limit_json<'py>(limit: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let object = PyDict::new(limit.py());
    object.set_item("group", limit.getattr("group")?)?;
    set_claimed(&object, "part", &limit.getattr("part")?)?;
    Ok(object)
}

/// The claimed groups as the list of a request or of a saved row.
#[pyfunction]
pub fn task_limits_json<'py>(limits: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyList>> {
    let objects = limits.try_iter()?.map(|limit| task_limit_json(&limit?)).collect::<PyResult<Vec<_>>>()?;
    PyList::new(limits.py(), objects)
}

/// The fields of a request that say how its task is placed.
#[pyfunction]
#[pyo3(signature = (priority, limits, memory_mib = None, shape = "", family = ""))]
pub fn task_placing_json<'py>(
    priority: &Bound<'py, PyAny>,
    limits: &Bound<'py, PyAny>,
    memory_mib: Option<&Bound<'py, PyAny>>,
    shape: &str,
    family: &str,
) -> PyResult<Bound<'py, PyDict>> {
    let py = priority.py();
    let object = PyDict::new(py);
    set_claimed(&object, "priority", priority)?;
    set_claimed(&object, "limits", task_limits_json(limits)?.as_any())?;
    if let Some(memory) = memory_mib {
        object.set_item("memoryMiB", memory)?;
    }
    set_claimed(&object, "shape", PyString::new(py, shape).as_any())?;
    set_claimed(&object, "family", PyString::new(py, family).as_any())?;
    Ok(object)
}

/// The field that says the task may be stopped to make room.
#[pyfunction]
pub fn task_preemptible_json(py: Python<'_>, preemptible: bool) -> PyResult<Bound<'_, PyDict>> {
    claim_field(py, "preemptible", PyBool::new(py, preemptible).as_any())
}

/// The field that says the task is run again after its worker is lost.
#[pyfunction]
pub fn task_rerun_json(py: Python<'_>, rerun: bool) -> PyResult<Bound<'_, PyDict>> {
    claim_field(py, "rerun", PyBool::new(py, rerun).as_any())
}

/// The field that names who is told when the task ends.
#[pyfunction]
pub fn task_notify_json<'py>(notify: &Bound<'py, PyString>) -> PyResult<Bound<'py, PyDict>> {
    claim_field(notify.py(), "notify", notify.as_any())
}

/// The field that says the task is placed without a look at the free room.
#[pyfunction]
pub fn task_ungated_json(py: Python<'_>, ungated: bool) -> PyResult<Bound<'_, PyDict>> {
    claim_field(py, "ungated", PyBool::new(py, ungated).as_any())
}

/// The field that limits the wait in the queue (seconds).
#[pyfunction]
pub fn task_queue_limit_json<'py>(py: Python<'py>, queue_limit_seconds: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyDict>> {
    let object = PyDict::new(py);
    if let Some(seconds) = queue_limit_seconds {
        object.set_item("queueLimitSeconds", seconds)?;
    }
    Ok(object)
}

/// An object with the one field `name`, or without it when `value` claims nothing.
fn claim_field<'py>(py: Python<'py>, name: &str, value: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let object = PyDict::new(py);
    set_claimed(&object, name, value)?;
    Ok(object)
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("TASK_SHAPE_MAX_LENGTH", TASK_SHAPE_MAX_LENGTH)?;
    m.add_function(wrap_pyfunction!(task_priority_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_notify_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_rerun_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_preemptible_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_shape_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_family_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_memory_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_ungated_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_room_claim_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_queue_limit_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_limits_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_limits_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_placing_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_preemptible_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_rerun_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_notify_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_ungated_json, m)?)?;
    m.add_function(wrap_pyfunction!(task_queue_limit_json, m)?)
}

#[cfg(test)]
mod tests {
    use super::is_space;

    #[test]
    fn the_separators_that_python_calls_spaces_are_spaces() {
        assert!(['\u{1c}', '\u{1f}', '\u{85}', '\u{3000}', ' '].into_iter().all(is_space));
        assert!(!['\u{1b}', '\u{200b}', 'a'].into_iter().any(is_space));
    }
}
