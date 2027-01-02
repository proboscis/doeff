"""Writes three click-through figures of docs/articles/algebraic-effects-in-python.md: article-opening, monte-carlo and
hundred-fights (docs/assets/figures/<name>.html), one step per click.

The code lines are the ones of examples/effects_tour/spire.py, and every result and count comes from running it: article_battle.py
in this directory makes the runs, and this file puts their values in the steps. A figure is written here, not by hand, because a
hundred task squares and a dozen JSON states are easy to get wrong by hand.

Usage (from the repository root): uv run --no-project --with doeff==0.8.0 python tools/docs_site/figures_measure/article_figures.py
"""

from __future__ import annotations

import json
from pathlib import Path

from article_battle import (
    SEED,
    damage_by_card,
    hundred_fights,
    monte_carlo_fight,
    monte_carlo_rate,
    random_result,
    recorded_and_replayed,
    scripted_result,
)

FIGURES = Path(__file__).resolve().parents[3] / "docs" / "assets" / "figures"

# ---- The runs the figures show. An assert holds each thing a caption says in words.
SCRIPTED = scripted_result()
assert SCRIPTED == scripted_result() == scripted_result()
RANDOM = random_result()
RECORDING = recorded_and_replayed()
TAPE = RECORDING.answers
assert RECORDING.first == RECORDING.again == RANDOM
FIGHT = monte_carlo_fight()
HUNDRED = hundred_fights()
MONTE_CARLO_RATE = monte_carlo_rate()
WINS = sum(outcome == "win" for outcome, _ in HUNDRED.results)
assert len(HUNDRED.results) == HUNDRED.spawns == 100 and HUNDRED.rate == WINS / 100 and MONTE_CARLO_RATE == 1.0
assert HUNDRED.at_scheduler == ("Gather", "Spawn")  # no effect of a fight reaches scheduled


def step(caption: str, **state: object) -> str:
    """One <li> of .sf-steps: the caption, and the state as JSON in a single-quoted attribute."""
    data = json.dumps(state, ensure_ascii=False).replace("&", "&amp;").replace("'", "&#39;")
    return f"  <li data-state='{data}'>{caption}</li>"


def tasks(anchors: tuple[int, ...]) -> str:
    """The hundred fights as squares; the seeds the random bot lost are "is-loss", and the named seeds are anchors."""
    cells = (
        "<span"
        + ("" if outcome == "win" else ' class="is-loss"')
        + (f' data-anchor="t{seed}"' if seed in anchors else "")
        + "></span>"
        for seed, (outcome, _) in enumerate(HUNDRED.results)
    )
    return f'<div class="sf-tasks" data-anchor="tasks">{"".join(cells)}</div>'


def rings(count: int, core: str) -> str:
    """count rings, the outermost first in the markup, around core: ring i has the anchors r<i>, n<i> (its name) and m<i>
    (a room for what its handler does there), and the slot r<i> for its name."""
    opening = "".join(
        f'<div class="sf-ring" data-anchor="r{i}"><span class="sf-ring-name" data-anchor="n{i}"><span data-slot="r{i}"></span>'
        f'</span><div class="sf-ring-room" data-anchor="m{i}"></div>'
        for i in range(count, 0, -1)
    )
    return f'  <div class="sf-rings">\n    {opening}\n{core}\n    {"</div>" * count}\n  </div>'


def end(anchor: str) -> dict[str, str]:
    return {"at": anchor, "place": "end"}


def figure(comment: str, stage: str, steps: list[str]) -> str:
    return f"<!-- {comment} -->\n<div class=\"sf-stage\">\n{stage}\n</div>\n<ol class=\"sf-steps\">\n" + "\n".join(steps) + "\n</ol>\n"


# ---- article-opening: the opening of the article (video article-opening). -------------------------------------------------

