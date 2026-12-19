"""Feed the real importer model builder Rust rows and compare every node with Hy."""

from __future__ import annotations

import os
import random
from collections import Counter
from pathlib import Path
from typing import NamedTuple

import doeff_hy_reader
import hy
import pytest
from doeff_hy_bytecode_guard._rust_models import build_forms
from hy import models
from hy.reader.exceptions import LexException, PrematureEndOfInput
from hy.reader.hy_reader import HyReader

REPO = Path(__file__).resolve().parents[3]
SKIPPED_DIRS = {".venv", "node_modules", "target", ".git", "__pycache__"}
HY_SUFFIXES = {".hy", ".hyk", ".hyp"}
# What `hy.read_many` raises for a source it refuses (a mutation of a file is often one).
HY_REFUSES = (LexException, PrematureEndOfInput, SyntaxError, ValueError, UnicodeError, KeyError, IndexError)


def difference(expected: models.Object, got: models.Object, path: str = "") -> str | None:
    """The first place two models differ (type, value, the 4 positions, the attributes in `vars()`), or None."""
    where = f"{path}/{type(expected).__name__}"
    if type(expected) is not type(got):
        return f"{where}: type {type(expected).__name__} != {type(got).__name__}"
    if vars(expected) != vars(got) or vars(expected).get("reader") is not vars(got).get("reader"):
        return f"{where}: model attributes, positions or reader identity differ"
    if not isinstance(expected, models.Sequence) and repr(expected) != repr(got):
        return f"{where}: {expected!r} != {got!r}"
    if isinstance(expected, models.Sequence):
        if len(expected) != len(got):
            return f"{where}: {len(expected)} items != {len(got)}"
        for position, (a, b) in enumerate(zip(expected, got, strict=True)):
            found = difference(a, b, f"{where}[{position}]")
            if found:
                return found
    return None


def hy_models(source: str, reader: HyReader) -> list[models.Object] | None:
    """What `hy.read_many` (as the importer calls it: `skip_shebang=True`) reads, or None where it refuses the source."""
    try:
        return list(hy.read_many(source, filename="<test>", reader=reader, skip_shebang=True))
    except HY_REFUSES:
        return None


class Comparison(NamedTuple):
    outcome: str
    problem: str | None


def compare(source: str) -> Comparison:
    """`(outcome, problem)` for one source: outcome is "same" (rows built and equal to Hy's models), or the fallback reason ("issues", "tagged", "build"). `problem` is a
    description where the rows are NOT an acceptable answer (rows for a source Hy refuses, or models that differ), else None."""
    reason, rows = doeff_hy_reader.read_forms(source)
    if reason:
        assert rows == []
        return Comparison(reason, None)
    reader = HyReader()
    try:
        got = build_forms(rows, source, "<test>", reader)
    except HY_REFUSES:
        return Comparison("build", None)
    expected = hy_models(source, reader)
    if expected is None:
        return Comparison("same", "rows built into models for a source Hy refuses")
    if len(expected) != len(got):
        return Comparison("same", f"{len(expected)} forms != {len(got)}")
    for position, (a, b) in enumerate(zip(expected, got, strict=True)):
        found = difference(a, b, f"[{position}]")
        if found:
            return Comparison("same", found)
    return Comparison("same", None)


def hy_files(root: Path) -> list[Path]:
    found = []
    for directory, subdirectories, files in os.walk(root):
        subdirectories[:] = sorted(d for d in subdirectories if d not in SKIPPED_DIRS)
        found.extend(Path(directory) / name for name in sorted(files) if Path(name).suffix in HY_SUFFIXES)
    return found


# ---- the module ------------------------------------------------------------------------------------------------------------------------------


def test_the_module_reads_a_source_into_rows() -> None:
    assert doeff_hy_reader.read_forms('(print "hi")') == (
        "",
        [("expr", 1, 1, 1, 12, "", 2), ("identifier", 1, 2, 1, 6, "print", 0), ("string", 1, 8, 1, 11, '"hi"', 0)],
    )
    assert doeff_hy_reader.read_forms("") == ("", [])
    assert isinstance(doeff_hy_reader.version(), str)


def test_a_source_it_does_not_read_gives_the_reason_and_no_rows() -> None:
    assert doeff_hy_reader.read_forms("(a") == ("issues", [])
    assert doeff_hy_reader.read_forms("#tag (a)") == ("tagged", [])
    assert doeff_hy_reader.read_forms("(a\x0bb)") == ("issues", [])


# ---- the shapes that tell a reader from a text search -----------------------------------------------------------------------------------------


