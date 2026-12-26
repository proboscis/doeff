//! What a detached task claims about how it is run.
//!
//! The sender judges its claims by the rules the coordinator judges the request by, so a claim the coordinator would refuse never leaves the sender.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyString};

use crate::group_limit::{task_limits_refusal, write_claim};
use crate::runtime_env::is_py_space;
use crate::service_build::{is_int, positive_integer};

/// The longest notification target (characters).
const TASK_NOTIFY_MAX_LENGTH: usize = 200;
/// The largest memory need (MiB). It catches a number written in bytes or KiB; the coordinator judges the need against the machines.
const TASK_MEMORY_MAX_MIB: i64 = 1024 * 1024;
/// The longest shape or family of a task (characters). A shape is kept on every row, so the whole text of a command is refused.
const TASK_SHAPE_MAX_LENGTH: usize = 200;
/// The longest a task may ask to wait in the queue (30 days, in seconds). It catches a number written in milliseconds.
const TASK_QUEUE_LIMIT_MAX_SECONDS: i64 = 30 * 24 * 3600;

/// Why a claim is refused, or `None` when it holds.
type Refusal = PyResult<Option<String>>;

/// The claims of one detached task, judged when they are given.
#[pyclass(frozen, module = "doeff_job")]
pub struct TaskClaims {
    /// Why the first claim that does not hold is refused.
    refusal: Option<String>,
    /// The fields of the request that carry the claims.
    fields: Py<PyDict>,
}

#[pymethods]
impl TaskClaims {
    /// The claims as given to the sender or the coordinator, `None` for a claim that is left out (`limits` is the list of the request).
    #[new]
    #[pyo3(signature = (*, priority, limits, notify, rerun, ungated, preemptible, memory_mib, shape, family, queue_limit_seconds))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        priority: &Bound<'_, PyAny>,
        limits: &Bound<'_, PyAny>,
        notify: &Bound<'_, PyAny>,
        rerun: &Bound<'_, PyAny>,
        ungated: &Bound<'_, PyAny>,
        preemptible: &Bound<'_, PyAny>,
        memory_mib: &Bound<'_, PyAny>,
        shape: &Bound<'_, PyAny>,
        family: &Bound<'_, PyAny>,
        queue_limit_seconds: &Bound<'_, PyAny>,
    ) -> PyResult<Self> {
        let refusals = [
            task_priority_refusal(priority)?,
            task_limits_refusal(limits)?,
            notify_refusal(notify)?,
            flag_refusal(rerun, "rerun は真偽の値(担い手が消えた時の走らせ直しの名乗り)")?,
            flag_refusal(ungated, "ungated は真偽の値(測った空きの門の外で置く名乗り)")?,
            preemptible_refusal(preemptible, rerun)?,
            room_refusal(ungated, memory_mib, limits)?,
            shape_refusal(shape, "shape", "仕事の形")?,
            family_refusal(family, shape)?,
            count_refusal(queue_limit_seconds, "queueLimitSeconds", TASK_QUEUE_LIMIT_MAX_SECONDS, "queued のまま待ってよい秒")?,
        ];
        let fields = PyDict::new(priority.py());
        for (name, claim) in [
            ("priority", priority),
            ("limits", limits),
            ("shape", shape),
            ("family", family),
            ("notify", notify),
            ("rerun", rerun),
            ("ungated", ungated),
            ("preemptible", preemptible),
        ] {
            write_claim(&fields, name, claim)?;
        }
        for (name, number) in [("memoryMiB", memory_mib), ("queueLimitSeconds", queue_limit_seconds)] {
            if !number.is_none() {
                fields.set_item(name, number)?;
            }
        }
        Ok(Self { refusal: refusals.into_iter().flatten().next(), fields: fields.unbind() })
    }

    /// Why the first claim that does not hold is refused, or `None` when all hold.
    fn refusal(&self) -> Option<&str> {
        self.refusal.as_deref()
    }

    /// The fields of the request that carry the claims. A claim not made has no field: an older coordinator drops the fields it does not know.
    fn fields<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        self.fields.bind(py).copy()
    }
}

/// Why the notification target is refused: its reader picks its own lines by the first word, so a space may not split the target.
fn notify_refusal(notify: &Bound<'_, PyAny>) -> Refusal {
    let fits = match notify.cast::<PyString>() {
        Ok(text) => is_text_up_to(notify, TASK_NOTIFY_MAX_LENGTH)? && !text.to_string_lossy().contains(is_py_space),
        Err(_) => notify.is_none(),
    };
    if fits {
        return Ok(None);
    }
    broken(&format!("notify は空白を持たない {TASK_NOTIFY_MAX_LENGTH} 字までの文字列(終わりの知らせ先)"), notify)
}

