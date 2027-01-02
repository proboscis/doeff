"""Prints the numbers of the article-hundred-fights video: win_rate and damage_stats of examples/effects_tour/spire.py.

The runs, and the effects noted in them, come from tools/docs_site/figures_measure/article_battle.py. The order on screen is the
order of a run. check_code.py compares the numbers of the video with this output.

Usage (from the repository root): uv run --no-project --with doeff==0.8.0 python tools/docs-video/src/pages/article-hundred-fights/measure/hundred.py > tools/docs-video/src/pages/article-hundred-fights/measure/hundred.log
"""

import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[6] / "tools" / "docs_site" / "figures_measure"))

from article_battle import (  # noqa: E402 — found through the path above, and it finds spire.py
    count_wins,
    damage_by_card,
    hundred_fights,
    monte_carlo_rate,
)
from spire import PLAYOUTS  # noqa: E402

hundred = hundred_fights()
effects = hundred.in_tasks
seeds = [one.seed for one in effects]
reached = Counter(hundred.edge)
first_effect = hundred.noted.index(effects[0])
gather = next(i for i, one in enumerate(hundred.noted) if one.seed is None and one.name == "Gather")
played = Counter(one.seed for one in effects if one.name == "Played")

print("random_rate:", hundred.rate)
print("random_wins:", count_wins(hundred.results))
print("random_wins_by_seed:", "".join("W" if result == "win" else "." for result, _ in hundred.results))
print("results_first_three:", list(hundred.results[:3]))
print("effects_in_tasks:", len(effects))
print("effects_by_name:", dict(Counter(one.name for one in effects)))
print("task_changes:", hundred.task_changes)
print("threads:", len({one.thread for one in effects}))
print("reached_scheduler:", {name: reached[name] for name in ("Roll", "Choose", "Show", "Played", "Spawn", "Gather")})
print("tasks_in_spawn_order:", seeds == sorted(seeds))
print("spawns_before_first_effect:", sum(one.name == "Spawn" for one in hundred.noted[:first_effect]))
print("effects_after_gather:", sum(one.seed is not None for one in hundred.noted[gather:]))
print("played_by_task_first_six:", [played[seed] for seed in range(6)])
print("played_total:", hundred.played)
print("monte_carlo_rate:", monte_carlo_rate())
print("playouts:", PLAYOUTS)
print("damage_by_card:", damage_by_card())
