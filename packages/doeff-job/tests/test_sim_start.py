"""The simulated host's answer for a job row: a binary row is left alone with a reason that names the row; a Program row is started.

The decision is Rust (doeff_job.sim_start_refusal); the host in doeff-cluster's simulation only asks and carries the answer out.
"""

from doeff_job import BinarySpec, JobSpec, sim_program_path, sim_start_refusal

SHA = "b" * 64
REF = "registry.example/jobs"


def binary_spec(name: str = "tool") -> JobSpec:
    return JobSpec(name, "doeff_job_binary", ("--port", "80"), "rev1", binary=BinarySpec("oci", REF, SHA))


def test_a_program_row_is_started() -> None:
    assert sim_start_refusal(JobSpec("svc", "sleeper", (), "rev1", program="a" * 64, versions=(("doeff", "1.0"),))) is None


def test_a_row_without_a_program_or_a_binary_is_left_to_the_host_as_before() -> None:
    assert sim_start_refusal(JobSpec("svc", "sleeper", (), "rev1")) is None


def test_a_binary_row_is_not_started_and_the_reason_names_the_row_and_the_executable() -> None:
    reason = sim_start_refusal(binary_spec())
    assert reason is not None
    assert "job tool" in reason and REF in reason and SHA in reason


def test_a_spec_cannot_be_built_without_a_name_so_the_empty_name_answer_is_the_rust_unit_tests_only() -> None:
    # the answer for an empty name is pinned by the Rust unit tests (declaration.rs, sim_start_tests); a JobSpec refuses an empty name before it gets here
    import pytest

    with pytest.raises(ValueError):
        JobSpec("", "sleeper", (), "rev1")


def test_a_program_has_its_cache_file_path_and_a_row_without_one_has_none() -> None:
    assert sim_program_path("a" * 64) == "/sim/programs/" + "a" * 64 + ".json"
    assert sim_program_path(None) == ""
