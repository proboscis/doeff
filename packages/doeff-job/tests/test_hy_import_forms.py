"""`hy_import_forms`: the import and require forms of a Hy source, read by the Rust Hy reader, answer what the `hy.read-many` walk of doeff-cluster answered.

The walk is `imported-names` of doeff-agent-tools' `packages/doeff-cluster/src/doeff_cluster/_worker/core/code_plan.hy` (the Hy branch), written out here in Python. The tests hold the Rust
function to it: the same answer for every `.hy` file of doeff and of doeff-agent-tools (the file count is checked, so an empty tree cannot pass), and for the shapes that tell a reader from a text search.
"""
import os
import subprocess
import sys
import sysconfig
from pathlib import Path

import doeff_job
import hy
import pytest

REPO = Path(__file__).resolve().parents[3]
# doeff-agent-tools sits next to doeff (its uv.lock points at ../doeff).
AGENT_TOOLS = REPO.parent / "doeff-agent-tools"
SKIPPED_DIRS = {".venv", "node_modules", "target", ".git", "__pycache__"}
HY_SUFFIXES = {".hy", ".hyk", ".hyp"}


def import_rows(items: list) -> tuple[tuple[int, str, tuple[str, ...]], ...]:
    """The rows of one `import` or `require` form's items (a keyword skipped together with its value, a module opening a row, a list after it filling the row's taken names)."""
    rows: tuple[tuple[int, str, tuple[str, ...]], ...] = ()
    skip = False
    for item in items:
        if skip:
            skip = False
            continue
        if isinstance(item, hy.models.Keyword):
            skip = True
            continue
        if isinstance(item, hy.models.Symbol):
            name = str(item)
            dots = len(name) - len(name.lstrip("."))
            rows = (*rows, (dots, ".".join(hy.mangle(part) for part in name.lstrip(".").split(".") if part), ()))
        elif isinstance(item, hy.models.Expression) and item and isinstance(item[0], hy.models.Symbol) and str(item[0]).strip(".") == "":
            rest = list(item[1:])
            relative = bool(rest) and str(rest[0]) == "None"
            dots = len(str(item[0])) if relative else 0
            parts = rest[1:] if relative else rest
            rows = (*rows, (dots, ".".join(hy.mangle(str(part)) for part in parts), ()))
        elif isinstance(item, hy.models.List) and rows:
            dots, name, names = rows[-1]
            rows = (*rows[:-1], (dots, name, (*names, *(hy.mangle(str(x)) for x in item if isinstance(x, hy.models.Symbol)))))
    return rows


def walk_rows(form: hy.models.Object) -> tuple[tuple[int, str, tuple[str, ...]], ...]:
    own: tuple[tuple[int, str, tuple[str, ...]], ...] = ()
    if isinstance(form, hy.models.Expression) and form and isinstance(form[0], hy.models.Symbol) and str(form[0]) in ("import", "require"):
        own = import_rows(list(form[1:]))
    below = tuple(row for x in form for row in walk_rows(x)) if isinstance(form, hy.models.Sequence) else ()
    return (*own, *below)


def hy_walk(text: str, filename: str = "<test>") -> tuple[tuple[int, str, tuple[str, ...]], ...] | None:
    """The Hy branch of `imported-names` (code_plan.hy), with the names mangled. None where `hy.read-many` fails."""
    try:
        return tuple(row for form in hy.read_many(text, filename=filename) for row in walk_rows(form))
    except Exception:
        return None


def rust_answer(text: str) -> tuple[tuple[int, str, tuple[str, ...]], ...] | None:
    """`hy_import_forms` with the mangle the caller applies."""
    rows = doeff_job.hy_import_forms(text)
    if rows is None:
        return None
    return tuple(
        (dots, ".".join(hy.mangle(part) for part in name.split(".") if part), tuple(hy.mangle(taken) for taken in names)) for dots, name, names in rows
    )


def hy_files(root: Path) -> list[Path]:
    found = []
    for directory, subdirectories, files in os.walk(root):
        subdirectories[:] = sorted(d for d in subdirectories if d not in SKIPPED_DIRS)
        found.extend(Path(directory) / name for name in sorted(files) if Path(name).suffix in HY_SUFFIXES)
    return found


