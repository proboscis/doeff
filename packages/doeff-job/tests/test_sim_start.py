"""The simulated host's answer for a job row: a binary row is left alone with a reason that names the row; a Program row is started.

The decision is Rust (doeff_job.sim_start_refusal); the host in doeff-cluster's simulation only asks and carries the answer out.
"""

from doeff_job import BinarySpec, JobSpec, sim_start_refusal

SHA = "b" * 64
REF = "registry.example/jobs"


def binary_spec(name: str = "tool") -> JobSpec:
    return JobSpec(name, "doeff_job_binary", ("--port", "80"), "rev1", binary=BinarySpec("oci", REF, SHA))


def test_a_program_row_is_started() -> None:
    assert sim_start_refusal(JobSpec("svc", "sleeper", (), "rev1", program="a" * 64)) is None


def test_a_row_without_a_program_or_a_binary_is_left_to_the_host_as_before() -> None:
    assert sim_start_refusal(JobSpec("svc", "sleeper", (), "rev1")) is None


def test_a_binary_row_is_not_started_and_the_reason_names_the_row_and_the_executable() -> None:
    reason = sim_start_refusal(binary_spec())
    assert reason is not None
    assert "job tool" in reason and REF in reason and SHA in reason


def test_a_row_with_no_name_is_refused() -> None:
    assert sim_start_refusal(JobSpec("", "sleeper", (), "rev1")) is not None
    assert sim_start_refusal(binary_spec("")) is not None
