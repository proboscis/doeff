"""The examples of the second English post, "Yield and async" (docs/articles/yield-and-async.md), run with doeff
as they are and print what the post shows.

The fences are read the same way as for the first post (tests/test_docs_article_algebraic_effects.py):

- A fence starts with `~~~<language>` (``` fences are mermaid diagrams).
- When the first line of a python fence is `# <name>.py`, the fence is the whole of that file in
  examples/yield_and_async. When it is `# <name>.py (excerpt)`, the blank-line separated chunks are in that file as
  they are and in that order.
- A python fence without a first line of that form holds run lines: each line is a `__main__` line of an example
  file.
- A text fence equals one segment of an example file's output (the part under a "-- <key>: ..." heading).
  Conversely, every segment is shown by some text fence of the post (a segment added without being written into
  the post fails too).

The interpreter that runs the examples is, by default, the one running the tests (the repo's doeff). Setting
DOEFF_ARTICLE_PYTHON to the python of an environment that holds only the doeff wheels runs the same tests with those
wheels (the post says the examples run with doeff alone). The post writes await_handler in the form that needs no
(), so the 0.8.0 wheels do not run it — use wheels built from main (doeff, doeff-core-effects, doeff-vm) or the next
release. A --with environment is gone when the command ends, so run pytest inside it:

    uv run --no-project --with <doeff wheel> --with <doeff-core-effects wheel> --with <doeff-vm wheel> \\
        bash -c 'DOEFF_ARTICLE_PYTHON="$(python -c "import sys; print(sys.executable)")" \\
            env -u VIRTUAL_ENV uv run pytest tests/test_docs_article_yield_and_async.py'

The text is checked too: no line says an AI wrote it; the words that read only as swapping out IO (swap, fake,
mock, real I/O) stay inside the section whose heading starts with "## I/O" (the subject is algebraic effects — the
post must not shrink into a story about swapping IO); and the first and second posts link to each other.
"""

from __future__ import annotations

import itertools
import re
import subprocess
import sys
from pathlib import Path

import pytest
from doeff_core_effects import ReadEnvironment, subprocess_handler

from doeff import run, with_handlers
from tests.cli.cli_child import with_settings

ROOT = Path(__file__).resolve().parents[1]
ARTICLE = ROOT / "docs" / "articles" / "yield-and-async.md"
FIRST_ARTICLE = ROOT / "docs" / "articles" / "algebraic-effects-in-python.md"
EXAMPLES = ROOT / "examples" / "yield_and_async"
EXAMPLE_FILES = ("greet.py", "drive.py", "stream.py")
# The time limit of one child, in seconds, before it is stretched for load. One run takes about 1 second (mostly the
# doeff import).
CHILD_DEADLINE_SECONDS = 50

_FENCE = re.compile(r"^~~~(?P<language>\w*)\n(?P<body>.*?)^~~~$", re.MULTILINE | re.DOTALL)
_HEADER = re.compile(r"# (?P<name>\w+\.py)(?P<excerpt> \(excerpt\))?")
_SEGMENT = re.compile(r"^-- ([\w ]+): .*$\n", re.MULTILINE)
# Words that read only as swapping out IO. Used outside the IO example section (the section whose heading starts
# with "## I/O"), they make the post read as a story about swapping IO.
_IO_ONLY_WORDS = re.compile(r"\b(swap\w*|fake\w*|mock\w*|real I/O)", re.IGNORECASE)
# The post has no line saying that an AI or an AI agent wrote it. Only sentence forms that claim authorship are
# looked for.
_AI_AUTHORSHIP = re.compile(
    r"\b(written|drafted|generated|authored)\s+(by|with)\s+(an?\s+)?(AI|LLM|agent|Claude|ChatGPT)\b"
    r"|\b(an?\s+)?(AI|LLM)(\s+agent)?\s+(wrote|drafted|generated|authored)\b",
    re.IGNORECASE,
)


