"""The refusals of a preparation ahead of its job, as Python reads them: a kind and a sentence with the numbers."""

import re

import doeff_job


def test_a_refusal_names_its_kind_and_its_numbers() -> None:
    """The disk is judged before the roots and the roots before the memory."""
    disk, full = doeff_job.DiskRoom(30, 20), doeff_job.DiskRoom(5, 20)
    roots, memory = doeff_job.RootsRoom(100, 5, 100, "7:desired"), doeff_job.MemoryUse(90, 100)
    refusals = [doeff_job.warm_refusal(room, kept, 10, memory, 7) for room, kept in ((full, roots), (disk, roots), (disk, None))]
    assert [(refusal.kind, re.findall(r"[0-9.]+", refusal.detail)) for refusal in refusals if refusal is not None] == [
        ("no-disk-room", ["5", "20", "1", "10"]),
        ("over-roots-cap", ["100", "1", "10", "5", "100", "7"]),
        ("no-memory-room", [".", "90", "7", ".", "100", "0.75"]),
    ]
    assert doeff_job.warm_refusal(disk, None, 10, doeff_job.MemoryUnread("no file"), 7) is None
