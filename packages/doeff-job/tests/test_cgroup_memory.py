"""The memory files of a cgroup as Python passes them: a reading that failed is a type of its own, with a reason and no size."""

import doeff_job
import pytest

STAT = "anon 5\nfile 30\nslab_reclaimable 20\n"


def test_a_layer_is_read_without_what_the_kernel_can_reclaim() -> None:
    """The page cache and the reclaimable slab are no use of the layer."""
    assert doeff_job.layer_memory_use_of("100\n", "200\n", STAT) == doeff_job.LayerMemoryUse(50, 200)


@pytest.mark.parametrize(
    ("current", "limit", "stat", "names"),
    [
        (None, "200", STAT, "memory.current "),
        ("100", None, STAT, "memory.max "),
        ("100", "max\n", STAT, "memory.max "),
        ("100", "it's", STAT, "memory.max \"it's\""),
        ("100", "200", None, "memory.stat "),
        ("100", "200", "file 30\n", "slab_reclaimable"),
    ],
)
def test_a_layer_that_is_not_read_says_which_file(current: str | None, limit: str | None, stat: str | None, names: str) -> None:
    """A reading that failed is a type of its own, with a reason and no size."""
    reading = doeff_job.layer_memory_use_of(current, limit, stat)
    assert isinstance(reading, doeff_job.MemoryUnread)
    assert names in reading.reason
    assert not hasattr(reading, "limit")


def test_a_container_is_read_without_its_stat() -> None:
    """The container has no line for what the kernel can reclaim."""
    assert doeff_job.memory_use_of("7", "9") == doeff_job.MemoryUse(7, 9)
    assert doeff_job.layer_held("100", STAT) == 50
