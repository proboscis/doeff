"""The readiness field livenessSeconds and the spec field lapsed_instance.

A Ready-counted process that stops reporting ready for `livenessSeconds` is named by the coordinator in the spec's `lapsed_instance`; the worker
retires that process without waiting for it to end (a process stuck in uninterruptible I/O does not end on exit) and starts the same spec again.
"""
import json

import _stand_ins  # noqa: F401  (importing it registers the stand-ins once)
from doeff_job import JobSpec, READINESS_KEYS, declared_job_spec, readiness_refusal, spec_json


def spec(**fields: object) -> JobSpec:
    return JobSpec("svc", "doeff_cluster._worker.entry.job_entry", ("service", "--x"), "rev1", **({"peak_mib": 200} | fields))  # type: ignore[arg-type]


def test_liveness_seconds_is_a_readiness_field_a_handoff_service_may_write() -> None:
    assert "livenessSeconds" in READINESS_KEYS
    assert readiness_refusal({"windowSeconds": 120, "livenessSeconds": 180}, "handoff") is None


def test_liveness_seconds_must_be_a_positive_number_and_belongs_to_a_handoff_service() -> None:
    not_positive = readiness_refusal({"windowSeconds": 120, "livenessSeconds": 0}, "handoff")
    assert not_positive is not None and "livenessSeconds" in not_positive
    not_handoff = readiness_refusal({"windowSeconds": 120, "livenessSeconds": 180}, "recreate")
    assert not_handoff is not None and "livenessSeconds" in not_handoff and "recreate" in not_handoff


def test_the_lapsed_instance_does_not_change_the_fingerprint() -> None:
    plain = spec(handoff=True)
    lapsed = spec(handoff=True, lapsed_instance="g-7")
    assert lapsed.lapsed_instance == "g-7" and plain.lapsed_instance is None
    assert plain.fingerprint == lapsed.fingerprint and plain == lapsed
    assert plain.replace(lapsed_instance="g-7").lapsed_instance == "g-7"


def test_the_lapsed_instance_rides_the_row_of_a_handoff_job_and_reads_back() -> None:
    row = spec_json(spec(handoff=True, ready_instance="g-7", lapsed_instance="g-7"), True)
    assert row["lapsedInstance"] == "g-7"
    assert "lapsedInstance" not in spec_json(spec(handoff=True), True)
    assert "lapsedInstance" not in spec_json(spec(lapsed_instance="g-7"), True)
    back = declared_job_spec(json.loads(json.dumps(row)), False)
    assert back.lapsed_instance == "g-7"
    assert declared_job_spec(json.loads(json.dumps(spec_json(spec(handoff=True), True))), False).lapsed_instance is None