OPENING_CORE = f"""      <div class="sf-core" data-anchor="core">
        <div class="sf-core-head"><span data-anchor="core-name" data-slot="core"></span><span class="sf-unchanged" data-anchor="unchanged">0 lines changed</span></div>
        <div class="sf-code">
          <div class="sf-line"><span class="co"># spire.py (excerpt)</span></div>
          <div class="sf-line" data-anchor="c-while"><span class="kw">while</span> s.hp &gt; 0 <span class="kw">and</span> s.enemy_hp &gt; 0:</div>
          <div class="sf-line" data-anchor="c-draw">    s, hand = <span class="kw">yield</span> draw_hand(s)  <span class="co"># it yields Roll</span></div>
          <div class="sf-line">    <span class="kw">while</span> energy &gt; 0 <span class="kw">and</span> hand:</div>
          <div class="sf-line" data-anchor="c-show">        <span class="kw">yield</span> Show(<span class="st">f"T{{s.turn}} you {{s.hp}} ({{s.block}} block) | enemy {{s.enemy_hp}} | {{energy}} energy | {{' '.join(hand)}}"</span>)</div>
          <div class="sf-line" data-anchor="c-choose">        pick = <span class="kw">yield</span> Choose(s, hand, energy)</div>
          <div class="sf-line" data-anchor="c-card">        card = hand[pick]</div>
          <div class="sf-line" data-anchor="c-hit">        dealt = hit(s, card)</div>
          <div class="sf-line" data-anchor="c-played">        <span class="kw">yield</span> Played(card, dealt.damage)</div>
          <div class="sf-line" data-anchor="c-poison">        <span class="kw">if</span> card == <span class="st">"Poison"</span>:</div>
          <div class="sf-line" data-anchor="c-lasting">            <span class="kw">yield</span> Lasting(poison(3, turns=3))  <span class="co"># it outlives this turn</span></div>
          <div class="sf-line" data-anchor="c-endturn">    poisoned = <span class="kw">yield</span> EndTurn()</div>
          <div class="sf-line" data-anchor="c-roll">    intent = <span class="kw">yield</span> Roll(3)</div>
          <div class="sf-line" data-anchor="c-return"><span class="kw">return</span> (<span class="st">"win"</span> <span class="kw">if</span> s.enemy_hp &lt;= 0 <span class="kw">else</span> <span class="st">"lose"</span>), s.turn</div>
        </div>
        {tasks(())}
      </div>"""

OPENING_STAGE = f"""  <div class="sf-call">
    <code data-slot="call"></code>
    <span class="sf-result is-text" data-anchor="result"><span data-slot="result"></span></span>
  </div>
{rings(6, OPENING_CORE)}
  <div class="sf-token is-effect" data-token="choose">Choose</div>
  <div class="sf-token is-effect" data-token="roll">Roll</div>
  <div class="sf-token is-effect" data-token="show">Show</div>
  <div class="sf-token is-effect" data-token="played">Played</div>
  <div class="sf-token is-effect" data-token="endturn">EndTurn</div>
  <div class="sf-token is-k" data-token="k">k <small>the rest of battle</small></div>
  <div class="sf-token is-value" data-token="answer">the next move</div>
  <div class="sf-token is-value" data-token="tape">tape</div>
  <div class="sf-token is-value" data-token="note">runs battle(s) itself</div>"""

BARE = {f"r{i}": "is-off" for i in range(1, 7)}
YIELDS = ["c-draw", "c-show", "c-choose", "c-played", "c-lasting", "c-endturn", "c-roll"]
REST_OF_BATTLE = {
    f"c-{line}": "is-k" for line in ("card", "hit", "played", "poison", "lasting", "endturn", "roll", "return")
}
LAYER1 = {"r1": "turns()", "r2": "scripted(moves)", "r3": "dice(7)", "r4": "printed", "r5": "quiet_stats", "r6": ""}
OUT = {"from": end("core-name")}
IN_A_TASK = {f"r{i}": "is-off" for i in range(1, 5)}