/// Why the claim that the task may be stopped to make room is refused.
///
/// A stopped task goes back to the queue only as a `rerun`. Without that claim its work would be lost.
fn preemptible_refusal(preemptible: &Bound<'_, PyAny>, rerun: &Bound<'_, PyAny>) -> Refusal {
    let refusal = flag_refusal(preemptible, "preemptible は真偽の値(場所を譲るため止めてよい名乗り)")?;
    let lost = preemptible.is_truthy()? && !rerun.is_truthy()?;
    Ok(refusal.or_else(|| lost.then(|| "preemptible を名乗る task は rerun も名乗る(止めた task は走らせ直しの道で列へ戻る)".to_owned())))
}

/// Why the memory need is refused next to `ungated`, the claim to be placed without a look at the free room.
///
/// A task inside the gate states its need. A task outside it states none, since the room is not judged, and names a group in `limits` instead: the limit of
/// the group keeps such tasks from filling a machine.
fn room_refusal(ungated: &Bound<'_, PyAny>, memory_mib: &Bound<'_, PyAny>, limits: &Bound<'_, PyAny>) -> Refusal {
    match (ungated.is_truthy()?, memory_mib.is_none()) {
        (false, true) => Ok(Some("memoryMiB(task 1 本の memory の山の MiB)が無い — 切り離した task は memory の要りを名乗る".to_owned())),
        (false, false) => task_memory_refusal(memory_mib),
        (true, false) => Ok(Some(format!(
            "測った空きの門の外の task(ungated)は memory の要りを名乗らない — 置き先は空きを判じない: memoryMiB {}",
            memory_mib.repr()?
        ))),
        (true, true) if limits.is_truthy()? => Ok(None),
        (true, true) => Ok(Some("測った空きの門の外の task(ungated)は同時数を系の宣言の組で限る — 組(limits)を 1 つ以上名乗る".to_owned())),
    }
}

/// Why the text of a shape or of its family (`name`, which means `meaning`) is refused: it is short and printable, or left out.
fn shape_refusal(value: &Bound<'_, PyAny>, name: &str, meaning: &str) -> Refusal {
    if value.is_none() || (is_text_up_to(value, TASK_SHAPE_MAX_LENGTH)? && value.call_method0("isprintable")?.is_truthy()?) {
        return Ok(None);
    }
    broken(&format!("{name} は {TASK_SHAPE_MAX_LENGTH} 字以下の表示できる字の文字列({meaning})"), value)
}

/// Why the family of the shape is refused: a family is a set of shapes, so it is named only next to one.
fn family_refusal(family: &Bound<'_, PyAny>, shape: &Bound<'_, PyAny>) -> Refusal {
    let homeless = family.is_truthy()? && !shape.is_truthy()?;
    let refusal = shape_refusal(family, "family", "仕事の形の族")?;
    if refusal.is_some() || !homeless {
        return Ok(refusal);
    }
    Ok(Some(format!("family {} は shape(仕事の形)と一緒にだけ名乗れる", family.repr()?)))
}

/// Whether `value` is a text of at most `most` characters.
fn is_text_up_to(value: &Bound<'_, PyAny>, most: usize) -> PyResult<bool> {
    Ok(value.is_instance_of::<PyString>() && value.len()? <= most)
}

/// The refusal that quotes `value` after the `rule` it breaks.
fn broken(rule: &str, value: &Bound<'_, PyAny>) -> Refusal {
    Ok(Some(format!("{rule}: {}", value.repr()?)))
}

/// Why `value` is refused under a `rule` that asks for a truth value.
fn flag_refusal(value: &Bound<'_, PyAny>, rule: &str) -> Refusal {
    if value.is_none() || value.is_instance_of::<PyBool>() {
        return Ok(None);
    }
    broken(rule, value)
}

/// Why the number of the field `name` is refused: it is an integer from 1 to `most`.
fn count_refusal(value: &Bound<'_, PyAny>, name: &str, most: i64, meaning: &str) -> Refusal {
    if value.is_none() || (positive_integer(value)? && value.le(most)?) {
        return Ok(None);
    }
    broken(&format!("{name} は 1 以上 {most} 以下の整数({meaning})"), value)
}

/// Why the claimed order of placing is refused, or `None` when it is left out or an integer.
#[pyfunction]
pub fn task_priority_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || is_int(value) {
        return Ok(None);
    }
    broken("priority は整数(大きいほど先に置く・負 = 背景の仕事)", value)
}

/// Why the claimed memory need (MiB) is refused, or `None` when it is left out or in range.
#[pyfunction]
pub fn task_memory_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    count_refusal(value, "memoryMiB", TASK_MEMORY_MAX_MIB, "task 1 本の memory の山の MiB")
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("TASK_SHAPE_MAX_LENGTH", TASK_SHAPE_MAX_LENGTH)?;
    m.add_class::<TaskClaims>()?;
    m.add_function(wrap_pyfunction!(task_priority_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(task_memory_refusal, m)?)
}