def mismatches(files: list[Path], root: Path) -> list[str]:
    """One line per file whose Rust answer differs from the walk. A source `hy.read-many` rejects must be rejected (None) by the Rust reader too."""
    differing = []
    for path in files:
        text = path.read_text(encoding="utf-8")
        expected = hy_walk(text, str(path))
        got = rust_answer(text)
        if expected is None:
            if got is not None:
                differing.append(f"{path.relative_to(root)}: Hy cannot read it, the Rust reader answered {got}")
        elif got != expected:
            differing.append(f"{path.relative_to(root)}: Hy walk {expected} != Rust {got}")
    return differing


def test_every_hy_file_of_doeff_answers_what_the_hy_walk_answers() -> None:
    files = hy_files(REPO)
    assert len(files) > 100, f"too few .hy files under {REPO}: {len(files)}"
    assert mismatches(files, REPO) == []


def test_every_hy_file_of_doeff_agent_tools_answers_what_the_hy_walk_answers() -> None:
    if not AGENT_TOOLS.is_dir():
        pytest.skip(f"doeff-agent-tools is not next to doeff ({AGENT_TOOLS})")
    files = hy_files(AGENT_TOOLS)
    assert len(files) > 100, f"too few .hy files under {AGENT_TOOLS}: {len(files)}"
    assert mismatches(files, AGENT_TOOLS) == []


# ---- the shapes that tell a reader from a text search ---------------------------------------------------------------------------------------------


EXAMPLES = {
    "a name in a string": '(print "(import os)")\n(import json)',
    "a name in a comment": "; (import os)\n(import json)",
    "a name in a bracket string": '(setv text #[[(import os)]])\n(import json)',
    "a require inside when": "(when x (require doeff-hy.macros [defk]))",
    "a dot-only relative import": "(import . [a])",
    "two dots only": "(import .. [a b])",
    "a relative name": "(import .foo)\n(import ..foo.bar [x y])",
    "an explicit relative name": "(import (. None b))\n(import (.. None a b))",
    "a dotted name": "(import doeff-hy.macros :as m)",
    "a taken list": "(import os.path [join :as j])",
    "a discarded form": "#_ (import os)\n(import json)",
    "a quoted form": "'(import q)\n`(import ~x)",
    "a form in an f-string": 'f"{(import fz)}"',
    "a star": "(import a *)",
    "a keyword and its value": "(import a :as b c)\n(require m :readers [r] [x])",
}


@pytest.mark.parametrize("text", EXAMPLES.values(), ids=EXAMPLES.keys())
def test_the_example_answers_what_the_hy_walk_answers(text: str) -> None:
    expected = hy_walk(text)
    assert expected is not None
    assert rust_answer(text) == expected


def test_the_examples_are_not_all_empty() -> None:
    answers = {name: rust_answer(text) for name, text in EXAMPLES.items()}
    assert answers["a name in a string"] == ((0, "json", ()),)
    assert answers["a name in a comment"] == ((0, "json", ()),)
    assert answers["a require inside when"] == ((0, "doeff_hy.macros", ("defk",)),)
    assert answers["a dot-only relative import"] == ((1, "", ("a",)),)
    assert answers["an explicit relative name"] == ((1, "b", ()), (2, "a.b", ()))


@pytest.mark.parametrize("text", ["(import a", "(import a))", '(print "x)', "(import a]"])
def test_a_source_the_reader_cannot_read_to_its_end_is_none(text: str) -> None:
    assert hy_walk(text) is None
    assert doeff_job.hy_import_forms(text) is None


def test_the_rows_are_tuples_of_the_declared_type() -> None:
    rows = doeff_job.hy_import_forms("(import a.b [c d])")
    assert rows == [(0, "a.b", ("c", "d"))]
    assert isinstance(rows[0], tuple) and isinstance(rows[0][2], tuple)


def test_importing_the_module_leaves_the_gil_off_on_a_free_threaded_python() -> None:
    if not sysconfig.get_config_var("Py_GIL_DISABLED"):
        pytest.skip(f"{sys.version.split()[0]} is not a free-threaded build, so the GIL has no state to keep")
    probe = "import sys; import doeff_job; print(sys._is_gil_enabled())"
    result = subprocess.run([sys.executable, "-c", probe], capture_output=True, text=True, check=True)
    assert result.stdout.strip() == "False", result.stderr