OPENING_STEPS = [
    step(
        "This is one function: <code>battle</code>, a small card fight. It asks for dice (<code>Roll</code>), a player "
        "(<code>Choose</code>), a screen (<code>Show</code>) and a count (<code>Played</code>), and it tells the game of a "
        "lasting card and of the end of a turn (<code>Lasting</code>, <code>EndTurn</code>). It never says who answers.",
        now=YIELDS,
        marks=BARE,
        values={"call": "battle()", "result": "", "core": "battle()", **{f"r{i}": "" for i in range(1, 7)}},
    ),
    step(
        "Each question is an effect. At <code>yield Choose(...)</code> the function stops and hands the question out, and what "
        "it has left to do becomes a value too.",
        now=["c-choose"],
        marks={**BARE, **REST_OF_BATTLE},
        tokens={"choose": end("c-choose"), "k": end("c-return")},
    ),
    step(
        "The effect travels out to a handler, past the game's turn clock <code>turns()</code>, which does not take it. The "
        "handler also gets the rest of the function, called <code>k</code>.",
        now=["c-choose"],
        marks={**BARE, "r1": "is-new", "r2": "is-new", "m2": "is-on", **REST_OF_BATTLE},
        values={"call": "run(scripted(moves)(turns()(battle())))", "r1": "turns()", "r2": "scripted(moves)"},
        tokens={
            "choose": {"from": end("c-choose"), "via": [end("n1")], **end("n2")},
            "k": {"from": end("c-return"), "at": "m2"},
        },
    ),
    step(
        "<code>scripted</code> answers from its list of moves. It resumes <code>k</code> with the next move, and "
        "<code>battle</code> goes on from its <code>yield</code>.",
        now=["c-choose", "c-card"],
        marks={**{f"r{i}": "is-off" for i in range(3, 7)}, "m2": "is-on"},
        tokens={
            "answer": {"from": end("n2"), **end("c-choose"), "merge": True},
            "k": {"from": "m2", **end("c-choose"), "merge": True, "delay": 0.3},
        },
    ),
    step(
        "Stack handlers around it. Each effect travels out to the first ring whose handler takes it: <code>EndTurn</code> to "
        "the turn clock, <code>Choose</code> to the script, <code>Roll</code> to the dice, <code>Show</code> to the screen, "
        "<code>Played</code> to the counter.",
        marks={"r3": "is-new", "r4": "is-new", "r5": "is-new", "r6": "is-off"},
        values={"call": "run(quiet_stats(printed(dice(7)(scripted(moves)(turns()(battle()))))))", **LAYER1},
        tokens={
            "endturn": {**OUT, **end("n1")},
            "choose": {**OUT, **end("n2"), "delay": 0.15},
            "roll": {**OUT, **end("n3"), "delay": 0.3},
            "show": {**OUT, **end("n4"), "delay": 0.45},
            "played": {**OUT, **end("n5"), "delay": 0.6},
        },
    ),
    step(
        f"A scripted player and a screen give the same fight on every run: three runs, <code>{SCRIPTED}</code> each time.",
        marks={"r6": "is-off"},
        values={"result": f"{SCRIPTED} ×3"},
    ),
    step(
        "Swap in a random bot for the script. It answers <code>Choose</code> with a <code>Roll</code> of its own, which "
        "travels on out to the dice.",
        marks={"r2": "is-new", "r6": "is-off"},
        values={
            "call": f"run(quiet_stats(printed(dice({SEED})(random_bot(turns()(battle()))))))",
            "r2": "random_bot", "r3": f"dice({SEED})", "result": "",
        },
        tokens={"choose": {**OUT, **end("n2")}, "roll": {"from": end("n2"), **end("n3"), "delay": 0.6}},
    ),
    step(
        "Take the screen away: <code>silent</code> takes every <code>Show</code> and draws nothing. The function does not "
        "change, not one line of <code>battle</code>.",
        marks={"r4": "is-new", "r6": "is-off", "unchanged": "is-on"},
        values={
            "call": f"run(quiet_stats(silent(dice({SEED})(random_bot(turns()(battle()))))))",
            "r4": "silent", "result": str(RANDOM),
        },
        tokens={"show": {**OUT, **end("n4")}},
    ),
    step(
        "Add a recorder. <code>record</code> passes each effect on out and keeps the answer that comes back: one fight leaves "
        f"{TAPE} answers on the tape.",
        marks={"r2": "is-new"},
        values={
            "call": f"run(quiet_stats(silent(dice({SEED})(random_bot(record(tape)(turns()(battle())))))))",
            "r2": "record(tape)", "r3": "random_bot", "r4": f"dice({SEED})", "r5": "silent", "r6": "quiet_stats",
            "result": f"tape: {TAPE} answers",
        },
        tokens={
            "choose": {**OUT, **end("n3"), "via": [end("n2")]},
            "roll": {**OUT, **end("n4"), "via": [end("n2")], "delay": 0.3},
            "tape": {"from": end("n3"), **end("n2"), "delay": 1.4},
        },
    ),
    step(
        "<code>replay(tape)</code> answers every <code>Choose</code> and <code>Roll</code> from the tape. With no dice and "
        "no player, the whole fight comes out the same.",
        marks={"r2": "is-new", "r5": "is-off", "r6": "is-off"},
        values={
            "call": "run(quiet_stats(silent(replay(tape)(turns()(battle())))))",
            "r2": "replay(tape)", "r3": "silent", "r4": "quiet_stats", "r5": "", "r6": "",
            "result": f"{RECORDING.again} same: {RECORDING.first == RECORDING.again}",
        },
        tokens={
            "choose": {**OUT, **end("n2"), "merge": True},
            "roll": {**OUT, **end("n2"), "delay": 0.15, "merge": True},
            "tape": end("n2"),
        },
    ),
    step(
        "A Monte Carlo bot answers a question by running the fight itself, while the fight that asked waits as <code>k</code>.",
        marks={"r2": "is-new", "r6": "is-off", "m2": "is-on", **REST_OF_BATTLE},
        values={
            "call": f"run(quiet_stats(silent(dice({SEED})(monte_carlo(PLAYOUTS)(turns()(battle()))))))",
            "r2": "monte_carlo(PLAYOUTS)", "r3": f"dice({SEED})", "r4": "silent", "r5": "quiet_stats", "r6": "",
            "result": str(FIGHT.result),
        },
        tokens={
            "choose": {"from": end("c-choose"), **end("n2")},
            "k": end("c-return"),
            "note": {"from": "m2", "at": "m2", "delay": 1.0},
        },
    ),
    step(
        "Run a hundred fights at once, each a task with its own dice and turn clock, under <code>scheduled</code>. The random "
        f"bot wins {WINS}.",
        marks={**IN_A_TASK, "r6": "is-new", "tasks": "is-on is-scored"},
        values={
            "call": "run(scheduled(quiet_stats(win_rate(random_bot, 100))))",
            "r1": "", "r2": "", "r3": "", "r4": "", "r5": "quiet_stats", "r6": "scheduled",
            "core": "100 × battle(), each with turns() · random_bot · dice(seed) · silent", "result": f"{WINS} of 100 won",
        },
    ),
    step(
        "Give the same hundred fights the Monte Carlo bot, and it wins all one hundred.",
        marks={**IN_A_TASK, "tasks": "is-on is-scored is-all-win"},
        values={
            "call": "run(scheduled(quiet_stats(win_rate(monte_carlo(PLAYOUTS), 100))))",
            "core": "100 × battle(), each with turns() · monte_carlo(PLAYOUTS) · dice(seed) · silent", "result": "100 of 100 won",
        },
    ),
    step(
        "One function, unchanged, in every stack: a script, a random bot, a recorder, a replay, a Monte Carlo bot and a "
        "hundred tasks. That is algebraic effects in Python, with doeff.",
        now=YIELDS,
        marks={**BARE, "unchanged": "is-on"},
        values={"call": "battle(), in all of these stacks", "core": "battle()", "result": "", "r5": "", "r6": ""},
    ),
]

