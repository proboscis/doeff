//! The native module that doeff-cluster's Python calls (`import doeff_job`).
//!
//! It exists so the job's types and the worker's decisions — starting a job, and sweeping what the worker keeps on disk — can live in Rust and be removed
//! from Hy (rule rust-port-moves-the-blocker-to-rust).
//! It carries [`job_spec::JobSpec`] (one job's declaration) with its fingerprint `spec_hash`, its wire form ([`wire`]: the heartbeat reply's job row both ways) and the places a child's entry module can live. Built through
//! `doeff_cargo_backend.py`, put in a wheel, and imported in the doeff-cluster worker's venv (free-threaded Python 3.14t).

pub mod context;
pub mod cpu_time;
pub mod fingerprint;
pub mod hy_import;
pub mod lease;
pub mod line_child;
pub mod notice;
pub mod process_waits;
pub mod stop;

#[cfg(feature = "python")]
pub mod cgroup_memory;
#[cfg(feature = "python")]
pub mod declaration;
#[cfg(feature = "python")]
pub mod context_dict;
#[cfg(feature = "python")]
pub mod disk_capacity;
#[cfg(feature = "python")]
pub mod entry_probe;
#[cfg(feature = "python")]
pub mod group_limit;
#[cfg(feature = "python")]
pub mod job_spec;
#[cfg(feature = "python")]
pub mod launch;
#[cfg(feature = "python")]
pub mod layer_sample;
#[cfg(feature = "python")]
pub mod line_process;
#[cfg(feature = "python")]
pub mod program_blob;
#[cfg(feature = "python")]
pub mod program_cache;
#[cfg(feature = "python")]
pub mod pyjson;
#[cfg(feature = "python")]
pub mod root_estimate;
#[cfg(feature = "python")]
pub mod root_hold;
#[cfg(feature = "python")]
pub mod root_info;
#[cfg(feature = "python")]
pub mod root_sweep;
#[cfg(feature = "python")]
pub mod runtime_env;
#[cfg(feature = "python")]
pub mod task_claims;
#[cfg(feature = "python")]
pub mod service_build;
#[cfg(feature = "python")]
pub mod store_sweep;
#[cfg(feature = "python")]
pub mod sim_host;
#[cfg(feature = "python")]
pub mod warm_room;
#[cfg(feature = "python")]
pub mod wire;

#[cfg(feature = "python")]
use pyo3::prelude::*;
#[cfg(feature = "python")]
use pyo3::types::PyTuple;

/// The version of this crate, from Cargo.toml (the same string the wheel carries).
pub fn crate_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Return the version string of the native module.
#[cfg(feature = "python")]
#[pyfunction]
fn version() -> &'static str {
    crate_version()
}