def _fences() -> list[tuple[str, str, int]]:
    """The `~~~` fences of the post (language, body, first line) — every test compares the post's fences with the
    example files."""
    text = ARTICLE.read_text(encoding="utf-8")
    return [
        (found["language"], found["body"].rstrip("\n"), text.count("\n", 0, found.start()) + 1)
        for found in _FENCE.finditer(text)
    ]


def _header(body: str) -> re.Match[str] | None:
    """The first line that names which example file a python fence is, whole or as an excerpt (None when absent —
    a fence of run lines)."""
    return _HEADER.fullmatch(body.splitlines()[0]) if body else None


def _source(name: str) -> str:
    """The contents of the example file that a fence's first line names — what the fence is compared with."""
    return (EXAMPLES / name).read_text(encoding="utf-8").rstrip("\n")


def _python() -> str:
    """The interpreter that runs the examples — the repo's doeff by default; DOEFF_ARTICLE_PYTHON can point at an
    environment with doeff from PyPI."""
    entries = run(with_handlers([subprocess_handler], ReadEnvironment(("DOEFF_ARTICLE_PYTHON",))))
    return next((entry.value for entry in entries if entry.value), sys.executable)


def _printed(name: str, deadline_scale_factor: float) -> str:
    """The output of `python <name>` run in the example directory, as a reader would run it (neither the repo's
    conftest nor any pytest plugin is loaded)."""
    done = subprocess.run(
        with_settings([_python(), "-W", "error", name], {"DOEFF_PROFILE": None}),
        cwd=EXAMPLES,
        capture_output=True,
        text=True,
        timeout=CHILD_DEADLINE_SECONDS * deadline_scale_factor,
        check=False,
    )
    assert (done.returncode, done.stderr) == (0, ""), done.stderr[-3000:]
    return done.stdout.rstrip("\n")


def _segments(stdout: str) -> list[str]:
    """Split an example's output into segments, one per "-- <key>: ..." heading — each text fence of the post shows
    one segment."""
    parts = _SEGMENT.split(stdout)
    assert parts[0] == "", f"output before the first heading: {parts[0]!r}"
    return [parts[i + 1].rstrip("\n") for i in range(1, len(parts), 2)]


def _chunks(text: str) -> list[list[str]]:
    """Split an excerpt into the units looked for contiguously in the file (blank-line separated chunks) — an
    excerpt may skip chunks."""
    return [
        [line for line in block.splitlines() if line.strip()]
        for block in re.split(r"\n\s*\n", text.strip("\n"))
        if block.strip()
    ]


def excerpt_problem(excerpt: str, source: str) -> str | None:
    """A message naming the first chunk of the excerpt that is not in the file as it is and in order (None when all
    are) — so that an excerpt that drifts from its file is noticed."""
    lines = source.splitlines()
    start = 0
    for chunk in _chunks(excerpt):
        at = next(
            (
                i
                for i in range(start, len(lines) - len(chunk) + 1)
                if lines[i : i + len(chunk)] == chunk
            ),
            None,
        )
        if at is None:
            return f"chunk not in the file, or out of order: {chunk[0]!r}"
        start = at + len(chunk)
    return None


def io_words_outside_the_io_section(text: str) -> list[str]:
    """The lines outside the sections whose heading starts with "## I/O" that hold a word reading only as swapping
    out IO — to keep the post's subject on algebraic effects."""
    lines = text.splitlines()
    # for each line, the heading of the section it belongs to ("" before the first "## ")
    headings = itertools.accumulate(
        lines, lambda heading, line: line if line.startswith("## ") else heading, initial=""
    )
    return [
        f"{number}: {word[0]}: {line}"
        for number, (line, heading) in enumerate(zip(lines, list(headings)[1:], strict=True), 1)
        if not heading.startswith("## I/O") and (word := _IO_ONLY_WORDS.search(line))
    ]


_NAMED = [
    (body, line) for language, body, line in _fences() if language == "python" and _header(body)
]


