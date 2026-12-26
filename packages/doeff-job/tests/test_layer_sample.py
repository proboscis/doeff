"""The file that carries a layer's readings from the worker to a preparation."""

import doeff_job


def test_a_sample_goes_through_the_file_the_preparation_reads() -> None:
    """The worker writes the file and the preparation reads it back."""
    sample = doeff_job.LayerSample(10, 10).raised(30)
    assert sample.to_json() == '{"baseBytes": 10, "peakBytes": 30}'
    assert doeff_job.LayerSample.of_json(sample.to_json()) == sample
