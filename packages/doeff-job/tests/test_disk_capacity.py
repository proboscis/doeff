"""The word a worker reports for its disk, as Python asks for it."""

import doeff_job


def test_the_word_for_the_disk_warns_before_the_floor() -> None:
    """A worker leaves `near` later than it enters it."""
    line = 100 + doeff_job.NEAR_MARGIN_BYTES
    assert [doeff_job.env_capacity(free, 100, "ok") for free in (99, line - 1, line)] == ["exhausted", "near", "ok"]
    assert doeff_job.env_capacity(line + doeff_job.NEAR_RETURN_BYTES - 1, 100, "near") == "near"