# ---- monte-carlo: Layer 4, monte_carlo answering seed 3's second Choose. ---------------------------------------------------

ASKED, NEXT = FIGHT.answered[1:3]
TRIED = ASKED.candidates
CANDIDATES = tuple(candidate.name for candidate in TRIED)
HIT_BY_STRIKE = TRIED[1]
# What the captions say in words: the moves tried and their order, every playout won, and the tie that keeps the first move.
assert (ASKED.state.turn, FIGHT.answered[0].hand[FIGHT.answered[0].answer]) == (1, "Strike")
assert CANDIDATES == ("Poison", "Strike", "Defend", "Defend", "end turn") and ASKED.answer == 0
assert all(candidate.playouts == ("win",) * 3 for candidate in TRIED)
assert TRIED[0].enemy_after == ASKED.state.enemy_hp == NEXT.state.enemy_hp


def cards(hand: tuple[str, ...]) -> str:
    """Returns the hand as the figure writes it."""
    return f"[{', '.join(hand)}]"


def enemy_after(*rows: int) -> dict[str, str]:
    """Returns the slots for the enemy's hit points after the moves of these rows."""
    return {f"e{i}": str(TRIED[i].enemy_after) for i in rows}


def won(*rows: int) -> dict[str, str]:
    """Returns the slots for the wins of the moves of these rows."""
    return {f"w{i}": f"{TRIED[i].wins} of 3" for i in rows}


TABLE_ROWS = "\n".join(
    f'          <div class="sf-line" data-anchor="row{i}"><span>{move}</span><span data-slot="e{i}"></span><span data-slot="w{i}"></span></div>'
    for i, move in enumerate(CANDIDATES)
)

