//! The native module that doeff-cluster's Python calls (`import doeff_job`).
//!
//! It exists so the job's types and the decisions that start a job can live in Rust and be removed from Hy (rule rust-port-moves-the-blocker-to-rust).
//! For now it carries one function, [`version`], which proves the whole path: a cdylib built through `doeff_cargo_backend.py`, put in a wheel, and imported
//! in the doeff-cluster worker's venv (free-threaded Python 3.14t).

use pyo3::prelude::*;

/// The version of this crate, from Cargo.toml (the same string the wheel carries).
pub fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Return the version string of the native module.
#[pyfunction]
fn version() -> &'static str {
    crate_version()
}

// gil_used = false: no state is shared between calls, so a free-threaded interpreter keeps running without the GIL after this import.
#[pymodule(gil_used = false)]
fn doeff_job(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(version, m)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::crate_version;

    #[test]
    fn version_is_the_cargo_package_version() {
        assert_eq!(crate_version(), "0.1.0");
    }
}
