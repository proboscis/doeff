//! What a detached task claims about how it is run.
//!
//! The sender judges its claims by the rules the coordinator judges the request by, so a claim the coordinator would refuse never leaves the sender.

use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyString};

use crate::group_limit::task_limits_refusal;
use crate::json_field::FieldValue;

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

/// The claims of one detached task. A claim that is left out is `None`.
#[pyclass(frozen, module = "doeff_job")]
pub struct TaskClaims {
    placing: Placing,
    room: Room,
    restart: Restart,
    work: Work,
    notice: Notice,
    wait: QueueWait,
}

/// Where the task stands among the others: the order of placing and the groups whose limits count it.
struct Placing {
    priority: Py<PyAny>,
    limits: Py<PyAny>,
}

/// The room the task needs: a memory need (MiB), or `ungated` for a task placed without a look at the free room.
struct Room {
    ungated: Py<PyAny>,
    memory_mib: Py<PyAny>,
}

/// Whether the task may start over: after its worker is lost (`rerun`), or when it is stopped to make room (`preemptible`).
struct Restart {
    rerun: Py<PyAny>,
    preemptible: Py<PyAny>,
}

/// What kind of work it is, by which its use of memory is learned: a shape inside a family of shapes.
struct Work {
    shape: Py<PyAny>,
    family: Py<PyAny>,
}

/// Who is told when the task ends.
struct Notice(Py<PyAny>);

/// How long the task may stay queued (seconds).
struct QueueWait(Py<PyAny>);

#[pymethods]
impl TaskClaims {
    /// The claims as given to the sender or the coordinator (`limits` is the list of the request).
    #[new]
    #[pyo3(signature = (*, priority, limits, notify, rerun, ungated, preemptible, memory_mib, shape, family, queue_limit_seconds))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        priority: Py<PyAny>,
        limits: Py<PyAny>,
        notify: Py<PyAny>,
        rerun: Py<PyAny>,
        ungated: Py<PyAny>,
        preemptible: Py<PyAny>,
        memory_mib: Py<PyAny>,
        shape: Py<PyAny>,
        family: Py<PyAny>,
        queue_limit_seconds: Py<PyAny>,
    ) -> Self {
        Self {
            placing: Placing { priority, limits },
            room: Room { ungated, memory_mib },
            restart: Restart { rerun, preemptible },
            work: Work { shape, family },
            notice: Notice(notify),
            wait: QueueWait(queue_limit_seconds),
        }
    }

    /// Why the first claim that does not hold is refused, or `None` when all hold.
    fn refusal(&self, py: Python<'_>) -> Refusal {
        let Self { placing, room, restart, work, notice, wait } = self;
        let rules: [&dyn Fn() -> Refusal; 8] = [
            &|| placing.refusal(py),
            &|| notice.refusal(py),
            &|| restart.rerun_refusal(py),
            &|| room.ungated_refusal(py),
            &|| restart.preemptible_refusal(py),
            &|| room.need_refusal(py, placing.names_a_group(py)?),
            &|| work.refusal(py),
            &|| wait.refusal(py),
        ];
        for rule in rules {
            if let Some(refusal) = rule()? {
                return Ok(Some(refusal));
            }
        }
        Ok(None)
    }

    /// The fields of the request that carry the claims. A claim not made has no field: an older coordinator drops the fields it does not know.
    fn fields<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let fields = PyDict::new(py);
        for (name, claim) in [
            ("priority", &self.placing.priority),
            ("limits", &self.placing.limits),
            ("shape", &self.work.shape),
            ("family", &self.work.family),
            ("notify", &self.notice.0),
            ("rerun", &self.restart.rerun),
            ("ungated", &self.room.ungated),
            ("preemptible", &self.restart.preemptible),
        ] {
            FieldValue(claim.bind(py)).write_claim(&fields, name)?;
        }
        for (name, number) in [("memoryMiB", &self.room.memory_mib), ("queueLimitSeconds", &self.wait.0)] {
            if !number.is_none(py) {
                fields.set_item(name, number)?;
            }
        }
        Ok(fields)
    }
}

impl Placing {
    /// Why the priority or the named groups are refused.
    fn refusal(&self, py: Python<'_>) -> Refusal {
        Ok(task_priority_refusal(self.priority.bind(py))?.or(task_limits_refusal(self.limits.bind(py))?))
    }

    /// Whether the task names a group.
    fn names_a_group(&self, py: Python<'_>) -> PyResult<bool> {
        self.limits.bind(py).is_truthy()
    }
}

impl Room {
    /// Why `ungated` is refused: it is a truth value or left out.
    fn ungated_refusal(&self, py: Python<'_>) -> Refusal {
        flag_refusal(self.ungated.bind(py), "ungated は真偽の値(測った空きの門の外で置く名乗り)")
    }

    /// Why the memory need is refused, once `ungated` holds.
    ///
    /// A task inside the gate states its need. A task outside it states none, since the room is not judged, and names a group instead: the limit of the
    /// group keeps such tasks from filling a machine.
    fn need_refusal(&self, py: Python<'_>, names_a_group: bool) -> Refusal {
        let memory = self.memory_mib.bind(py);
        match (self.ungated.bind(py).is_truthy()?, memory.is_none()) {
            (false, true) => Ok(Some("memoryMiB(task 1 本の memory の山の MiB)が無い — 切り離した task は memory の要りを名乗る".to_owned())),
            (false, false) => task_memory_refusal(memory),
            (true, false) => Ok(Some(format!(
                "測った空きの門の外の task(ungated)は memory の要りを名乗らない — 置き先は空きを判じない: memoryMiB {}",
                memory.repr()?
            ))),
            (true, true) => Ok((!names_a_group)
                .then(|| "測った空きの門の外の task(ungated)は同時数を系の宣言の組で限る — 組(limits)を 1 つ以上名乗る".to_owned())),
        }
    }
}