MONTE_STAGE = f"""  <div class="sf-call">
    <code data-slot="call"></code>
    <span class="sf-result is-text" data-anchor="result"><span data-slot="result"></span></span>
  </div>
  <div class="sf-panels">
    <section class="sf-panel is-program" data-panel="fight">
      <div class="sf-head"><span>the fight that asked</span><span>seed {SEED}, turn {ASKED.state.turn}</span></div>
      <div class="sf-vars"><span>hp = {ASKED.state.hp}</span><span>enemy = <span data-slot="enemy"></span></span><span>energy = <span data-slot="energy"></span></span><span data-anchor="f-dice">its dice: <span data-slot="dice"></span></span></div>
      <div class="sf-vars"><span>hand = <span data-slot="hand"></span></span></div>
      <div class="sf-code">
        <div class="sf-line" data-anchor="f-choose">pick = <span class="kw">yield</span> Choose(s, hand, energy)</div>
        <div class="sf-line" data-anchor="f-card">card = hand[pick]</div>
        <div class="sf-line" data-anchor="f-hit">dealt = hit(s, card)</div>
        <div class="sf-line" data-anchor="f-played"><span class="kw">yield</span> Played(card, dealt.damage)</div>
        <div class="sf-line" data-anchor="f-poison"><span class="kw">if</span> card == <span class="st">"Poison"</span>:</div>
        <div class="sf-line" data-anchor="f-lasting">    <span class="kw">yield</span> Lasting(poison(3, turns=3))</div>
      </div>
      <div class="sf-waiting" data-anchor="f-wait">Paused: the fight waits inside <code>k</code> and has not moved</div>
    </section>
    <section class="sf-panel is-handler" data-panel="handler">
      <div class="sf-head"><span>the handler: monte_carlo(3)</span><span>3 playouts per move</span></div>
      <div class="sf-inbox">
        <div class="sf-slot"><span>effect</span><div data-anchor="in-effect"></div></div>
        <div class="sf-slot"><span>k</span><div data-anchor="in-k"></div></div>
      </div>
      <div class="sf-code">
        <div class="sf-line"><span class="co"># spire.py, monte_carlo (shortened)</span></div>
        <div class="sf-line" data-anchor="h-def"><span class="kw">def</span> <span class="fn">choose</span>(effect: Choose, k):</div>
        <div class="sf-line" data-anchor="h-for">  <span class="kw">for</span> i <span class="kw">in</span> [*affordable(effect), None]:</div>
        <div class="sf-line" data-anchor="h-n">    <span class="kw">for</span> n <span class="kw">in</span> range(playouts):</div>
        <div class="sf-line" data-anchor="h-hit">      s = hit(effect.state, effect.hand[i]).state</div>
        <div class="sf-line" data-anchor="h-run">      result, _ = run(quiet_stats(silent(</div>
        <div class="sf-line" data-anchor="h-run2">        dice(n)(random_bot(turns()(battle(s)))))))</div>
        <div class="sf-line" data-anchor="h-wins">      wins += result == <span class="st">"win"</span></div>
        <div class="sf-line" data-anchor="h-best">    <span class="kw">if</span> wins / playouts &gt; best_score: best = i</div>
        <div class="sf-line" data-anchor="h-resume">  <span class="kw">return</span> (<span class="kw">yield</span> Resume(k, best))</div>
      </div>
      <div class="sf-code sf-table">
        <div class="sf-line is-head"><span>move</span><span>enemy after</span><span>wins</span></div>
{TABLE_ROWS}
      </div>
      <div class="sf-box" data-anchor="p-box">
        <div><span>a playout: </span><span class="sf-box-stack" data-anchor="p-stack">quiet_stats · silent · dice(<span data-slot="pdice"></span>) · random_bot · turns()</span></div>
        <div>battle(s) from enemy <span data-slot="pfrom"></span> → <span data-slot="pres"></span></div>
        <div class="sf-box-room" data-anchor="p-room"></div>
      </div>
    </section>
  </div>
  <div class="sf-token is-effect" data-token="choose">Choose</div>
  <div class="sf-token is-k" data-token="k">k <small>the rest of the fight</small></div>
  <div class="sf-token is-value" data-token="playout">battle(s)</div>
  <div class="sf-token is-value" data-token="answer">0: {CANDIDATES[0]}</div>"""

HELD = {**{f"f-{line}": "is-k" for line in ("card", "hit", "played", "poison", "lasting")}, "f-wait": "is-on"}
IN_HAND = {"choose": {"at": "in-effect"}, "k": {"at": "in-k"}}
BOX = {"p-box": "is-on"}

