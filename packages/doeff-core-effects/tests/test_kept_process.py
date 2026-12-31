"""A kept process serves the next use only under the key it was started with, and every refusal says why.

Failure cases: a process started with other conditions, one whose conditions nobody knows, or one that was marked as spent answers the next use; or the key
of a spent process is passed on, so that the next owner reuses it.
"""

from dataclasses import dataclass, field

import pytest
from doeff_core_effects._kept_process import (
    DetachObstacle,
    HeldProcess,
    KeyedLaunch,
    Launch,
    NoLaunch,
    RestartProcess,
    ReuseProcess,
    SpentLaunch,
    UnkeyedLaunch,
    judge_detach,
    judge_launch,
    judge_reuse,
)


@dataclass
class Process:
    running: bool = True

    def alive(self) -> bool:
        return self.running


@dataclass
class HeldOutside(Process):
    def detach(self) -> None:
        pass


@dataclass
class Owner:
    closed: bool = False
    process: Process | None = field(default_factory=Process)
    launched: Launch[str] = field(default_factory=lambda: KeyedLaunch("k-1", "model one"))


@pytest.mark.parametrize(
    ("owner", "answer"),
    [
        (Owner(), ReuseProcess("k-1", "k-1")),
        (Owner(launched=KeyedLaunch("k-1")), ReuseProcess("k-1", "k-1")),
        (Owner(closed=True), RestartProcess("closed")),
        (Owner(process=None), RestartProcess("no-process")),
        (Owner(process=Process(running=False)), RestartProcess("process-exited")),
        (Owner(launched=NoLaunch()), RestartProcess("no-process")),
        (Owner(launched=SpentLaunch("login-expired")), RestartProcess("login-expired")),
        (Owner(launched=UnkeyedLaunch()), RestartProcess("launch-key-unknown")),
        (
            Owner(launched=KeyedLaunch("k-2", "model two")),
            RestartProcess("launch-key-differs", "model two"),
        ),
        (Owner(launched=KeyedLaunch("k-2")), RestartProcess("launch-key-differs")),
    ],
)
def test_only_a_running_process_with_the_asked_key_is_reused(
    owner: Owner, answer: ReuseProcess | RestartProcess[str]
) -> None:
    assert judge_reuse(owner, "k-1") == answer


@pytest.mark.parametrize(
    ("launched", "asked"), [("", ""), ("k-1", "k-2"), ("k-1", ""), ("", "k-1")]
)
def test_a_reuse_cannot_be_built_without_the_key_of_the_launch(launched: str, asked: str) -> None:
    with pytest.raises(ValueError, match="only under the key"):
        ReuseProcess(launched, asked)


def test_a_launch_without_a_key_is_not_a_keyed_launch() -> None:
    with pytest.raises(ValueError, match="needs a key"):
        KeyedLaunch("")


@pytest.mark.parametrize("launch", [NoLaunch(), UnkeyedLaunch(), SpentLaunch("login-expired")])
def test_only_a_keyed_launch_passes_its_key_on(launch: Launch[str]) -> None:
    assert launch.carried_key is None
    assert KeyedLaunch("k-1", "model one").carried_key == "k-1"


def test_a_launch_is_judged_without_its_owner() -> None:
    assert judge_launch(KeyedLaunch("k-1"), "k-1") == ReuseProcess("k-1", "k-1")
    assert judge_launch(NoLaunch(), "k-1") == RestartProcess("no-process")


@pytest.mark.parametrize(
    ("held", "obstacle"),
    [
        (HeldProcess(None, in_use=False), DetachObstacle.NOT_RUNNING),
        (HeldProcess(None, in_use=True), DetachObstacle.NOT_RUNNING),
        (HeldProcess(HeldOutside(running=False), in_use=False), DetachObstacle.NOT_RUNNING),
        (HeldProcess(HeldOutside(running=False), in_use=True), DetachObstacle.NOT_RUNNING),
        (HeldProcess(Process(running=False), in_use=True), DetachObstacle.NOT_RUNNING),
        (HeldProcess(Process(), in_use=False), DetachObstacle.OWN_CHILD),
        (HeldProcess(Process(), in_use=True), DetachObstacle.OWN_CHILD),
        (HeldProcess(HeldOutside(), in_use=True), DetachObstacle.IN_USE),
        (HeldProcess(HeldOutside(), in_use=False), None),
    ],
)
def test_only_an_unused_process_that_outlives_its_owner_is_let_go(
    held: HeldProcess, obstacle: DetachObstacle | None
) -> None:
    assert judge_detach(held) == obstacle
