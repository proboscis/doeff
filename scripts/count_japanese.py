#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
"""Count the lines of the tracked files that contain Japanese letters.

The repository language is English. This check measures how far the tree is from that: it counts,
over every line of every tracked text file, the lines with at least one hiragana, katakana or kanji
letter. It only counts; it translates and changes nothing.

Left out: binary files (a NUL byte in the first 8 KiB, which covers images), ``publications/``
(moving to another repository), the directories in ``EXCLUDED_DIRS``, the files in ``KEEP_FILES``
(kept Japanese as a whole, each with its reason) and the paths under each ``--exclude`` prefix. Words
in ``KEEP`` (proper nouns that stay Japanese) are removed from a line before it is tested, and so are
the words in ``KEEP_IN`` within the one file named for them.

Usage::

    uv run --script scripts/count_japanese.py [ROOT] [--depth N] [--top N] [--table FILE]
        [--exclude PREFIX]... [--fail-on-any] [--files PATH ...]

The summary is markdown on stdout: the total, then lines and files per directory (to ``--depth``
path parts, default 1; ``--top`` rows, default all) and per extension, in a form that pastes into a
card. ``--table FILE`` writes ``file<TAB>line count<TAB>first line number`` for every file with a
hit (``-`` for stdout). ``--exclude PREFIX`` (repeatable) leaves out the paths that start with PREFIX
(packages that are leaving the repository). ``--fail-on-any`` exits 1 when the total is not 0 and
names every file with a hit on stderr (``path:first line: N lines``).

``--files PATH ...`` reads only the named files (paths relative to ROOT) instead of the whole tree,
and writes no summary. The commit hook (the ``no-japanese`` hook of ``.pre-commit-config.yaml`` and
the plain hook ``scripts/git-hooks/pre-commit``) runs ``--fail-on-any --files`` on the staged files,
so that the commit that writes Japanese text is stopped where it is written; the daily stage still
reads the whole tree. Standard library only.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from collections import Counter
from collections.abc import Iterator
from pathlib import Path, PurePosixPath

# Hiragana (U+3041-U+3096), katakana (U+30A1-U+30FA), the prolonged sound mark (U+30FC), the iteration mark
# (U+3005), CJK extension A (U+3400-U+4DBF) and the CJK unified ideographs (U+4E00-U+9FFF).
JAPANESE = re.compile("[\u3041-\u3096\u30a1-\u30fa\u30fc\u3005\u3400-\u4dbf\u4e00-\u9fff]")

# Words that stay Japanese: proper nouns (a name of a person, a place, a product) and fixed spellings
# that code matches, each with the reason it cannot be translated.
KEEP: tuple[str, ...] = ()

# Words that stay Japanese in one file only: the Japanese words that a detector of Japanese provenance matches (its
# patterns must spell them as they are written) and the test inputs that name them. Kept per file so that the same
# words left untranslated anywhere else are still counted. Each word is the Japanese for the English beside it in the
# same pattern; a translated word would stop the detector from finding the Japanese text it is there to find.
_PROVENANCE_SPEAKERS: tuple[str, ...] = ("利用者", "ユーザー", "オペレーター")  # "user", "user", "operator"
_VERBATIM_WORDS: tuple[str, ...] = ("逐語", "原文")  # "verbatim", "original text"
# The earlier spelling of the deff reason marker ("cannot be a defk"). doeff-linter still reads it beside the configured
# marker (LEGACY_REASON_MARKER), so its source, its docs and the test inputs that check that the earlier spelling is read spell it.
_LEGACY_DEFF_MARKER: tuple[str, ...] = ("defk にできない",)
# The words of "ditto" that DOEFF111 refuses as a deff reason ("ditto", "same as above", "same as above", "same as
# before", "ditto"): the rule matches the Japanese words themselves, so its source, its docs and its test inputs spell them.
_DITTO_WORDS: tuple[str, ...] = ("同上", "上と同じ", "上に同じ", "前と同じ", "同前")
# The closed vocabulary of DOEFF209's reason comment, which repositories write in their Hy comments and the code matches
# as written: the marker ("reason for refetching on time"), "the other party has no change notification", "write
# only" (with: liveness mark, report, lease extension), "reconnect only while unreachable", and two spellings of the
# records service's change signal ("records service", "records change signal").
_TIMED_REFETCH_VOCABULARY: tuple[str, ...] = (
    "時間で取り直す理由", "相手に変更の知らせが無い",
    "書くだけ: 生存の印", "書くだけ: 報告", "書くだけ: 期限の延長", "書くだけ",
    "届かない間だけの繋ぎ直し", "記録のservice", "記録の service", "記録の変更の合図",
)
# The messages of the machine check slot (a tool outside this repository) that doeff-linter's slot tests read from its
# stderr: "full, so waiting", "holding", "waiting is", "took", "not run".
_CHECK_SLOT_MESSAGES: tuple[str, ...] = ("埋まっているので待つ", "保持", "待つのは", "を取った", "は未実行")
KEEP_IN: dict[str, tuple[str, ...]] = {
    "scripts/check_no_operator_quotes.py": (*_PROVENANCE_SPEAKERS, *_VERBATIM_WORDS),
    "tests/misc/test_check_no_operator_quotes.py": (*_PROVENANCE_SPEAKERS, *_VERBATIM_WORDS),
    "scripts/find_internal_leftovers.py": (
        *_PROVENANCE_SPEAKERS,
        "持ち主の会話",  # "the owner's conversation" (a conversation role)
        "持ち主",  # "owner"
        # decision words after a speaker: decision, ruling, instruction, judgement, answer, wish, request
        "決定", "裁定", "指示", "判断", "答え", "要望", "依頼書", "依頼",
        # conversation roles of the private tooling: secretary's conversation, patrol, deploy owner, reception's
        # conversation, the assignee's conversation ("依頼書", "request form", is above)
        "秘書の会話", "見回り", "配備の担当", "受付の会話", "担当の会話",
        "会社", "社内", "勤め先",  # employer: company, in-house, workplace
        # personal TODO words: later (twice), to be checked, memo, myself, to remember, forget
        "あとで", "後で", "要確認", "メモ", "自分", "覚え", "忘れ",
    ),
    "packages/doeff-linter/docs/SPECIFICATION.md": (
        *_LEGACY_DEFF_MARKER, *_DITTO_WORDS, *_TIMED_REFETCH_VOCABULARY,
    ),
    "packages/doeff-linter/src/project/defn_to_defk.rs": (
        *_LEGACY_DEFF_MARKER,
        "defn のまま",  # "stays a defn": the other spelling of the keep-a-defn marker, written in existing comments
    ),
    "packages/doeff-linter/src/project/explain.rs": _DITTO_WORDS,
    "packages/doeff-linter/src/project/reason_comment.rs": (*_LEGACY_DEFF_MARKER, *_DITTO_WORDS),
    "packages/doeff-linter/src/project/rule.rs": _TIMED_REFETCH_VOCABULARY,
    "packages/doeff-linter/src/project/settings.rs": _LEGACY_DEFF_MARKER,
    "packages/doeff-linter/src/project/timed_refetch.rs": _TIMED_REFETCH_VOCABULARY,
    "packages/doeff-linter/tests/check_slot.rs": _CHECK_SLOT_MESSAGES,
    "packages/doeff-linter/tests/fixtures/program_sleep/waits.hy": _LEGACY_DEFF_MARKER,
    # Test inputs on Japanese text, which the linter reads in the repositories it checks: a module tag ("billing")
    # and a module name ("Japanese") whose UTF-16 positions are checked, the CJK retired word "seat" (no ASCII
    # word boundary) and the Japanese form of a semantic pattern ("conversation", "meaning").
    "packages/doeff-linter/tests/layer_rules/definitions.rs": (*_LEGACY_DEFF_MARKER, *_DITTO_WORDS),
    "packages/doeff-linter/tests/layer_rules/layers.rs": ("請求", "日本.語"),
    "packages/doeff-linter/tests/layer_rules/main.rs": ("席", "会話", "意味は"),
    "packages/doeff-linter/tests/layer_rules/retired.rs": ("席", "会話", "意味は"),
    "packages/doeff-linter/tests/layer_rules/services.rs": _TIMED_REFETCH_VOCABULARY,
    "packages/doeff-linter/tests/semantic_rules.rs": (*_LEGACY_DEFF_MARKER, *_DITTO_WORDS),
    # Test inputs on Japanese text: a line of the letter "day" truncated without splitting a letter, and a short line.
    "packages/doeff-linter/src/logging.rs": ("日", "短い"),
    # Test inputs on Japanese text: UTF-16 columns of "name", "outer.world" and "no newline at the end".
    "packages/doeff-linter/src/position.rs": ("名前", "外.世界", "末尾に改行なし"),
    # Test input: the CJK retired word "seat" next to other CJK letters ("deliver to the seat") still stands alone.
    # Japanese docstring vocabulary the responsibility check reads: joining words ("and", "also", "while", ...), comma
    # forms that do not join ("about,", "as,", "however,", ...), vague verbs ("process", "handle", "manage", "deal
    # with", "various", ...) and the test inputs built from them.
    "packages/doeff-linter/src/project/entity_cohesion/responsibility.rs": (
        "し、", "て、", "んで、", "いで、", "また", "および", "かつ", "と同時に", "ながら", "たうえで", "た上で", "さらに",
        "とともに", "つつ", "しかし", "について、", "として、", "によって、", "において、", "に対して、", "に関して、",
        "に際して、", "に従って、", "に沿って、", "に応じて、", "にとって、", "を通して、", "を通じて、", "にわたって、",
        "をもって、", "ただし、", "もし、", "少し、", "処理する", "処理を行う", "扱う", "管理する", "対応する", "色々",
        "いろいろ", "諸々", "雑多", "この周期に取り置く数を、割合と持ち越しから決めるため。続きの説明はここに書き、別の文にする。",
        "盤を読んで、配りを決めるため。", "宣言について、名を引くため。", "要求を処理する。",
    ),
    "packages/doeff-linter/src/project/retired.rs": ("席へ届ける", "席"),
    # Test input: a :post annotation that is a prose string ("answer of body") with Japanese text. Kept as is because
    # changing this file would change the linter's build-input key and force a recount of its finding baseline.
    "packages/doeff-linter/src/project/bare_calls.rs": ("body の答え",),
    # Test inputs of a layer description ("translation", "how the other party talks", "real or simulated", "only a
    # rewording?"): the cache keys pinned beside them were computed from these words.
    "packages/doeff-linter/src/project/semantic.rs": ("翻訳", "相手の話し方", "本物か模擬か", "言い換えだけか"),
}
# This file spells every word above.
KEEP_IN["scripts/count_japanese.py"] = tuple(dict.fromkeys(word for words in KEEP_IN.values() for word in words))

# Files that stay Japanese as a whole, each with the reason it cannot be translated.
KEEP_FILES: dict[str, str] = {
    "packages/doeff-linter/tests/proxy_key_contract.json": (
        "a byte-for-byte copy of the jev proxy's key-rule sample (tests/key_contract.json of that repository); each key is"
        " the sha256 of its body, so the text cannot change in one repository only"
    ),
    "packages/doeff-linter/data/semantic_calibration.json": (
        "copies of definitions from a downstream repository whose answer probabilities were measured as written;"
        " translating the sources would change what the calibration watch measures"
    ),
    "packages/doeff-job/src/runtime_env.rs": (
        "the reasons a runtime env is refused are the 400 messages the coordinator sends and the senders' tools and doeff-cluster's tests read in Japanese;"
        " the Rust checks must spell them as the Hy checks they replaced did"
    ),
    "packages/doeff-job/tests/fixtures/runtime_env_golden.json": (
        "what the Hy runtime env types and rules answered, recorded before they moved; the refusal texts are compared whole"
    ),
    "packages/doeff-job/src/declaration.rs": (
        "the reasons a declaration row is refused are the 400 messages the coordinator sends and the senders' tools and doeff-cluster's tests read in"
        " Japanese; the Rust reading must spell them as the Hy reading it replaced did"
    ),
    "packages/doeff-job/src/entry_probe.rs": (
        "the reasons the entry probe refuses a service row are shown in the worker's status and read in Japanese by doeff-cluster's tests;"
        " the Rust rule must spell them as the Hy rule it replaced did"
    ),
    "packages/doeff-job/src/cgroup_memory.rs": (
        "the reasons a memory reading failed are shown in the worker's log in Japanese; the Rust reading must spell them as the Hy reading it replaced did"
    ),
    "packages/doeff-job/src/warm_room.rs": (
        "the reasons a preparation ahead of its job is refused reach the job that waits for it in Japanese; the Rust rule must spell them as the Hy rule it"
        " replaced did"
    ),
    "packages/doeff-job/src/service_build.rs": (
        "the reasons a job written in a system is refused are the messages the declaration tool prints and doeff-cluster's tests read in Japanese;"
        " the Rust checks must spell them as the Hy ones they replaced did"
    ),
    "packages/doeff-job/src/task_claims.rs": (
        "the reasons a claim of a detached task is refused are the 400 messages the coordinator sends and the errors its senders raise, read in Japanese by doeff-cluster's tests;"
        " the Rust rules must spell them as the Hy rules they replaced did"
    ),
    "packages/doeff-job/src/group_limit.rs": (
        "the reasons a declared group limit is refused are the 400 messages the coordinator sends and the errors its senders raise, read in Japanese by doeff-cluster's tests;"
        " the Rust rules must spell them as the Hy rules they replaced did"
    ),
    "packages/doeff-job/tests/fixtures/task_claims_golden.json": (
        "what the Hy rules on a task's claims and on group limits answered before they moved to Rust; the refusal texts are compared whole"
    ),
    "packages/doeff-job/tests/fixtures/service_build_rules_golden.json": (
        "what the Hy rules answered before they moved to Rust, the refusal texts whole; the replay compares them character for character"
    ),
    **{
        f"packages/doeff-watch/src/{name}.rs": (
            "the watcher's stderr lines and refusals are the same lines as the doeff-cluster Python shim's"
            " (doeff_cluster._worker.entry.shim and line_stamp in doeff-agent-tools); the worker, its contract tests and"
            " the log readers match them, and both watchers must write the same lines"
        )
        for name in ("feed", "file_feed", "flags", "job", "main", "owner", "reap", "ship")
    },
}

# Moving to another repository, so not counted here.
EXCLUDED_PREFIXES: tuple[str, ...] = ("publications/",)
EXCLUDED_DIRS = frozenset({".git", ".venv", "node_modules", "target", "__pycache__"})
SNIFF_BYTES = 8192


def _is_counted(rel: str, excluded: tuple[str, ...]) -> bool:
    """Return whether a repository-relative POSIX path is included in the Japanese-line scan."""
    return (
        not rel.startswith((*EXCLUDED_PREFIXES, *excluded))
        and rel not in KEEP_FILES
        and not set(rel.split("/")[:-1]) & EXCLUDED_DIRS
    )


def tree_files(root: Path, excluded: tuple[str, ...] = ()) -> list[str]:
    """Return the files to look at, as POSIX paths relative to ``root`` (none under an ``excluded`` prefix)."""
    listed = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"], capture_output=True, check=False
    )
    names = (
        [n for n in listed.stdout.decode("utf-8", "replace").split("\0") if n]
        if listed.returncode == 0
        else list(walk(root))
    )
    return sorted(n for n in names if _is_counted(n, excluded))


def named_files(root: Path, names: list[str], excluded: tuple[str, ...] = ()) -> list[str]:
    """Return the counted named files as POSIX paths relative to ``root``."""
    base = root.resolve()
    rels = (
        (Path(n).resolve().relative_to(base) if Path(n).is_absolute() else Path(n)).as_posix()
        for n in names
    )
    return sorted({r for r in rels if _is_counted(r, excluded)})


def walk(root: Path) -> Iterator[str]:
    for here, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if d not in EXCLUDED_DIRS]
        yield from ((Path(here) / n).relative_to(root).as_posix() for n in names)


def japanese_lines(root: Path, rel: str) -> list[int]:
    """Return the 1-based numbers of the lines of one file that contain Japanese letters."""
    path = root / rel
    try:
        if path.is_symlink() or not path.is_file():
            return []
        data = path.read_bytes()
    except OSError:
        return []
    if b"\0" in data[:SNIFF_BYTES]:
        return []
    hits = []
    for number, line in enumerate(data.decode("utf-8", "replace").splitlines(), 1):
        for word in (*KEEP, *sorted(KEEP_IN.get(rel, ()), key=len, reverse=True)):
            line = line.replace(word, "")
        if JAPANESE.search(line):
            hits.append(number)
    return hits


def group_of(rel: str, depth: int) -> str:
    parts = rel.split("/")[:-1]
    return "/".join(parts[:depth]) + "/" if parts else "(root)"


def extension_of(rel: str) -> str:
    return PurePosixPath(rel).suffix.lower() or "(none)"


def table(title: str, rows: Counter[str], files: Counter[str], top: int) -> list[str]:
    head = [f"### By {title.lower()}", "", f"| {title} | lines | files |", "|---|---:|---:|"]
    body = [f"| `{key}` | {lines:,} | {files[key]:,} |" for key, lines in rows.most_common(top or None)]
    return [*head, *body, ""]


def main(argv: list[str] | None = None) -> int:
    """Run the Japanese-line counter CLI."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("root", nargs="?", default=".")
    parser.add_argument("--depth", type=int, default=1)
    parser.add_argument("--top", type=int, default=0)
    parser.add_argument("--table", metavar="FILE")
    parser.add_argument("--exclude", metavar="PREFIX", action="append", default=[])
    parser.add_argument("--fail-on-any", action="store_true")
    parser.add_argument(
        "--files",
        metavar="PATH",
        nargs="+",
        help="read only these files (relative to ROOT) and write no summary - the commit hook's form",
    )
    args = parser.parse_args(argv)
    root = Path(args.root)
    excluded = tuple(args.exclude)
    candidates = tree_files(root, excluded) if args.files is None else named_files(root, args.files, excluded)

    per_file = {}
    for rel in candidates:
        hits = japanese_lines(root, rel)
        if hits:
            per_file[rel] = hits

    total_lines = sum(len(h) for h in per_file.values())
    if args.files is None:
        by_dir: Counter[str] = Counter()
        dir_files: Counter[str] = Counter()
        by_ext: Counter[str] = Counter()
        ext_files: Counter[str] = Counter()
        for rel, hits in per_file.items():
            for rows, files, key in (
                (by_dir, dir_files, group_of(rel, args.depth)),
                (by_ext, ext_files, extension_of(rel)),
            ):
                rows[key] += len(hits)
                files[key] += 1

        not_counted = ", ".join(f"`{prefix}`" for prefix in (*EXCLUDED_PREFIXES, *excluded))
        report = [
            "## Lines with Japanese letters",
            "",
            f"**Total: {total_lines:,} lines in {len(per_file):,} files** ({not_counted} not counted)",
            "",
            *table("Directory", by_dir, dir_files, args.top),
            *table("Extension", by_ext, ext_files, args.top),
        ]
        sys.stdout.write("\n".join(report) + "\n")

    if args.table:
        lines = [f"{rel}\t{len(h)}\t{h[0]}" for rel, h in sorted(per_file.items())]
        text = "\n".join(lines) + ("\n" if lines else "")
        if args.table == "-":
            sys.stdout.write(text)
        else:
            Path(args.table).write_text(text, encoding="utf-8")

    if args.fail_on_any and total_lines:
        for rel, hits in sorted(per_file.items()):
            print(f"{rel}:{hits[0]}: {len(hits)} lines", file=sys.stderr)
        print(f"count_japanese: {total_lines} lines in {len(per_file)} files", file=sys.stderr)
        print(
            "Translate these lines to English, or add a KEEP_IN/KEEP_FILES entry in scripts/count_japanese.py with the reason they stay.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