@pytest.mark.parametrize(("body", "line"), _NAMED, ids=[f"line{line}" for _, line in _NAMED])
def test_named_fences_are_the_example_files(body: str, line: int) -> None:
    header = _header(body)
    assert header is not None
    name = header["name"]
    assert name in EXAMPLE_FILES, f"line {line} of the post names {name}, which is not in the example directory"
    source = _source(name)
    if header["excerpt"]:
        problem = excerpt_problem("\n".join(body.splitlines()[1:]), source)
        assert problem is None, f"line {line} of the post: {problem}"
    else:
        assert body == source, f"{name} at line {line} of the post differs from the whole example file"


def test_unnamed_python_fences_are_lines_the_examples_run() -> None:
    allowed = {
        line.strip()
        for name in EXAMPLE_FILES
        for line in _source(name).split('\nif __name__ == "__main__":')[1].splitlines()
    }
    stray = [
        (line, text)
        for language, body, line in _fences()
        if language == "python" and not _header(body)
        for text in body.splitlines()
        if text.strip() and text.strip() not in allowed
    ]
    assert stray == []


def test_text_fences_are_what_the_examples_print(deadline_scale_factor: float) -> None:
    segments = {
        f"{name}#{index}": segment
        for name in EXAMPLE_FILES
        for index, segment in enumerate(_segments(_printed(name, deadline_scale_factor)))
    }
    texts = [(line, body) for language, body, line in _fences() if language == "text"]
    unmatched = [(line, body) for line, body in texts if body not in segments.values()]
    assert unmatched == [], f"output fences of the post that match no example output: {unmatched}"
    unshown = [key for key, segment in segments.items() if segment not in {b for _, b in texts}]
    assert unshown == [], f"example output segments the post does not show: {unshown}"


def test_the_excerpt_check_finds_a_shortened_excerpt() -> None:
    source = "a = 1\n\n\nb = 2\nc = 3\n\n\nd = 4"
    assert excerpt_problem("a = 1\n\nd = 4", source) is None
    assert excerpt_problem("b = 2", source) is None
    assert excerpt_problem("d = 4\n\na = 1", source) == "chunk not in the file, or out of order: 'a = 1'"
    assert excerpt_problem("b = 2\nd = 4", source) == "chunk not in the file, or out of order: 'b = 2'"


def test_the_article_does_not_say_an_ai_wrote_it() -> None:
    lines = ARTICLE.read_text(encoding="utf-8").splitlines()
    found = [f"{n}: {line}" for n, line in enumerate(lines, 1) if _AI_AUTHORSHIP.search(line)]
    assert not found, "the post says an AI wrote it:\n" + "\n".join(found)


@pytest.mark.parametrize(
    "line",
    [
        "*Written by an AI agent that works on doeff for its maintainer.*",
        "*An AI agent wrote this post, and every example was run with doeff.*",
        "This post was generated with Claude.",
    ],
)
def test_the_ai_authorship_check_finds_the_lines_it_forbids(line: str) -> None:
    assert _AI_AUTHORSHIP.search(line)


def test_io_only_words_stay_in_the_io_section() -> None:
    found = io_words_outside_the_io_section(ARTICLE.read_text(encoding="utf-8"))
    assert not found, "words reading only as swapping out IO are outside the IO example section:\n" + "\n".join(found)


def test_the_io_word_check_reads_sections() -> None:
    text = (
        "# Title\nSwap the client.\n## Where a yield goes\na fake clock\n"
        "## I/O through an async library\nno real I/O, no mocks\n## Summary\nmock.patch\n"
    )
    assert [entry.split(": ")[1] for entry in io_words_outside_the_io_section(text)] == [
        "Swap",
        "fake",
        "mock",
    ]


def test_the_first_and_second_posts_link_to_each_other() -> None:
    assert "](algebraic-effects-in-python.md)" in ARTICLE.read_text(encoding="utf-8")
    assert "](yield-and-async.md)" in FIRST_ARTICLE.read_text(encoding="utf-8")
