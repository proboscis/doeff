//! What the memory files of a cgroup (v2) say: the use and the limit of a container, or of the layer a worker prepares environments in.
//!
//! The worker reads the files and passes their contents, `None` for a file it could not read. A reading that failed is its own type with the reason and
//! no size, so a caller cannot take it for a use of 0 bytes.

use pyo3::prelude::*;
use pyo3::types::PyString;

/// The memory of a worker's container: `memory.current` and `memory.max` (bytes).
#[pyclass(frozen, get_all, eq, from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryUse {
    pub(crate) current: i64,
    pub(crate) limit: i64,
}

#[pymethods]
impl MemoryUse {
    /// A reading of `current` bytes under `limit`.
    #[new]
    fn new(current: i64, limit: i64) -> Self {
        Self { current, limit }
    }
}

/// The memory of the cgroup layer preparations run in: the bytes the kernel cannot reclaim, under `memory.max`.
#[pyclass(frozen, get_all, eq, from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerMemoryUse {
    pub(crate) unreclaimable: i64,
    pub(crate) limit: i64,
}

#[pymethods]
impl LayerMemoryUse {
    /// A reading of `unreclaimable` bytes under `limit`.
    #[new]
    fn new(unreclaimable: i64, limit: i64) -> Self {
        Self { unreclaimable, limit }
    }
}

/// Memory that could not be measured, with the reason: no cgroup v2, no file, no limit, or not a number.
#[pyclass(frozen, get_all, eq, from_py_object, module = "doeff_job")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryUnread {
    pub(crate) reason: String,
}

#[pymethods]
impl MemoryUnread {
    /// A reading that failed for `reason`.
    #[new]
    fn new(reason: String) -> Self {
        Self { reason }
    }
}

/// A reading of the memory a preparation will run in.
#[derive(FromPyObject, IntoPyObject)]
pub enum MemoryReading {
    Container(MemoryUse),
    Layer(LayerMemoryUse),
    Unread(MemoryUnread),
}

/// The number of a cgroup file, or `None` for a text of other characters than digits.
fn number(text: &str) -> Option<i64> {
    let digits = text.trim();
    digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse().ok()).flatten()
}

/// The value of the line `key` of a `memory.stat`, or the reason it has none.
fn stat_bytes(stat: &str, key: &str) -> Result<i64, String> {
    let value = |line: &str| {
        let mut parts = line.split_whitespace();
        let named = parts.next() == Some(key);
        parts.next().filter(|_| named && parts.next().is_none()).map(number)
    };
    stat.lines().find_map(value).flatten().ok_or_else(|| format!("memory.stat に {key} の行が無いか数でない"))
}

/// The bytes of a layer the kernel cannot reclaim: all but the page cache and the reclaimable slab, or the reason a line of `stat` is not read.
///
/// Both are given back under the layer's own limit when a preparation needs memory. Counting them held an idle layer full: the dentries and inodes of the
/// files a past preparation touched stay in it.
fn unreclaimable(current: i64, stat: &str) -> Result<i64, String> {
    Ok((current - stat_bytes(stat, "file")? - stat_bytes(stat, "slab_reclaimable")?).max(0))
}

/// The text of the file `name`, or the reason there is none.
fn text_of<'a>(file: Option<&'a str>, name: &str) -> Result<&'a str, String> {
    file.map(str::trim).ok_or_else(|| format!("{name} が読めない(cgroup v1 か file が無い)"))
}

/// The use and the limit two files hold, or the reason one of them is not read.
fn container(py: Python<'_>, current: Option<&str>, limit: Option<&str>) -> Result<MemoryUse, String> {
    let (now, cap) = (text_of(current, "memory.current")?, text_of(limit, "memory.max")?);
    if cap == "max" {
        return Err("memory.max が max(container の memory の上限が無い)".to_string());
    }
    let shown = |text: &str| PyString::new(py, text).repr().map_or_else(|_| text.to_string(), |repr| repr.to_string());
    let unread = || format!("memory.current {} か memory.max {} が数でない", shown(now), shown(cap));
    let (current, limit) = number(now).zip(number(cap)).ok_or_else(unread)?;
    Ok(MemoryUse { current, limit })
}

/// The reading of a container from the contents of its `memory.current` and `memory.max`.
#[pyfunction]
pub fn memory_use_of(py: Python<'_>, current: Option<&str>, limit: Option<&str>) -> MemoryReading {
    container(py, current, limit).map_or_else(|reason| MemoryReading::Unread(MemoryUnread { reason }), MemoryReading::Container)
}

/// The reading of a layer from the contents of its `memory.current`, `memory.max` and `memory.stat`.
#[pyfunction]
pub fn layer_memory_use_of(py: Python<'_>, current: Option<&str>, limit: Option<&str>, stat: Option<&str>) -> MemoryReading {
    let layer = |used: MemoryUse| {
        let stat = stat.ok_or("memory.stat が読めない(file が無い)")?;
        Ok::<_, String>(LayerMemoryUse { unreclaimable: unreclaimable(used.current, stat)?, limit: used.limit })
    };
    container(py, current, limit).and_then(layer).map_or_else(|reason| MemoryReading::Unread(MemoryUnread { reason }), MemoryReading::Layer)
}

/// The bytes of a layer the kernel cannot reclaim, or `None` when one of the two files is not read.
#[pyfunction]
pub fn layer_held(current: Option<&str>, stat: Option<&str>) -> Option<i64> {
    unreclaimable(number(current?)?, stat?).ok()
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<MemoryUse>()?;
    m.add_class::<LayerMemoryUse>()?;
    m.add_class::<MemoryUnread>()?;
    m.add_function(wrap_pyfunction!(memory_use_of, m)?)?;
    m.add_function(wrap_pyfunction!(layer_memory_use_of, m)?)?;
    m.add_function(wrap_pyfunction!(layer_held, m)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_cache_and_the_reclaimable_slab_are_not_a_use() {
        let stat = "anon 5\nfile 30\nslab_reclaimable 20\nslab 25\n";
        assert_eq!(unreclaimable(100, stat), Ok(50));
        assert_eq!(unreclaimable(40, stat), Ok(0));
        assert_eq!(layer_held(Some("100\n"), Some(stat)), Some(50));
    }

    #[test]
    fn a_file_without_the_number_is_not_read_as_zero() {
        assert!(unreclaimable(100, "file 30\n").is_err());
        assert!(unreclaimable(100, "file x\nslab_reclaimable 20\n").is_err());
        assert_eq!((layer_held(None, Some("")), layer_held(Some(""), Some("file 1\nslab_reclaimable 1")), layer_held(Some("1"), None)), (None, None, None));
    }
}