MONTE_STEPS = [
    step(
        f"The fight is on seed {SEED}, turn 1, after one Strike: {ASKED.energy} energy and {', '.join(ASKED.hand)} in hand. It pauses at "
        "<code>yield Choose</code>.",
        active="fight",
        now=["f-choose"],
        values={
            "call": f"run(quiet_stats(silent(dice({SEED})(monte_carlo(PLAYOUTS)(turns()(battle()))))))", "result": "",
            "enemy": str(ASKED.state.enemy_hp), "energy": str(ASKED.energy), "dice": f"dice({SEED})", "hand": cards(ASKED.hand),
            **{f"e{i}": "" for i in range(5)}, **{f"w{i}": "" for i in range(5)}, "pdice": "", "pfrom": "", "pres": "",
        },
        tokens={"choose": end("f-choose")},
    ),
    step(
        "The <code>Choose</code> travels out to <code>monte_carlo</code>. The handler holds the rest of the fight as "
        "<code>k</code>, and the fight waits inside it.",
        active="handler",
        now=["h-def"],
        marks=HELD,
        tokens={"choose": {"from": end("f-choose"), "at": "in-effect"}, "k": {"from": end("f-lasting"), "at": "in-k", "delay": 0.2}},
    ),
    step(
        "To answer, it runs <code>battle</code> itself: the same function a person plays. It needs no model of the game.",
        active="handler",
        now=["h-run", "h-run2"],
        marks=HELD,
        tokens=IN_HAND,
    ),
    step(
        "For each card it can play, and for ending the turn, it plays that card on the state with <code>hit</code>, a plain "
        f"function. Poison deals nothing when it is played, and the state does not carry it: the enemy stays at {TRIED[0].enemy_after}.",
        active="handler",
        now=["h-for", "h-hit", "row0"],
        marks=HELD,
        values=enemy_after(0),
        tokens=IN_HAND,
    ),
    step(
        "Then it starts a new <code>battle</code> from there, under a random bot: playout 1 of 3. It wins. <code>k</code> "
        "is not run.",
        active="handler",
        now=["h-n", "h-run", "h-run2", "row0"],
        marks={**HELD, **BOX},
        values={"pdice": "0", "pfrom": str(TRIED[0].enemy_after), "pres": TRIED[0].playouts[0], "w0": "1 of 3"},
        tokens={**IN_HAND, "playout": {"from": end("h-run2"), "at": "p-room"}},
    ),
    step(
        "Each run has a stack of its own, here <code>dice(1)</code>, so it does not use up the dice of the paused fight: that "
        f"fight still has <code>dice({SEED})</code> to itself.",
        active="handler",
        now=["p-stack", "f-dice", "row0"],
        marks={**HELD, **BOX},
        values={"pdice": "1", "w0": "2 of 3"},
        tokens={**IN_HAND, "playout": {"from": end("h-run2"), "at": "p-room"}},
    ),
    step(
        "Playout 3, on <code>dice(2)</code>, wins as well. The handler counts the wins: Poison, 3 of 3.",
        active="handler",
        now=["h-wins", "row0"],
        marks={**HELD, **BOX},
        values={"pdice": "2", **won(0)},
        tokens={**IN_HAND, "playout": {"from": end("h-run2"), "at": "p-room"}},
    ),
    step(
        f"The next move is Strike: the enemy at {HIT_BY_STRIKE.enemy_after}, and the three playouts, on <code>dice(0)</code>, <code>dice(1)</code> and "
        "<code>dice(2)</code>, win all three.",
        active="handler",
        now=["h-for", "h-hit", "row1"],
        marks={**HELD, **BOX},
        values={**enemy_after(1), **won(1), "pfrom": str(HIT_BY_STRIKE.enemy_after)},
        tokens={**IN_HAND, "playout": {"from": end("h-run2"), "at": "p-room"}},
    ),
    step(
        "Then each Defend and ending the turn. Here every move wins all three. The paused fight has not moved: still turn 1, "
        f"enemy {ASKED.state.enemy_hp}.",
        active="handler",
        now=["row2", "row3", "row4", "f-choose"],
        marks={**HELD, **BOX},
        values={**enemy_after(2, 3, 4), **won(2, 3, 4), "pfrom": str(TRIED[4].enemy_after)},
        tokens=IN_HAND,
    ),
    step(
        "With a tie it keeps the first move, Poison: <code>best</code> changes only when a move scores higher, and no move "
        "beats 3 of 3.",
        active="handler",
        now=["h-best"],
        marks={**HELD, "row0": "is-best"},
        tokens=IN_HAND,
    ),
    step(
        "It resumes <code>k</code> with that move, the one time <code>k</code> is resumed, and the fight goes on from its "
        "<code>yield</code>: it plays the Poison and hands it to <code>turns()</code>, to deal 3 at the end of each of three turns.",
        active="fight",
        now=["h-resume", "f-card", "f-hit", "f-played", "f-lasting"],
        marks={"row0": "is-best"},
        values={"enemy": str(NEXT.state.enemy_hp), "energy": str(NEXT.energy), "hand": cards(NEXT.hand)},
        tokens={
            "answer": {"from": end("h-resume"), **end("f-choose"), "merge": True},
            "k": {"from": "in-k", **end("f-choose"), "merge": True, "delay": 0.3},
        },
    ),
    step(
        f"On seed {SEED} the bot answers {len(FIGHT.answered)} <code>Choose</code> effects this way, with {FIGHT.playouts_run} "
        f"playouts (3 for each move that does not win at once), and wins on turn {FIGHT.result[1]}.",
        active="run",
        values={"result": str(FIGHT.result)},
    ),
]

# ---- hundred-fights: Layer 5, win_rate as a hundred tasks. -----------------------------------------------------------------

