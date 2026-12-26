//! Whether a worker has the room to prepare an environment ahead of its job.
//!
//! A preparation ahead of time is refused before it starts when the disk, the limit on the roots together, or the memory would not hold it: once started
//! on a full disk it stopped the worker for minutes. The preparation of a declared job is never refused here.

use pyo3::prelude::*;

use crate::cgroup_memory::{LayerMemoryUse, MemoryReading, MemoryUse};

/// The share of a memory limit a preparation may fill. The watch outside a container kills at 0.8 of it, so a preparation that starts must end below.
const MEMORY_ROOM_RATIO: f64 = 0.75;

/// The shared disk: its free bytes and the floor below which nothing is prepared.
#[pyclass(frozen, from_py_object, module = "doeff_job")]
#[derive(Clone)]
pub struct DiskRoom {
    free: i64,
    min_free: i64,
}

#[pymethods]
impl DiskRoom {
    /// A disk with `free` bytes over the floor `min_free`.
    #[new]
    fn new(free: i64, min_free: i64) -> Self {
        Self { free, min_free }
    }

    /// Why a root of `root_bytes` does not fit, or `None` when it does.
    fn refusal(&self, root_bytes: i64) -> Option<RoomRefusal> {
        let detail = || {
            format!("先の組みを断った: 共有の disk の空き {} byte < 空きの最低 {} byte + root 1 つの見積もり {root_bytes} byte", self.free, self.min_free)
        };
        (self.free < self.min_free + root_bytes).then(|| RoomRefusal { kind: "no-disk-room", detail: detail() })
    }
}

/// The roots a worker keeps, measured together against their limit (bytes).
#[pyclass(frozen, from_py_object, module = "doeff_job")]
#[derive(Clone)]
pub struct RootsRoom {
    total: i64,
    /// What a sweep can free of the total.
    reclaimable: i64,
    cap: i64,
    /// The line that names the roots a sweep cannot remove.
    held: String,
}

#[pymethods]
impl RootsRoom {
    /// Roots of `total` bytes under the limit `cap`, of which a sweep can free `reclaimable`.
    #[new]
    #[pyo3(signature = (total, reclaimable, cap, held = String::new()))]
    fn new(total: i64, reclaimable: i64, cap: i64, held: String) -> Self {
        Self { total, reclaimable, cap, held }
    }

    /// Why a root of `root_bytes` does not fit, or `None` when it does.
    fn refusal(&self, root_bytes: i64) -> Option<RoomRefusal> {
        let detail = || {
            let held = if self.held.is_empty() { String::new() } else { format!(" [外れない root: {}]", self.held) };
            let Self { total, reclaimable, cap, .. } = self;
            format!("先の組みを断った: roots の合計 {total} byte + root 1 つの見積もり {root_bytes} byte − 掃除で空けられる {reclaimable} byte > 上限 {cap} byte{held}")
        };
        (self.total + root_bytes - self.reclaimable > self.cap).then(|| RoomRefusal { kind: "over-roots-cap", detail: detail() })
    }
}

/// Why a preparation does not start.
#[pyclass(frozen, get_all, eq, skip_from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomRefusal {
    /// The word of the failure its asker gets.
    kind: &'static str,
    /// The sentence with the numbers.
    detail: String,
}

/// The bytes to set aside in a layer of `limit` bytes for a preparation that peaks at `peak`: never more than [`MEMORY_ROOM_RATIO`] of the layer.
///
/// A peak measured on a container holds what else ran at the time and stays the latest measure, so uncut it refused every preparation on an idle layer.
#[pyfunction]
#[pyo3(signature = (peak, limit))]
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn layer_need(peak: i64, limit: Option<i64>) -> i64 {
    limit.map_or(peak, |limit| peak.min((limit as f64 * MEMORY_ROOM_RATIO) as i64))
}

/// Why a preparation that peaks at `peak` does not fit the memory, or `None` when it does or when the memory could not be measured.
#[allow(clippy::cast_precision_loss)]
fn memory_refusal(memory: &MemoryReading, peak: i64) -> Option<RoomRefusal> {
    let detail = match *memory {
        MemoryReading::Layer(LayerMemoryUse { unreclaimable, limit }) => {
            let need = layer_need(peak, Some(limit));
            (unreclaimable + need > limit).then(|| {
                format!("先の組みを断った: 層の回収できない使い {unreclaimable} byte + 組みの山の見積もり {need} byte > 層の memory.max {limit} byte")
            })
        }
        MemoryReading::Container(MemoryUse { current, limit }) => ((current + peak) as f64 > limit as f64 * MEMORY_ROOM_RATIO).then(|| {
            format!("先の組みを断った: memory.current {current} byte + 組みの山の見積もり {peak} byte > memory.max {limit} byte × {MEMORY_ROOM_RATIO}")
        }),
        MemoryReading::Unread(_) => None,
    };
    detail.map(|detail| RoomRefusal { kind: "no-memory-room", detail })
}

/// Why a root of `root_bytes` whose preparation peaks at `peak` is not prepared ahead of its job, or `None` when there is room.
///
/// The disk is judged first, then the roots together (`None` = not counted yet, not judged), then the memory.
#[pyfunction]
#[pyo3(signature = (disk, roots, root_bytes, memory, peak))]
#[allow(clippy::needless_pass_by_value)]
pub fn warm_refusal(disk: DiskRoom, roots: Option<RootsRoom>, root_bytes: i64, memory: MemoryReading, peak: i64) -> Option<RoomRefusal> {
    disk.refusal(root_bytes).or_else(|| roots?.refusal(root_bytes)).or_else(|| memory_refusal(&memory, peak))
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<DiskRoom>()?;
    m.add_class::<RootsRoom>()?;
    m.add_class::<RoomRefusal>()?;
    m.add_function(wrap_pyfunction!(layer_need, m)?)?;
    m.add_function(wrap_pyfunction!(warm_refusal, m)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cgroup_memory::MemoryUnread;

    fn kind(disk: (i64, i64), roots: Option<RootsRoom>, memory: MemoryReading, peak: i64) -> Option<&'static str> {
        warm_refusal(DiskRoom::new(disk.0, disk.1), roots, 10, memory, peak).map(|refusal| refusal.kind)
    }

    fn unread() -> MemoryReading {
        MemoryReading::Unread(MemoryUnread { reason: String::new() })
    }

    #[test]
    fn room_up_to_the_very_line_is_enough() {
        let roots = |total| Some(RootsRoom::new(total, 5, 100, String::new()));
        assert_eq!((kind((30, 20), roots(95), unread(), 0), kind((29, 20), roots(95), unread(), 0)), (None, Some("no-disk-room")));
        assert_eq!((kind((30, 20), roots(96), unread(), 0), kind((30, 20), None, unread(), 0)), (Some("over-roots-cap"), None));
    }

    #[test]
    fn a_layer_with_a_quarter_free_takes_any_peak_and_a_container_does_not() {
        let layer = |unreclaimable| MemoryReading::Layer(LayerMemoryUse { unreclaimable, limit: 100 });
        assert_eq!((kind((30, 20), None, layer(25), 1000), kind((30, 20), None, layer(26), 1000)), (None, Some("no-memory-room")));
        let container = |current| MemoryReading::Container(MemoryUse { current, limit: 100 });
        assert_eq!((kind((30, 20), None, container(25), 50), kind((30, 20), None, container(26), 50)), (None, Some("no-memory-room")));
    }
}
