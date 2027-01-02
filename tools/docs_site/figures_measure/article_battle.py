"""Runs examples/effects_tour/spire.py for the numbers in the figures of docs/articles/algebraic-effects-in-python.md.

Layers 1 to 3 give a result each. Layer 4 gives every Choose that monte_carlo answers on seed 3, with the wins of each candidate
move. Layers 5 and 6 give the hundred fights: what reaches the scheduler, and the damage by card. article_figures.py takes its
numbers from here. The numbers of six-stacks.html and missing-handler.html are the ones this file prints.

Usage (from the repository root): uv run --no-project --with doeff==0.8.0 python tools/docs_site/figures_measure/article_battle.py
"""

from __future__ import annotations

import sys
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "examples" / "effects_tour"))

import spire
from doeff import Gather, Pass, Resume, Spawn, UnhandledEffect, handler, run
from doeff_core_effects import scheduled
from spire import (
    PLAYOUTS,
    Choose,
    Fight,
    Played,
    affordable,
    battle,
    damage_stats,
    dice,
    hit,
    monte_carlo,
    quiet_stats,
    random_bot,
    record,
    replay,
    scripted,
    silent,
    turns,
    win_rate,
)

MOVES = [0, 0, 0, None] * 20
SEED = 3
FIGHTS = 100
Result = tuple[str, int]


# ---- Layers 1 to 3.
def scripted_result() -> Result:
    """Returns the result of the scripted fight on seed 7."""
    return run(quiet_stats(silent(dice(7)(scripted(MOVES)(turns()(battle()))))))


def random_result() -> Result:
    """Returns the result of the random bot's fight on SEED."""
    return run(quiet_stats(silent(dice(SEED)(random_bot(turns()(battle()))))))


@dataclass(frozen=True)
class Recording:
    """A recorded fight beside its replay."""

    first: Result
    again: Result  # the replay, with no dice and no player
    answers: int  # how many are on the tape


def recorded_and_replayed() -> Recording:
    """Returns the random bot's fight on SEED as recorded, with the replay of its tape."""
    tape: list = []
    first = run(quiet_stats(silent(dice(SEED)(random_bot(record(tape)(turns()(battle())))))))
    return Recording(first, run(quiet_stats(silent(replay(tape)(turns()(battle()))))), len(tape))


# ---- Layer 4.
@dataclass(frozen=True)
class Candidate:
    """A move monte_carlo tries, with the outcomes of its playouts."""

    index: int | None  # its place in the hand; None ends the turn
    name: str
    enemy_after: int
    playouts: tuple[str, ...]

    @property
    def wins(self) -> int:
        """Returns how many of the playouts ended in "win"."""
        return self.playouts.count("win")


@dataclass(frozen=True)
class Answered:
    """A Choose of the fight with the answer monte_carlo resumed k with."""

    state: Fight
    hand: tuple[str, ...]
    energy: int
    candidates: tuple[Candidate, ...]
    answer: int | None


@dataclass(frozen=True)
class MonteCarlo:
    """The fight of the Monte Carlo bot on SEED, Choose by Choose."""

    result: Result
    answered: tuple[Answered, ...]
    playouts_run: int  # the runs of battle the handler made; a move that already wins needs none


def playout(s: Fight, n: int) -> str:
    """Returns the outcome of one playout: the rest of the fight from the state s, on dice(n)."""
    if s.enemy_hp <= 0:
        return "win"
    outcome, _ = run(quiet_stats(silent(dice(n)(random_bot(turns()(battle(s)))))))
    return outcome


def candidate(effect: Choose, i: int | None) -> Candidate:
    """Returns move i of the Choose with its PLAYOUTS playouts, run the way monte_carlo runs them."""
    s = effect.state if i is None else hit(effect.state, effect.hand[i]).state
    name = "end turn" if i is None else effect.hand[i]
    return Candidate(i, name, s.enemy_hp, tuple(playout(s, n) for n in range(PLAYOUTS)))


