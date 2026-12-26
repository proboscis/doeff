//! What the next root of a project will need, judged from the project's earlier roots.

use std::cmp::Ordering;

use pyo3::prelude::*;

use crate::root_info::{owned, OwnedRoot, Root};

/// The disk size of a root whose project has none yet: the largest first root measured, rounded up.
const DEFAULT_ROOT_BYTES: i64 = 256 * 1024 * 1024;
/// The peak memory of a preparation whose project has no measured one.
const DEFAULT_BUILD_MEMORY_BYTES: i64 = 512 * 1024 * 1024;

/// An entry of a worker's list of roots with the memory its preparation took.
pub struct PreparedRoot {
    root: Root,
    /// The peak memory of the preparation, when it was measured.
    build_memory_bytes: Option<i64>,
}

impl<'py> FromPyObject<'_, 'py> for PreparedRoot {
    /// The Python error of an attribute that is missing or of another type.
    type Error = PyErr;

    /// Reads a `RootInfo` as a [`Root`] and its attribute `build_memory_bytes`, or the error of the first attribute that is missing or of another type.
    fn extract(info: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        Ok(Self { root: info.extract()?, build_memory_bytes: info.getattr("build_memory_bytes")?.extract()? })
    }
}

impl PreparedRoot {
    /// The root and its measured peak, when a worker made it for `project` and measured it.
    fn measured_for(&self, project: &str) -> Option<(&OwnedRoot, i64)> {
        match (&self.root, self.build_memory_bytes) {
            (Root::Owned(root), Some(peak)) if root.project == project => Some((root, peak)),
            _ => None,
        }
    }
}

/// The order of the roots of one project, the latest completed first and by key at the same time.
fn latest_first(a: &OwnedRoot, b: &OwnedRoot) -> Ordering {
    b.made_ms.cmp(&a.made_ms).then_with(|| a.key.cmp(&b.key))
}

/// The disk bytes the next root of `project` will take: those of its latest root, or [`DEFAULT_ROOT_BYTES`].
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn root_estimate(roots: Vec<Root>, project: &str) -> i64 {
    owned(&roots).filter(|root| root.project == project).min_by(|a, b| latest_first(a, b)).map_or(DEFAULT_ROOT_BYTES, |root| root.bytes)
}

/// The peak memory of the next preparation of `project`: its latest measured one, or [`DEFAULT_BUILD_MEMORY_BYTES`].
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn build_memory_estimate(roots: Vec<PreparedRoot>, project: &str) -> i64 {
    let measured = roots.iter().filter_map(|entry| entry.measured_for(project));
    measured.min_by(|(a, _), (b, _)| latest_first(a, b)).map_or(DEFAULT_BUILD_MEMORY_BYTES, |(_, peak)| peak)
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("DEFAULT_ROOT_BYTES", DEFAULT_ROOT_BYTES)?;
    m.add("DEFAULT_BUILD_MEMORY_BYTES", DEFAULT_BUILD_MEMORY_BYTES)?;
    m.add_function(wrap_pyfunction!(root_estimate, m)?)?;
    m.add_function(wrap_pyfunction!(build_memory_estimate, m)?)
}
