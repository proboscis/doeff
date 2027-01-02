"""Runs examples/effects_tour/spire.py for the numbers in the figures of docs/articles/algebraic-effects-in-python.md.

Layers 1 to 3 give a result each. Layer 4 gives every Choose that monte_carlo answers on seed 3, with the wins of each candidate
move. Layers 5 and 6 give the hundred fights: what reaches the scheduler, and the damage by card. article_figures.py takes its
numbers from here, and so do the measure scripts of the videos article-monte-carlo and article-hundred-fights
(tools/docs-video/src/pages). The numbers of six-stacks.html and missing-handler.html are the ones this file prints.

Usage (from the repository root): uv run --no-project --with doeff==0.8.0 python tools/docs_site/figures_measure/article_battle.py
"""

from __future__ import annotations

import contextlib
import io
import sys
import threading
from collections.abc import Iterator
from dataclasses import dataclass
from itertools import count, islice
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "examples" / "effects_tour"))

import spire
from doeff import Gather, Pass, Resume, Spawn, UnhandledEffect, do, handler, run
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

SEED = 3
FIGHTS = 100
Result = tuple[str, int]


# ---- Layers 1 to 3.
class Scripted(Exception):
    """Stops tour() at its scripted player, with the moves of that player."""


def tour_moves() -> list[int | None]:
    """Returns the moves that tour() of spire.py gives its scripted player."""

    def stop(moves: list[int | None]):
        raise Scripted(moves)

    with mock.patch.object(spire, "scripted", stop), contextlib.redirect_stdout(io.StringIO()):
        try:
            spire.tour()
        except Scripted as found:
            return found.args[0]
    raise AssertionError("tour() has no scripted player")


def scripted_result() -> Result:
    """Returns the result of the scripted fight on seed 7."""
    moves = tour_moves()
    return run(quiet_stats(silent(dice(7)(scripted(moves)(turns()(battle()))))))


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


def candidate(effect: Choose, i: int | None, outcomes: Iterator[str]) -> Candidate:
    """Returns move i of the Choose, with its PLAYOUTS playouts taken from the outcomes monte_carlo got."""
    s = effect.state if i is None else hit(effect.state, effect.hand[i]).state
    name = "end turn" if i is None else effect.hand[i]
    won_at_once = s.enemy_hp <= 0  # monte_carlo counts these wins without a run
    return Candidate(i, name, s.enemy_hp, ("win",) * PLAYOUTS if won_at_once else tuple(islice(outcomes, PLAYOUTS)))


def monte_carlo_fight() -> MonteCarlo:
    """Returns the fight of monte_carlo on SEED, with the outcomes of the playouts it ran."""
    seen: list[tuple[Choose, int | None]] = []
    outcomes: list[str] = []  # of every playout, in the order monte_carlo ran them

    @handler
    def watch(effect: Choose, k):  # between battle and monte_carlo: notes each answer
        answer = yield effect
        seen.append((effect, answer))
        return (yield Resume(k, answer))

    def noted_run(program):
        result = run(program)
        outcomes.append(result[0])
        return result

    with mock.patch.object(spire, "run", noted_run):  # every run(...) inside spire.py during this fight is a playout
        result = run(quiet_stats(silent(dice(SEED)(monte_carlo(PLAYOUTS)(watch(turns()(battle())))))))
    left = iter(outcomes)
    answered = tuple(
        Answered(e.state, e.hand, e.energy, tuple(candidate(e, i, left) for i in [*affordable(e), None]), answer)
        for e, answer in seen
    )
    assert next(left, None) is None  # every playout belongs to a candidate
    for one in answered:  # the answer is the first move with the most wins
        assert max(one.candidates, key=lambda c: c.wins).index == one.answer
    return MonteCarlo(result, answered, len(outcomes))


def fight_lines(fight: MonteCarlo) -> list[str]:
    """Returns the fight, Choose by Choose, as lines of text."""
    lines = [f"monte carlo on seed {SEED}: {fight.result} | Chooses: {len(fight.answered)} | playouts run: {fight.playouts_run}"]
    for number, one in enumerate(fight.answered, 1):
        s = one.state
        lines.append(
            f"  Choose {number}: turn {s.turn} hp {s.hp} block {s.block} enemy {s.enemy_hp} vulnerable {s.vulnerable} "
            f"energy {one.energy} hand {one.hand}"
        )
        lines += [f"    {c.index}: {c.name}, enemy after {c.enemy_after}, {c.playouts}" for c in one.candidates]
        lines.append(f"    resumed k with {one.answer}")
    return lines


