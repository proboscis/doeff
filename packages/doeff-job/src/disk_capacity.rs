//! The word a worker reports for the room on the disk its environments share.

use pyo3::prelude::*;

/// The room above the floor where a worker says `near`: about four hours before the disk of a busy worker reaches the floor.
const NEAR_MARGIN_BYTES: i64 = 20_000_000_000;
/// The room above the `near` line a worker needs to say `ok` again: a snapshot that expires and an environment that is made move the free space by about
/// 1 GB, and each return to `ok` made the readers of the word open a new alert.
const NEAR_RETURN_BYTES: i64 = 2_000_000_000;

/// The word for `free` bytes over the floor `min_free`, given the word reported before (`None` = none yet).
///
/// `exhausted` is below the floor, where no preparation starts. `near` is a warning only. A worker without a floor (0) says `ok`.
#[pyfunction]
pub fn env_capacity(free: i64, min_free: i64, named: Option<&str>) -> &'static str {
    let line = min_free + NEAR_MARGIN_BYTES;
    let holding = named != Some("ok") && free < line + NEAR_RETURN_BYTES;
    if free < min_free {
        "exhausted"
    } else if min_free > 0 && (free < line || holding) {
        "near"
    } else {
        "ok"
    }
}

/// Adds the contents of this module to the Python module.
pub fn add_to(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("NEAR_MARGIN_BYTES", NEAR_MARGIN_BYTES)?;
    m.add("NEAR_RETURN_BYTES", NEAR_RETURN_BYTES)?;
    m.add_function(wrap_pyfunction!(env_capacity, m)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_leaves_near_only_above_the_return_line() {
        let line = 100 + NEAR_MARGIN_BYTES;
        assert_eq!([env_capacity(99, 100, Some("ok")), env_capacity(100, 100, Some("ok")), env_capacity(line, 100, Some("ok"))], ["exhausted", "near", "ok"]);
        assert_eq!([env_capacity(line, 100, None), env_capacity(line + NEAR_RETURN_BYTES, 100, Some("near"))], ["near", "ok"]);
        assert_eq!(env_capacity(0, 0, Some("near")), "ok");
    }
}