impl Restart {
    /// Why `rerun` is refused: it is a truth value or left out.
    fn rerun_refusal(&self, py: Python<'_>) -> Refusal {
        flag_refusal(self.rerun.bind(py), "rerun は真偽の値(担い手が消えた時の走らせ直しの名乗り)")
    }

    /// Why `preemptible` is refused, once `rerun` holds.
    ///
    /// A stopped task goes back to the queue only as a rerun. Without that claim its work would be lost.
    fn preemptible_refusal(&self, py: Python<'_>) -> Refusal {
        let preemptible = self.preemptible.bind(py);
        let refusal = flag_refusal(preemptible, "preemptible は真偽の値(場所を譲るため止めてよい名乗り)")?;
        let lost = preemptible.is_truthy()? && !self.rerun.bind(py).is_truthy()?;
        Ok(refusal.or_else(|| lost.then(|| "preemptible を名乗る task は rerun も名乗る(止めた task は走らせ直しの道で列へ戻る)".to_owned())))
    }
}

impl Work {
    /// Why the shape or its family is refused.
    ///
    /// Both are short printable texts. A family is named only next to a shape.
    fn refusal(&self, py: Python<'_>) -> Refusal {
        let (shape, family) = (self.shape.bind(py), self.family.bind(py));
        for (name, meaning, text) in [("shape", "仕事の形", shape), ("family", "仕事の形の族", family)] {
            let fits = text.is_none() || (is_text_up_to(text, TASK_SHAPE_MAX_LENGTH)? && text.call_method0("isprintable")?.is_truthy()?);
            if !fits {
                return Ok(Some(format!("{name} は {TASK_SHAPE_MAX_LENGTH} 字以下の表示できる字の文字列({meaning}): {}", text.repr()?)));
            }
        }
        let homeless = family.is_truthy()? && !shape.is_truthy()?;
        if homeless {
            return Ok(Some(format!("family {} は shape(仕事の形)と一緒にだけ名乗れる", family.repr()?)));
        }
        Ok(None)
    }
}

impl Notice {
    /// Why the notification target is refused: its reader picks its own lines by the first word, so a space may not split the target.
    fn refusal(&self, py: Python<'_>) -> Refusal {
        let notify = self.0.bind(py);
        let fits = match notify.cast::<PyString>() {
            Ok(text) => is_text_up_to(notify, TASK_NOTIFY_MAX_LENGTH)? && !text.to_string_lossy().contains(is_space),
            Err(_) => notify.is_none(),
        };
        if fits {
            return Ok(None);
        }
        Ok(Some(format!("notify は空白を持たない {TASK_NOTIFY_MAX_LENGTH} 字までの文字列(終わりの知らせ先): {}", notify.repr()?)))
    }
}

impl QueueWait {
    /// Why the limit on the wait in the queue is refused: it is a number of seconds in range, or left out.
    fn refusal(&self, py: Python<'_>) -> Refusal {
        count_refusal(self.0.bind(py), "queueLimitSeconds", TASK_QUEUE_LIMIT_MAX_SECONDS, "queued のまま待ってよい秒")
    }
}

/// Whether `value` is a text of at most `most` characters.
fn is_text_up_to(value: &Bound<'_, PyAny>, most: usize) -> PyResult<bool> {
    Ok(value.is_instance_of::<PyString>() && value.len()? <= most)
}

/// Whether Python calls `c` a space: the separators U+001C to U+001F are spaces there and not in Rust.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// The refusal that starts with `rule`, unless `value` is a truth value or left out.
fn flag_refusal(value: &Bound<'_, PyAny>, rule: &str) -> Refusal {
    if value.is_none() || value.is_instance_of::<PyBool>() {
        return Ok(None);
    }
    Ok(Some(format!("{rule}: {}", value.repr()?)))
}

/// The refusal of the field `name`, unless `value` is an integer from 1 to `most` or left out.
fn count_refusal(value: &Bound<'_, PyAny>, name: &str, most: i64, meaning: &str) -> Refusal {
    if value.is_none() || FieldValue(value).is_count(Some(most))? {
        return Ok(None);
    }
    Ok(Some(format!("{name} は 1 以上 {most} 以下の整数({meaning}): {}", value.repr()?)))
}

/// Why the claimed order of placing is refused, or `None` when it is left out or an integer.
#[pyfunction]
pub fn task_priority_refusal(value: &Bound<'_, PyAny>) -> PyResult<Option<String>> {
    if value.is_none() || FieldValue(value).is_integer() {
        return Ok(None);
    }
    Ok(Some(format!("priority は整数(大きいほど先に置く・負 = 背景の仕事): {}", value.repr()?)))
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

#[cfg(test)]
mod tests {
    use super::is_space;

    #[test]
    fn the_separators_that_python_calls_spaces_are_spaces() {
        assert!(['\u{1c}', '\u{1f}', '\u{85}', '\u{3000}', ' '].into_iter().all(is_space));
        assert!(!['\u{1b}', '\u{200b}', 'a'].into_iter().any(is_space));
    }
}