# ---- Layers 5 and 6.
@dataclass(frozen=True)
class Noted:
    """An effect of the hundred fights, where it was seen."""

    seed: int | None  # of the fight whose task yielded it, just outside its turn clock; None for one that reached scheduled
    name: str
    thread: int


@dataclass(frozen=True)
class Hundred:
    """The random bot's hundred fights, with the effects of that run in the order they came."""

    results: tuple[Result, ...]  # by seed
    rate: float
    noted: tuple[Noted, ...]

    @property
    def in_tasks(self) -> tuple[Noted, ...]:
        """Returns the effects the fights yielded."""
        return tuple(one for one in self.noted if one.seed is not None)

    @property
    def edge(self) -> tuple[str, ...]:
        """Returns the name of each effect that reached scheduled."""
        return tuple(one.name for one in self.noted if one.seed is None)

    @property
    def spawns(self) -> int:
        """Returns how many tasks the run started."""
        return self.edge.count(Spawn.__name__)

    @property
    def played(self) -> int:
        """Returns how many Played the fights yielded."""
        return sum(one.name == Played.__name__ for one in self.in_tasks)

    @property
    def task_changes(self) -> int:
        """Returns how often the next effect of a fight came from another task than the one before."""
        seeds = [one.seed for one in self.in_tasks]
        return sum(a != b for a, b in zip(seeds, seeds[1:]))


def count_wins(results: tuple[Result, ...]) -> int:
    """Returns how many of the results are a "win"."""
    return sum(outcome == "win" for outcome, _ in results)


def hundred_fights() -> Hundred:
    """Returns the random bot's FIGHTS fights with the effects noted in that run."""
    results: list[Result] = []
    noted: list[Noted] = []
    seeds = count()

    def noted_random_bot(program):
        seed = next(seeds)  # win_rate calls its player once per seed, in order

        @handler
        def note(effect, k):  # just outside the turn clock of one task
            noted.append(Noted(seed, type(effect).__name__, threading.get_ident()))
            return (yield Pass(effect, k))

        return random_bot(note(program))

    @handler
    def at_edge(effect, k):  # just inside scheduled
        noted.append(Noted(None, type(effect).__name__, threading.get_ident()))
        if not isinstance(effect, Gather):
            return (yield Pass(effect, k))
        answer = yield effect
        results.extend(answer)
        return (yield Resume(k, answer))

    rate = run(scheduled(at_edge(quiet_stats(win_rate(noted_random_bot, FIGHTS)))))
    return Hundred(tuple(results), rate, tuple(noted))


def monte_carlo_rate() -> float:
    """Returns the share of FIGHTS fights the Monte Carlo bot wins."""
    return run(scheduled(quiet_stats(win_rate(monte_carlo(PLAYOUTS), FIGHTS))))


def damage_by_card() -> dict[str, int]:
    """Returns the damage of each card over the random bot's FIGHTS fights."""

    @do
    def counted(damage: dict[str, int]):
        yield damage_stats(damage)(win_rate(random_bot, FIGHTS))
        return damage

    return run(scheduled(counted({})))


# ---- "Tests are one of the stacks": the Layer 1 stack with the handler for Played left out.
def missing_handler() -> str:
    """Returns the message of the UnhandledEffect that stops the run, or raises AssertionError when the run does not stop."""
    moves = tour_moves()
    try:
        run(silent(dice(7)(scripted(moves)(turns()(battle())))))
    except UnhandledEffect as error:
        return str(error)
    raise AssertionError("the run answered Played")


if __name__ == "__main__":
    print("scripted on seed 7, three runs:", [scripted_result() for _ in range(3)])
    print("random bot on seed 3:", random_result())
    print("recorded and replayed:", recorded_and_replayed())
    print("\n".join(fight_lines(monte_carlo_fight())))
    hundred = hundred_fights()
    print("random bot, hundred fights:", hundred.rate, "| wins:", count_wins(hundred.results), "| first three:", hundred.results[:3], "| Played:", hundred.played)
    print("  Spawn:", hundred.spawns, "| task changes:", hundred.task_changes, "| reached scheduled:", sorted(set(hundred.edge)))
    print("monte carlo, hundred fights:", monte_carlo_rate())
    print("damage by card:", damage_by_card())
    print("without quiet_stats:", missing_handler())
