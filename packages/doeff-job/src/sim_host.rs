//! The simulated host's answer for a job row that it does not start.
//!
//! The simulation reads a declaration and runs Program rows on a virtual clock. The decision is here (not in the host's Hy) so the host only asks and
//! carries the answer out (rule rust-port-moves-the-blocker-to-rust).

use pyo3::prelude::*;

use crate::job_spec::JobSpec;

/// Why the simulated host does not start a job's row (`None` when it starts it). The simulation reads a declaration and runs Program rows on a virtual
/// clock; a row that declares a Rust executable (`binary`) has no Program to run and no real process to start, so the simulated host starts nothing
/// for it and says which row it left alone and why. A row with no name cannot be told apart in the log, so it is refused as well.
#[must_use]
pub fn sim_start_refusal_of(name: &str, binary: Option<(&str, &str)>) -> Option<String> {
    if name.is_empty() {
        return Some("a job row has no name: the simulated host starts nothing for it".to_string());
    }
    binary.map(|(reference, sha256)| {
        format!(
            "job {name}: a binary row is not started by the simulated host (it declares {reference} sha256 {sha256}); the simulation reads the declaration only"
        )
    })
}

/// [`sim_start_refusal_of`] for a [`JobSpec`]: the simulated host's answer for this row.
#[pyfunction]
pub fn sim_start_refusal(spec: &JobSpec) -> Option<String> {
    sim_start_refusal_of(&spec.name, spec.binary.as_ref().map(|b| (b.ref_.as_str(), b.sha256.as_str())))
}

#[cfg(test)]
mod tests {
    use super::sim_start_refusal_of;

    #[test]
    fn a_program_row_is_started() {
        assert_eq!(sim_start_refusal_of("svc", None), None);
    }

    #[test]
    fn a_binary_row_is_not_started_and_the_reason_names_the_row_and_the_executable() {
        let reason = sim_start_refusal_of("tool", Some(("registry.example/jobs", "bb"))).unwrap();
        assert!(reason.contains("job tool"), "{reason}");
        assert!(reason.contains("registry.example/jobs") && reason.contains("sha256 bb"), "{reason}");
    }

    #[test]
    fn a_row_with_no_name_is_refused_whether_or_not_it_is_a_binary() {
        assert!(sim_start_refusal_of("", None).is_some());
        assert!(sim_start_refusal_of("", Some(("r", "s"))).is_some());
    }
}
