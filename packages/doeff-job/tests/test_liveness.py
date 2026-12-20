"""The readiness field livenessSeconds.

A handoff service may declare how long a process that was once counted Ready may go without reporting ready before it is replaced (like
Kubernetes' livenessProbe, read from the readiness reports the service already sends). The coordinator reads the seconds from the declared
readiness; this module only accepts the field and checks its form.
"""
import _stand_ins  # noqa: F401  (importing it registers the stand-ins once)
from doeff_job import READINESS_KEYS, readiness_refusal


def test_liveness_seconds_is_a_readiness_field_a_handoff_service_may_write() -> None:
    assert "livenessSeconds" in READINESS_KEYS
    assert readiness_refusal({"windowSeconds": 120, "livenessSeconds": 180}, "handoff") is None
    assert readiness_refusal({"windowSeconds": 120, "livenessSeconds": 1.5}, "handoff") is None


def test_liveness_seconds_must_be_a_positive_number_and_belongs_to_a_handoff_service() -> None:
    not_positive = readiness_refusal({"windowSeconds": 120, "livenessSeconds": 0}, "handoff")
    assert not_positive is not None and "livenessSeconds" in not_positive
    not_handoff = readiness_refusal({"windowSeconds": 120, "livenessSeconds": 180}, "recreate")
    assert not_handoff is not None and "livenessSeconds" in not_handoff and "recreate" in not_handoff