def monte_carlo_fight() -> MonteCarlo:
    """Returns the fight of monte_carlo on SEED.

    spire.run counts the playouts during the run. It is put back afterwards.
    """
    seen: list[tuple[Choose, int | None]] = []
    inner_runs = 0

    @handler
    def watch(effect: Choose, k):  # between battle and monte_carlo: notes each answer
        answer = yield effect
        seen.append((effect, answer))
        return (yield Resume(k, answer))

    def counted_run(program):
        nonlocal inner_runs
        inner_runs += 1
        return run(program)

    spire.run = counted_run  # every run(...) inside spire.py during this fight is a playout
    try:
        result = run(quiet_stats(silent(dice(SEED)(monte_carlo(PLAYOUTS)(watch(turns()(battle())))))))
    finally:
        spire.run = run
    answered = tuple(
        Answered(e.state, e.hand, e.energy, tuple(candidate(e, i) for i in [*affordable(e), None]), answer)
        for e, answer in seen
    )
    for one in answered:  # the loop above is monte_carlo's: the first move with the most wins
        assert max(one.candidates, key=lambda c: c.wins).index == one.answer
    return MonteCarlo(result, answered, inner_runs)


# ---- Layers 5 and 6.
@dataclass(frozen=True)
class Hundred:
    """The hundred fights of win_rate, one per seed."""

    results: tuple[Result, ...]  # of the random bot, by seed
    rate: float
    monte_carlo_rate: float
    spawns: int
    task_changes: int  # how often the next effect of a fight came from another task than the one before
    at_scheduler: tuple[str, ...]  # the names of the effects that reached scheduled
    played: int
    damage: dict[str, int]


def hundred_fights() -> Hundred:
    """Returns what the runs of win_rate over FIGHTS seeds gave."""
    results: list[Result] = []
    edge: list[str] = []
    order: list[int] = []
    played = 0
    started = 0

    def noted_random_bot(program):
        nonlocal started
        seed = started
        started += 1

        @handler
        def note(effect, k):  # just outside the turn clock of one task: notes whose effect this is
            order.append(seed)
            return (yield Pass(effect, k))

        return random_bot(note(program))

    @handler
    def at_edge(effect, k):  # just inside scheduled
        edge.append(type(effect).__name__)
        if not isinstance(effect, Gather):
            return (yield Pass(effect, k))
        answer = yield effect
        results.extend(answer)
        return (yield Resume(k, answer))

    @handler
    def count(effect: Played, k):
        nonlocal played
        played += 1
        return (yield Pass(effect, k))

    rate = run(scheduled(at_edge(quiet_stats(count(win_rate(noted_random_bot, FIGHTS))))))
    damage: dict[str, int] = {}
    run(scheduled(damage_stats(damage)(win_rate(random_bot, FIGHTS))))
    return Hundred(
        results=tuple(results),
        rate=rate,
        monte_carlo_rate=run(scheduled(quiet_stats(win_rate(monte_carlo(PLAYOUTS), FIGHTS)))),
        spawns=edge.count(Spawn.__name__),
        task_changes=sum(a != b for a, b in zip(order, order[1:])),
        at_scheduler=tuple(sorted(set(edge))),
        played=played,
        damage=damage,
    )


# ---- "Tests are one of the stacks": the Layer 1 stack with the handler for Played left out.
def missing_handler() -> str:
    """Returns the message of the UnhandledEffect that stops the run, or raises AssertionError when the run does not stop."""
    try:
        run(silent(dice(7)(scripted(MOVES)(turns()(battle())))))
    except UnhandledEffect as error:
        return str(error)
    raise AssertionError("the run answered Played")


if __name__ == "__main__":
    print("scripted on seed 7, three runs:", [scripted_result() for _ in range(3)])
    print("random bot on seed 3:", random_result())
    print("recorded and replayed:", recorded_and_replayed())
    fight = monte_carlo_fight()
    print("monte carlo on seed 3:", fight.result, "| Chooses:", len(fight.answered), "| playouts run:", fight.playouts_run)
    for number, one in enumerate(fight.answered, 1):
        s = one.state
        print(f"  Choose {number}: turn {s.turn} hp {s.hp} block {s.block} enemy {s.enemy_hp} vulnerable {s.vulnerable} energy {one.energy} hand {one.hand}")
        for c in one.candidates:
            print(f"    {c.index}: {c.name}, enemy after {c.enemy_after}, {c.playouts}")
        print("    resumed k with", one.answer)
    print("hundred fights:", hundred_fights())
    print("without quiet_stats:", missing_handler())