// gil_used = false: the classes hold only immutable data (the fingerprint is set once), so a free-threaded interpreter keeps running without the GIL
// after this import.
#[cfg(feature = "python")]
#[pymodule(gil_used = false)]
fn doeff_job(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(version, m)?)?;
    m.add_function(wrap_pyfunction!(hy_import::hy_import_forms, m)?)?;
    m.add_function(wrap_pyfunction!(process_waits::process_waits, m)?)?;
    m.add_function(wrap_pyfunction!(job_spec::spec_hash, m)?)?;
    m.add_function(wrap_pyfunction!(job_spec::set_default_handover, m)?)?;
    m.add_function(wrap_pyfunction!(wire::spec_json, m)?)?;
    m.add_function(wrap_pyfunction!(wire::declared_job_spec, m)?)?;
    m.add_function(wrap_pyfunction!(wire::cpu_share_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(wire::warm_floor_refusal, m)?)?;
    m.add("DeclaredReplyMalformed", m.py().get_type::<wire::DeclaredReplyMalformed>())?;
    m.add_function(wrap_pyfunction!(declaration::set_body_invalid, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::spec_of_declaration, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::program_row_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::binary_row_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(sim_host::sim_start_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(program_cache::sim_program_path, m)?)?;
    m.add_function(wrap_pyfunction!(entry_probe::probed_job, m)?)?;
    m.add_function(wrap_pyfunction!(entry_probe::probe_refusal, m)?)?;
    m.add("PROBE_ARGS", PyTuple::new(m.py(), entry_probe::PROBE_ARGS)?)?;
    m.add_function(wrap_pyfunction!(declaration::raw_entry_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::identity_hash, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::declared_runtime_env, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::optional_text_field, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::environ_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::task_environ_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::child_environ_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::env_var_name_problem, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::environ_pairs, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::content_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::is_text_map, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::retired_lifetime_ms, m)?)?;
    m.add_function(wrap_pyfunction!(declaration::retired_limit_of, m)?)?;
    m.add_function(wrap_pyfunction!(launch::entry_place_of_marker, m)?)?;
    m.add_function(wrap_pyfunction!(launch::child_entry_place, m)?)?;
    m.add_function(wrap_pyfunction!(launch::env_project_dir, m)?)?;
    m.add_function(wrap_pyfunction!(launch::venv_of_marker, m)?)?;
    m.add_function(wrap_pyfunction!(launch::project_hy, m)?)?;
    m.add_function(wrap_pyfunction!(launch::uv_run_environ, m)?)?;
    m.add_function(wrap_pyfunction!(launch::child_environment, m)?)?;
    m.add_function(wrap_pyfunction!(launch::child_environ_names, m)?)?;
    m.add_function(wrap_pyfunction!(program_cache::program_file, m)?)?;
    m.add_function(wrap_pyfunction!(program_blob::program_file_text, m)?)?;
    m.add_function(wrap_pyfunction!(program_cache::spec_program_name, m)?)?;
    m.add_function(wrap_pyfunction!(program_cache::spec_program_file, m)?)?;
    m.add_function(wrap_pyfunction!(launch::outlives_worker, m)?)?;
    m.add_function(wrap_pyfunction!(launch::orphan_seconds_of, m)?)?;
    m.add_function(wrap_pyfunction!(launch::process_context_environ, m)?)?;
    m.add_function(wrap_pyfunction!(context_dict::worker_context_of_environ, m)?)?;
    m.add_function(wrap_pyfunction!(launch::shim_argv, m)?)?;
    m.add_function(wrap_pyfunction!(launch::job_launch, m)?)?;
    m.add_function(wrap_pyfunction!(launch::launch_refusal, m)?)?;
    m.add_class::<launch::JobLaunch>()?;
    launch::add_constants(m)?;
    line_process::add_to(m)?;
    m.add("NOTICE_ENV", notice::NOTICE_ENV)?;
    m.add("RETIREMENT_HOLD", lease::RETIREMENT_HOLD)?;
    m.add("RETIREMENT_HOLD_PERMITS", lease::RETIREMENT_HOLD_PERMITS)?;
    m.add("STOP_GRACE_MS", stop::STOP_GRACE_MS)?;
    m.add_function(wrap_pyfunction!(service_build::memory_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::single_host_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::idle_budget_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::environ_number, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::readiness_environ_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::readiness_from_environ, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::readiness_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::capability_refusal, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::capabilities_of, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::job_check, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::declaration_rows, m)?)?;
    m.add_function(wrap_pyfunction!(service_build::binary_declaration_row, m)?)?;
    m.add("REPLICAS_VALUES", PyTuple::new(m.py(), service_build::REPLICAS_VALUES)?)?;
    m.add("UPDATE_FORMS", PyTuple::new(m.py(), service_build::UPDATE_FORMS)?)?;
    m.add("READINESS_KEYS", PyTuple::new(m.py(), service_build::READINESS_KEYS)?)?;
    cgroup_memory::add_to(m)?;
    disk_capacity::add_to(m)?;
    layer_sample::add_to(m)?;
    warm_room::add_to(m)?;
    root_estimate::add_to(m)?;
    root_hold::add_to(m)?;
    root_info::add_to(m)?;
    root_sweep::add_to(m)?;
    runtime_env::add_to(m)?;
    store_sweep::add_to(m)?;
    m.add_class::<job_spec::JobSpec>()?;
    m.add_class::<job_spec::BinarySpec>()?;
    group_limit::add_to(m)?;
    task_claims::add_to(m)?;
    m.add("CHILD_ENTRY_PLACES", PyTuple::new(m.py(), fingerprint::CHILD_ENTRY_PLACES)?)?;
    m.add("LEGACY_ENTRY_PLACE", fingerprint::LEGACY_ENTRY_PLACE)?;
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