EXAMPLES = {
    "a name in a string": '(print "(import os)")\n(import json)',
    "a comment": "; (import os)\n(import json) ; tail",
    "a bracket string": "(setv text #[[(import os)]])\n(setv t2 #[x[a]b]x])",
    "a shebang": "#!/usr/bin/env hy\n(print 1)",
    "numbers": "[1 -2 3.5 1e3 0x1F 1j 1_000 +inf .5]",
    "dotted names": "(.append xs 1) (os.path.join a b) a.b.c ..a ...",
    "keywords": "(f :a 1 :b-c 2 :d? 3)",
    "every string kind": 'f(x) "p" r"r\\n" b"b" f"{x}" fr"{x}\\n" rf"{x}" br"b" rb"b" #[[br]] #[f[{x}]f] #[x[a]x]',
    "an f-string with a string in its field": 'f"{(.join ", " xs)}" f"a{x !r :>{w}}b" f"{x =}"',
    "an escape": '"a\\nb\\u00e9\\x41\\\\" "\\""',
    "a multiline string": '"ab\ncd" x',
    "multibyte": '(é \u65e5\u672c "ü" :ключ)',
    "tabs and carriage returns": "(a\r\n\tb\r\n  c)",
    "quotes": "'a `(b ~c ~@d) '(e) ~(f)",
    "unpacks": "(f #* a #** b)",
    "annotations": "(setv #^ int x 1 #^ (list int) y [])",
    "a discard": "(a #_ b c) #_ (d e) f #_ g",
    "the empty keyword": "(: x T) (setv #^ (: a b) y 1)",
    "sequences": "[a [b]] {1 2} #(a b) #{a b} ((a))",
    "unicode in a comment": "; \u65e5\u672c\u8a9e\n(a)",
    "empty sequences": "() [] {} #() #{}",
    "no final newline": "(a)",
    "a keyword before a string": ':k"x"',
}


@pytest.mark.parametrize("source", EXAMPLES.values(), ids=EXAMPLES.keys())
def test_the_example_builds_the_models_hy_reads(source: str) -> None:
    outcome, problem = compare(source)
    assert problem is None
    assert outcome == "same"


GIVE_UP = {
    "a reader macro": "#tag x",
    "an unclosed form": "(a (b)",
    "a stray closer": "(a))",
    "a quote ends the identifier in Hy": "(a b'c)",
    "a prefix Hy does not take": '(a F"x")',
    "an identifier before a string": '(a x"y")',
    "a keyword with a dot": "(a :b.c)",
    "a mark with nothing": "(a ')",
    "a discard at the end": "(a #_)",
    "a discard chain": "#_ #_ a b",
    "a long unpack tag": "#*x",
    "an f-string with a comment in its field": 'f"{x ; c\n}"',
    "a discarded form Hy refuses": "#_ a..b",
    "a discard in an annotation": "#^ int #_ x y",
}


@pytest.mark.parametrize("source", GIVE_UP.values(), ids=GIVE_UP.keys())
def test_the_reader_gives_up_where_it_could_read_differently_from_hy(source: str) -> None:
    reason, rows = doeff_hy_reader.read_forms(source)
    assert reason in {"issues", "tagged"}
    assert rows == []


# ---- the files of this repository ---------------------------------------------------------------------------------------------------------------


def test_every_hy_file_of_doeff_builds_the_models_hy_reads() -> None:
    files = hy_files(REPO)
    assert len(files) > 100, f"too few .hy files under {REPO}: {len(files)}"
    results = [(path, *compare(path.read_text(encoding="utf-8"))) for path in files]
    outcomes = Counter(outcome for _, outcome, _ in results)
    print(f"read_forms over {len(files)} files: {dict(outcomes)}")
    for path, outcome, _ in results:
        if outcome != "same":
            print(f"  fell back to hy.reader -- {path.relative_to(REPO)}: {outcome}")
    assert [f"{path.relative_to(REPO)}: {problem}" for path, _, problem in results if problem] == []
    assert outcomes["same"] > len(files) // 2, f"most files must be read by the Rust reader: {dict(outcomes)}"


# ---- mutations -----------------------------------------------------------------------------------------------------------------------------


MUTATION_CHARS = '()[]{}"\'`~#;\\ \n:.^_*@'
MUTATION_INSERTS = ["#_", "#*", "#^", 'f"', 'r"', "~@", "#[[", ":", "'"]


def mutate(source: str, generator: random.Random) -> str:
    """One random edit of `source`: delete a character, insert a character that means something to a reader, cut it short, copy a piece, or insert a reader token."""
    at = generator.randrange(len(source) + 1)
    choice = generator.randrange(5)
    if choice == 0 and source:
        return source[: at - 1] + source[at:] if at else source[1:]
    if choice == 1:
        return source[:at] + generator.choice(MUTATION_CHARS) + source[at:]
    if choice == 2:
        return source[:at]
    if choice == 3 and source:
        other = generator.randrange(len(source))
        return source[:at] + source[other : other + 3] + source[at:]
    return source[:at] + generator.choice(MUTATION_INSERTS) + source[at:]


def test_a_broken_source_is_read_as_hy_reads_it_or_not_read() -> None:
    generator = random.Random(20261220)
    files = [path for path in hy_files(REPO) if 200 < path.stat().st_size < 6000]
    assert len(files) > 20
    chosen = generator.sample(files, 20)
    mutants = [(path, mutate(source, generator)) for path in chosen for source in [path.read_text(encoding="utf-8")] * 40]
    results = [(path, mutant, *compare(mutant)) for path, mutant in mutants]
    outcomes = Counter(outcome for _, _, outcome, _ in results)
    print(f"{len(results)} mutants of {len(chosen)} files: {dict(outcomes)}")
    assert [f"{path.relative_to(REPO)}: {problem}\n--- mutant ---\n{mutant[:400]}" for path, mutant, _, problem in results if problem] == []
    assert outcomes["issues"] > 0, "mutations must reach the reader's give-up path"
