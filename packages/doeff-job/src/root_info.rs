//! The environment roots a worker keeps on its disk, with the sizes read off a list of them.
//!
//! A root is the dir a worker prepares for the jobs of one declared environment. The worker lists its roots (`RootInfo` in Hy) and asks here; nothing in
//! this module touches the file system. The size of a root counts every hard link, so the sum over the roots is larger than what the disk holds, and
//! the size of a removed root can be subtracted from it.

use pyo3::prelude::*;

/// A root a worker made, as the sweep rules read it.
#[derive(FromPyObject)]
pub struct OwnedRoot {
    pub(crate) key: String,
    pub(crate) project: String,
    /// When the root was completed (epoch ms; 0 = unreadable).
    pub(crate) made_ms: i64,
    pub(crate) last_used_ms: i64,
    pub(crate) bytes: i64,
}

/// One entry of a worker's list of roots, told apart once where the list enters this crate.
pub enum Root {
    Owned(OwnedRoot),
    /// A dir no worker made: it is never counted or removed, only named as one that stays.
    Strange { key: String, bytes: i64 },
}

impl<'py> FromPyObject<'_, 'py> for Root {
    /// The Python error of an attribute that is missing or of another type.
    type Error = PyErr;

    /// Reads a `RootInfo` by its attribute `owned`, or the error of the first attribute that is missing or of another type.
    fn extract(info: Borrowed<'_, 'py, PyAny>) -> PyResult<Self> {
        if info.getattr("owned")?.extract()? {
            info.extract().map(Self::Owned)
        } else {
            Ok(Self::Strange { key: info.getattr("key")?.extract()?, bytes: info.getattr("bytes")?.extract()? })
        }
    }
}

/// The roots a worker made.
pub(crate) fn owned(roots: &[Root]) -> impl Iterator<Item = &OwnedRoot> {
    roots.iter().filter_map(|root| match root {
        Root::Owned(root) => Some(root),
        Root::Strange { .. } => None,
    })
}

/// The bytes of the roots a worker made, for the rules of this crate.
pub(crate) fn owned_bytes(roots: &[Root]) -> i64 {
    owned(roots).map(|root| root.bytes).sum()
}

/// The bytes of the roots a worker made.
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn roots_bytes(roots: Vec<Root>) -> i64 {
    owned_bytes(&roots)
}

/// The size to reuse for the root `key` completed at `made_ms`, or `None` when its tree must be walked.
///
/// A root is walked once after it is complete: later only the `.pyc` files of its jobs are added (0.03 to 2.5% of a root), and a walk reads tens of
/// thousands of inodes. A root prepared again has another completion time; a size of 0 means the earlier walk failed.
#[pyfunction]
#[allow(clippy::needless_pass_by_value)]
pub fn kept_bytes(known: Vec<Root>, key: &str, made_ms: i64) -> Option<i64> {
    let same = |root: &&OwnedRoot| root.key == key && root.made_ms == made_ms && root.bytes > 0;
    owned(&known).find(same).filter(|_| made_ms > 0).map(|root| root.bytes)
}

/// Adds the functions of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(roots_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(kept_bytes, m)?)
}
