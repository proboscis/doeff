"""A kept process serves the next use only under the key it was started with, and every refusal says why.

Failure cases: a process started with other conditions, one whose conditions nobody knows, or one that was marked as spent answers the next use; or the key
of a spent process is passed on, so that the next owner reuses it.
"""

from dataclasses import dataclass, field

import pytest
from doeff_core_effects._kept_process import (
    KeyedLaunch,
    Launch,
    NoLaunch,
    RestartProcess,
    ReuseProcess,
    SpentLaunch,
    UnkeyedLaunch,
    carried_key,
    judge_launch,
    judge_reuse,
    taken_over,
)


@dataclass
class Process:
    running: bool = True

    def alive(self) -> bool:
        return self.running


@dataclass
class Owner:
    closed: bool = False
    process: Process | None = field(default_factory=Process)
    launched: Launch[str] = KeyedLaunch("k-1", "model one")


@pytest.mark.parametrize(
    ("owner", "answer"),
    [
        (Owner(), ReuseProcess("k-1", "k-1")),
        (Owner(launched=taken_over("k-1")), ReuseProcess("k-1", "k-1")),
        (None, RestartProcess("not-held")),
        (Owner(closed=True), RestartProcess("closed")),
        (Owner(process=None), RestartProcess("no-process")),
        (Owner(process=Process(running=False)), RestartProcess("process-exited")),
        (Owner(launched=NoLaunch()), RestartProcess("no-process")),
        (Owner(launched=SpentLaunch("login-expired")), RestartProcess("login-expired")),
        (Owner(launched=taken_over(None)), RestartProcess("launch-key-unknown")),
        (
            Owner(launched=KeyedLaunch("k-2", "model two")),
            RestartProcess("launch-key-differs", "model two"),
        ),
        (Owner(launched=taken_over("k-2")), RestartProcess("launch-key-differs")),
    ],
)
def test_only_a_running_process_with_the_asked_key_is_reused(
    owner: Owner | None, answer: ReuseProcess | RestartProcess[str]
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
    assert taken_over("") == UnkeyedLaunch()


@pytest.mark.parametrize("launch", [NoLaunch(), UnkeyedLaunch(), SpentLaunch("login-expired")])
def test_only_a_keyed_launch_passes_its_key_on(launch: Launch[str]) -> None:
    assert carried_key(launch) is None
    assert judge_launch(taken_over(carried_key(launch)), "k-1") == RestartProcess(
        "launch-key-unknown"
    )
    assert carried_key(KeyedLaunch("k-1", "model one")) == "k-1"
