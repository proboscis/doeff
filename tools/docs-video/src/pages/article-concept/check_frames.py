"""Fails if the run the video's scene 7 draws is not the run examples/effects_tour/clocks.py prints.

The scene draws the seconds the fight ends a turn (TURN_ENDS), the second the Poison is played (POISON_FROM), the
seconds the poison hurts (POISON_HURTS) and every frame of a rising number (FRAMES). This runs clocks.py's
in_real_time and compares each of them with its output.

Usage (from the repository root): uv run python tools/docs-video/src/pages/article-concept/check_frames.py
"""

import contextlib
import io
import re
import sys
from pathlib import Path

here = Path(__file__).resolve().parent
tour = (here / "../../../../../examples/effects_tour").resolve()
sys.path.insert(0, str(tour))
import clocks  # noqa: E402

out = io.StringIO()
with contextlib.redirect_stdout(out):
    print("->", clocks.in_real_time([1, 1, 0, 0, 0, 0, 0, None, 0, 0, 0]))
printed = out.getvalue().splitlines()
rows = [(float(m[1]), m[2]) for line in printed if (m := re.match(r"\s*([\d.]+)s  (.*)$", line))]

frames = [(s, text.count("^"), text.strip("^ ")) for s, text in rows if re.fullmatch(r"\s*-\d+\^*", text)]
turn_ends = [s for s, text in rows if "enemy hits" in text or "enemy bellows" in text]
hurts = [s for s, text in rows if "poison deals" in text]
hands = [(s, text) for s, text in rows if re.match(r"T\d+ ", text)]
poison_from = next(
    s for (_, before), (s, after) in zip(hands, hands[1:])
    if before.split()[0] == after.split()[0] and "Poison" in before.split("|")[-1] and "Poison" not in after.split("|")[-1]
)

tsx = (here / "ArticleConcept.tsx").read_text()


def numbers(name: str) -> list[float]:
    return [float(x) for x in re.search(rf"const {name} = \[(.*?)\];", tsx, re.S)[1].split(",")]


shown = {
    "FRAMES": [(float(s), int(h), t) for s, h, t in re.findall(r"\[([\d.]+), (\d), '(-\d+)'\]", re.search(r"const FRAMES[^=]*= \[(.*?)\n\];", tsx, re.S)[1])],
    "TURN_ENDS": numbers("TURN_ENDS"),
    "POISON_HURTS": numbers("POISON_HURTS"),
    "POISON_FROM": float(re.search(r"const POISON_FROM = ([\d.]+);", tsx)[1]),
}
ran = {"FRAMES": frames, "TURN_ENDS": turn_ends, "POISON_HURTS": hurts, "POISON_FROM": poison_from}
played = float(re.search(r"const PLAYED = ([\d.]+);", tsx)[1])

short = ["PLAYED"] if played < rows[-1][0] else []
# The video lists the frames number by number; clocks.py prints them in the order of the seconds.
same = {name: sorted(value) if name == "FRAMES" else value for name, value in shown.items()}
bad = [name for name in shown if same[name] != (sorted(ran[name]) if name == "FRAMES" else ran[name])] + short
for name in bad:
    print(
        f"PLAYED: {played} s ends before clocks.py's last line at {rows[-1][0]} s" if name == "PLAYED"
        else f"{name}: the video draws {shown[name]}, clocks.py prints {ran[name]}"
    )
print(printed[-1])
print(
    f"{len(frames)} frames, {len(turn_ends)} turn ends, {len(hurts)} poison hurts and the Poison at {poison_from} s, as clocks.py prints"
    if not bad else f"{len(bad)} differ"
)
sys.exit(1 if bad else 0)
