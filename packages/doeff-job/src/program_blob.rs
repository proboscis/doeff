//! The text of a Program's cache file.

use pyo3::prelude::*;
use pyo3::types::PyDict;

/// The text of a cache file: what the child's entry reads, `{"blob": ..., "versions": ...}`.
#[pyfunction]
pub fn program_file_text<'py>(py: Python<'py>, blob: &str, versions: &Bound<'py, PyAny>) -> PyResult<String> {
    let dict = PyDict::new(py);
    dict.set_item("blob", blob)?;
    dict.set_item("versions", versions)?;
    py.import("json")?.call_method1("dumps", (dict,))?.extract()
}
