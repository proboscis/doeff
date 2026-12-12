//! Where a Program job's packed Program is cached, for the worker and for the simulated host.
//!
//! The file is named by the Program's key (`<sha>.json`). The worker keeps it under its Program directory (a `pathlib.Path` of Python, so the path
//! functions join through the directory's own `/`); the simulated host gives the same file name under a fixed directory of its simulated machine.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::job_spec::JobSpec;

/// The name of the cache file of the packed Program whose key is `sha`.
fn file_name_of(sha: &str) -> String {
    format!("{sha}.json")
}

/// The path `name` under the Program directory, joined through the directory's own `/` so that a `Path` stays a `Path`.
fn under<'py>(program_dir: &Bound<'py, PyAny>, name: String) -> PyResult<Bound<'py, PyAny>> {
    program_dir.call_method1("__truediv__", (name,))
}

/// The cache file of a packed Program, by the Program's key under the worker's Program directory.
#[pyfunction]
pub fn program_file<'py>(program_dir: &Bound<'py, PyAny>, sha: &str) -> PyResult<Bound<'py, PyAny>> {
    under(program_dir, file_name_of(sha))
}

/// Where a Program job's cache file is, relative to the Program directory: `<digest of the versions>/<sha>.json`. The digest is the first 16 hex digits of
/// the sha256 of the compact JSON of the ordered `[name, version]` pairs, so the same Program declared at another version is another file.
#[pyfunction]
pub fn spec_program_name(spec: &Bound<'_, JobSpec>) -> PyResult<String> {
    let s = spec.get();
    let program = s.program.as_deref().ok_or_else(|| PyValueError::new_err("the job has no Program"))?;
    let versions = s.versions.as_ref().ok_or_else(|| PyValueError::new_err("the Program job has no versions"))?;
    let pairs: Vec<Value> = versions.iter().map(|(k, v)| Value::Array(vec![Value::String(k.clone()), Value::String(v.clone())])).collect();
    let canonical = serde_json::to_string(&Value::Array(pairs)).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let digest = Sha256::digest(canonical.as_bytes());
    let hex: String = digest.iter().take(8).map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{hex}/{}", file_name_of(program)))
}

/// The path of a Program job's cache file under the worker's Program directory.
#[pyfunction]
pub fn spec_program_file<'py>(program_dir: &Bound<'py, PyAny>, spec: &Bound<'py, JobSpec>) -> PyResult<Bound<'py, PyAny>> {
    under(program_dir, spec_program_name(spec)?)
}

/// The path the simulated host gives a Program job's packed Program (the file name of the worker's cache file, under a fixed directory of the simulated
/// machine). A row without a Program has no path (the empty string). A record header can read the key from it because the name has the worker's shape.
#[pyfunction]
#[must_use]
pub fn sim_program_path(sha: Option<&str>) -> String {
    sha.map_or_else(String::new, |sha| format!("/sim/programs/{}", file_name_of(sha)))
}

#[cfg(test)]
mod tests {
    use super::sim_program_path;

    #[test]
    fn a_program_has_its_cache_file_path_and_a_row_without_one_has_none() {
        assert_eq!(sim_program_path(Some("abc")), "/sim/programs/abc.json");
        assert_eq!(sim_program_path(None), "");
    }
}
