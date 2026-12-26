//! What the next root of a project will need, judged from the project's earlier roots.

use pyo3::prelude::*;

use crate::root_info::Root;

/// The disk size of a root whose project has none yet: the largest first root measured, rounded up.
const DEFAULT_ROOT_BYTES: i64 = 256 * 1024 * 1024;
/// The peak memory of a preparation whose project has no measured one.
const DEFAULT_BUILD_MEMORY_BYTES: i64 = 512 * 1024 * 1024;

/// The roots of `project` a worker made, the latest completed first (by key at the same time).
fn latest_of<'a>(roots: &'a [Root], project: &str) -> Vec<&'a Root> {
    let mut latest: Vec<&Root> = roots.iter().filter(|root| root.owned && root.project == project).collect();
    latest.sort_by(|a, b| b.made_ms.cmp(&a.made_ms).then_with(|| a.key.cmp(&b.key)));
    latest
}

/// The disk bytes the next root of `project` will take: those of its latest root, or [`DEFAULT_ROOT_BYTES`].
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn root_estimate(roots: Vec<Root>, project: &str) -> i64 {
    latest_of(&roots, project).first().map_or(DEFAULT_ROOT_BYTES, |root| root.bytes)
}

/// The peak memory of the next preparation of `project`: its latest measured one, or [`DEFAULT_BUILD_MEMORY_BYTES`].
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn build_memory_estimate(roots: Vec<Root>, project: &str) -> i64 {
    latest_of(&roots, project).iter().find_map(|root| root.build_memory_bytes).unwrap_or(DEFAULT_BUILD_MEMORY_BYTES)
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("DEFAULT_ROOT_BYTES", DEFAULT_ROOT_BYTES)?;
    m.add("DEFAULT_BUILD_MEMORY_BYTES", DEFAULT_BUILD_MEMORY_BYTES)?;
    m.add_function(wrap_pyfunction!(root_estimate, m)?)?;
    m.add_function(wrap_pyfunction!(build_memory_estimate, m)?)
}