HUNDRED_CORE = f"""      <div class="sf-core" data-anchor="core">
        <div class="sf-core-head"><span data-anchor="core-name" data-slot="core"></span><span class="sf-unchanged">battle: 0 lines changed</span></div>
        <div class="sf-vars"><span>seed = <span data-slot="seed"></span></span><span>tasks = <span data-slot="tasks"></span></span></div>
        <div class="sf-code">
          <div class="sf-line" data-anchor="w-def"><span class="kw">def</span> <span class="fn">win_rate</span>(player, fights: int):</div>
          <div class="sf-line" data-anchor="w-init">    tasks = []</div>
          <div class="sf-line" data-anchor="w-for">    <span class="kw">for</span> seed <span class="kw">in</span> range(fights):</div>
          <div class="sf-line" data-anchor="w-spawn">        tasks.append((<span class="kw">yield</span> Spawn(silent(dice(seed)(player(turns()(battle())))))))</div>
          <div class="sf-line" data-anchor="w-gather">    results = <span class="kw">yield</span> Gather(*tasks)</div>
          <div class="sf-line" data-anchor="w-return">    <span class="kw">return</span> sum(r == <span class="st">"win"</span> <span class="kw">for</span> r, _ <span class="kw">in</span> results) / fights</div>
        </div>
        <div class="sf-box" data-anchor="t-box">
          <div><span>task <span data-slot="tid"></span>: </span><span class="sf-box-stack" data-anchor="t-stack">silent · dice(<span data-slot="tseed"></span>) · <span data-slot="tplayer"></span> · turns()</span><span> around battle()</span> → <span data-slot="tres"></span></div>
          <div class="sf-box-room" data-anchor="t-room"></div>
        </div>
        {tasks((0, 1, 2, 3, 47, 92))}
      </div>"""

HUNDRED_STAGE = f"""  <div class="sf-call">
    <code data-slot="call"></code>
    <span class="sf-result is-text" data-anchor="result"><span data-slot="result"></span></span>
  </div>
{rings(2, HUNDRED_CORE)}
  <div class="sf-token is-effect" data-token="spawn">Spawn</div>
  <div class="sf-token is-k" data-token="k">k <small>the rest of win_rate</small></div>
  <div class="sf-token is-effect" data-token="roll">Roll</div>
  <div class="sf-token is-effect" data-token="choose">Choose</div>
  <div class="sf-token is-effect" data-token="show">Show</div>
  <div class="sf-token is-effect" data-token="gather">Gather</div>
  <div class="sf-token is-value" data-token="results">100 results</div>
  <div class="sf-token is-effect" data-token="played">Played</div>
  <div class="sf-token is-effect" data-token="played2">Played</div>
  <div class="sf-token is-effect" data-token="played3">Played</div>"""

REST_OF_WIN_RATE = {"w-for": "is-k", "w-spawn": "is-k", "w-gather": "is-k", "w-return": "is-k"}
FIRST, SECOND, THIRD = HUNDRED.results[:3]
GRID = {"tasks": "is-on"}
TASK = {"t-box": "is-on"}
RANDOM_CALL = "run(scheduled(quiet_stats(win_rate(random_bot, 100))))"

