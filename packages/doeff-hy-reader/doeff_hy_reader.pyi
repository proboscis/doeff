"""Type declarations of the native module `doeff_hy_reader` (the Rust source is src/)."""

from typing import Literal

Kind = Literal["expr", "list", "dict", "tuple", "set", "identifier", "keyword", "string", "prefix", "annotate"]

# (kind, start_line, start_column, end_line, end_column, text, child_count)
Row = tuple[Kind, int, int, int, int, str, int]

def read_forms(source: str) -> tuple[Literal["", "issues", "tagged"], list[Row]]:
    """Read Hy source with the Rust Hy reader: `(reason, rows)`.

    `reason` is `""` when the source was read. It is `"issues"` (a broken spot, or a spot where the Rust reader could read differently from Hy) or `"tagged"` (a reader
    macro `#tag form` is in the source) when it was not; `rows` is then empty and the caller reads the source with `hy.reader`.

    `rows` is a flat pre-order list: a form comes before the forms below it, which follow it in source order, and `child_count` is the number directly below it. The top
    level has no row of its own: its forms are the rows left when the first form's subtree has been taken, and so on. The positions are Hy's own: 1-based, the end
    included, the column counted in code points from the start of the line, only `\\n` starting a line. `text` is the source text of an `identifier` (a number is one),
    `keyword` (with the `:`) and `string` (any kind, prefix and quotes included, escapes unprocessed), the mark of a `prefix` (`'`, backquote, `~`, `~@`, `#*`, `#**`), and
    `""` for the others. An `annotate` row's two children are the annotation and the target, in source order. A `#_` form is not a row.
    """

def explain_refusal(source: str) -> tuple[Literal["issues", "tagged"], int, int, str] | None:
    """Why `read_forms` does not read `source`: None when it does, else `(reason, line, column, what)` -- the first place the reader doubted. A tool for finding out why a
    file falls back to `hy.reader`; the fallback itself needs only `read_forms`."""

def version() -> str:
    """The version string of the native module."""
