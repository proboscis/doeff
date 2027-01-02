"""Prints the Monte Carlo bot of examples/effects_tour/spire.py on seed 3 (Layer 4), for the article-monte-carlo video.

The fight comes from tools/docs_site/figures_measure/article_battle.py: for each Choose, the state it paused at, the playouts of
each candidate move and the move monte_carlo resumed k with. This file adds how long a fight takes against the random bot.

Usage (from the repository root): uv run --no-project --with doeff==0.8.0 python tools/docs-video/src/pages/article-monte-carlo/measure/monte.py > tools/docs-video/src/pages/article-monte-carlo/measure/monte.log
"""

import statistics
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[6] / "tools" / "docs_site" / "figures_measure"))

from article_battle import (  # noqa: E402 — found through the path above, and it finds spire.py
    SEED,
    fight_lines,
    monte_carlo_fight,
)
from spire import (  # noqa: E402
    PLAYOUTS,
    battle,
    dice,
    monte_carlo,
    quiet_stats,
    random_bot,
    run,
    silent,
    turns,
)


def median_ms(player, times: int) -> float:
    """Returns the median time of a fight of this player on SEED, in milliseconds."""

    def once() -> float:
        start = time.perf_counter()
        run(quiet_stats(silent(dice(SEED)(player(turns()(battle()))))))
        return time.perf_counter() - start

    return statistics.median(once() for _ in range(times)) * 1000


print("\n".join(fight_lines(monte_carlo_fight())))
print(f"one Monte Carlo fight on seed {SEED}: {median_ms(monte_carlo(PLAYOUTS), 21):.0f} ms (median of 21)")
print(f"one random-bot fight on seed {SEED}: {median_ms(random_bot, 201):.2f} ms (median of 201)")
print("python", sys.version.split()[0])