HUNDRED_STEPS = [
    step(
        "<code>win_rate</code> is a program too. It yields <code>Spawn</code> once per seed; the first, for seed 0, travels "
        "out to <code>scheduled</code>.",
        now=["w-for", "w-spawn"],
        marks=GRID,
        values={
            "call": RANDOM_CALL, "result": "", "r1": "quiet_stats", "r2": "scheduled", "core": "win_rate(random_bot, 100)",
            "seed": "0", "tasks": "[]", "tid": "0", "tseed": "0", "tplayer": "random_bot", "tres": "",
        },
        tokens={"spawn": {"from": end("w-spawn"), **end("n2")}},
    ),
    step(
        "Each <code>Spawn</code> starts a <code>battle</code> as a task: here task 0, the fight on seed 0.",
        now=["w-spawn"],
        marks={**GRID, **TASK, "t0": "is-run"},
        tokens={"spawn": end("n2")},
    ),
    step(
        "Each task carries its own stack, so the hundred fights do not share a random generator: task 0 rolls "
        "<code>dice(0)</code>, task 1 <code>dice(1)</code>, and so on.",
        now=["t-stack"],
        marks={**GRID, **TASK, "t0": "is-run"},
        tokens={"spawn": end("n2")},
    ),
    step(
        "The tasks take turns on one thread. At the <code>Spawn</code>, <code>scheduled</code> keeps the <code>k</code> of "
        "<code>win_rate</code> and runs the new task.",
        marks={**GRID, **TASK, **REST_OF_WIN_RATE, "t0": "is-run"},
        values={"tasks": "[task 0]"},
        tokens={"k": {"from": end("w-return"), **end("n2")}},
    ),
    step(
        "The fight's <code>Roll</code>, <code>Choose</code> and <code>Show</code> are answered by the task's own stack. No "
        f"effect of a fight reaches <code>scheduled</code>, so the task runs to its end: <code>{FIRST}</code>.",
        now=["t-stack"],
        marks={**GRID, **TASK, **REST_OF_WIN_RATE, "t0": "is-done"},
        values={"tres": str(FIRST)},
        tokens={
            "k": end("n2"),
            "roll": {"from": "t-room", "at": "t-stack", "merge": True},
            "choose": {"from": "t-room", "at": "t-stack", "delay": 0.3, "merge": True},
            "show": {"from": "t-room", "at": "t-stack", "delay": 0.6, "merge": True},
        },
    ),
    step(
        "And then <code>win_rate</code> goes on from its <code>yield</code>. Seed 1 runs the same way to "
        f"<code>{SECOND}</code>, and seed 2 to <code>{THIRD}</code>.",
        now=["w-spawn"],
        marks={**GRID, **TASK, "t0": "is-done", "t1": "is-done", "t2": "is-done"},
        values={"seed": "2", "tasks": "[task 0, task 1, task 2]", "tid": "2", "tseed": "2", "tres": str(THIRD)},
        tokens={"k": {"from": end("n2"), **end("w-spawn"), "merge": True}},
    ),
    step(
        f"So it goes for all 100 seeds: {HUNDRED.spawns} <code>Spawn</code> effects and {HUNDRED.task_changes} switches from one task to the next, all on one "
        "thread.",
        now=["w-for", "w-spawn"],
        marks={"tasks": "is-on is-all-done"},
        values={"seed": "99", "tasks": "[100 tasks]"},
    ),
    step(
        "<code>Gather</code> waits for every task and gives back their results. Here every fight has already ended, so the "
        "results come back at once.",
        now=["w-gather"],
        marks={"tasks": "is-on is-all-done"},
        tokens={
            "gather": {"from": end("w-gather"), **end("n2")},
            "results": {"from": end("n2"), **end("w-gather"), "delay": 0.9},
        },
    ),
    step(
        f"On the same hundred seeds, the random bot wins {WINS} fights.",
        now=["w-return"],
        marks={"tasks": "is-on is-scored"},
        values={"result": str(HUNDRED.rate)},
    ),
    step(
        "Change one argument, the player, and the Monte Carlo bot wins all one hundred.",
        now=["w-return"],
        marks={"tasks": "is-on is-scored is-all-win"},
        values={
            "call": "run(scheduled(quiet_stats(win_rate(monte_carlo(PLAYOUTS), 100))))",
            "core": "win_rate(monte_carlo(PLAYOUTS), 100)", "result": str(MONTE_CARLO_RATE),
        },
    ),
    step(
        "A task's own handlers do not take <code>Played</code>, so it travels out past the <code>Spawn</code>, and one "
        f"handler hears all hundred fights: with <code>damage_stats</code> in that ring, {HUNDRED.played:,} <code>Played</code> from the "
        "random bot's fights add up per card.",
        marks={"r1": "is-new", "tasks": "is-on is-scored"},
        values={
            "call": "run(scheduled(damage_stats(totals)(win_rate(random_bot, 100))))", "r1": "damage_stats(totals)",
            "core": "win_rate(random_bot, 100)", "result": " · ".join(f"{card} {damage}" for card, damage in damage_by_card().items()),
        },
        tokens={
            "played": {"from": "t3", **end("n1")},
            "played2": {"from": "t47", **end("n1"), "delay": 0.25},
            "played3": {"from": "t92", **end("n1"), "delay": 0.5},
        },
    ),
]

FIGURES_TO_WRITE = {
    "article-opening": figure(
        "The opening of docs/articles/algebraic-effects-in-python.md (one step per click): battle "
        "yields its effects, a handler gets each one with k, and the stacks around battle change while battle does not.\n"
        "     Written by tools/docs_site/figures_measure/article_figures.py; the code, run lines and results are the ones of examples/effects_tour/spire.py.",
        OPENING_STAGE,
        OPENING_STEPS,
    ),
    "monte-carlo": figure(
        "Layer 4 of docs/articles/algebraic-effects-in-python.md (one step per click): "
        "monte_carlo answers the second Choose of seed 3.\n"
        "     Written by tools/docs_site/figures_measure/article_figures.py from the runs of article_battle.py beside it.",
        MONTE_STAGE,
        MONTE_STEPS,
    ),
    "hundred-fights": figure(
        "Layer 5 of docs/articles/algebraic-effects-in-python.md (one step per click): "
        "win_rate as a hundred tasks under scheduled.\n"
        "     Written by tools/docs_site/figures_measure/article_figures.py from the runs of article_battle.py beside it.",
        HUNDRED_STAGE,
        HUNDRED_STEPS,
    ),
}

if __name__ == "__main__":
    for name, body in FIGURES_TO_WRITE.items():
        (FIGURES / f"{name}.html").write_text(body, encoding="utf-8")
        print(FIGURES / f"{name}.html", body.count("<li "), "steps")
