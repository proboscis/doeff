"""Build Hy models from the flat rows of the Rust reader (``doeff_hy_reader.read_forms``) -- what ``hy.read_many`` would answer.

``doeff_hy_reader.read_forms(source)`` answers the forms of a source in pre-order as rows ``(kind, start_line, start_column, end_line,
end_column, text, child_count)`` (positions are Hy's: 1-based, both ends included, counted in code points and ``"\\n"``). :func:`build_forms`
turns the rows into the top-level models. It is the second half of the Rust read path (the first half, reading the source, is the Rust
reader's; the install and the fallback to ``hy.reader`` are :mod:`doeff_hy_bytecode_guard._rust_read`'s). Hy is not changed
(ADR-DOE-HY-008 R1, R2): the models are Hy's own types, built the way ``HyReader`` leaves them.

What ``HyReader`` leaves on each model (and so what is built here -- :mod:`doeff_hy_bytecode_guard._tree_rebuild` documents the same):

- every model carries its four positions (``_start_line``, ``_start_column``, ``_end_line``, ``_end_column`` -- the row's);
- a leaf the reader returned (an identifier, a keyword, a string) carries ``reader`` -- the one reader of the read -- wherever it stands;
- a sequence node carries ``reader`` only when it is a top-level form: ``fill_pos`` of the enclosing form copies the inner ones and the
  copy does not carry the field;
- what the reader makes without reading it (the root symbol of ``'x``/``#^``/``#*``, and the parts of a dotted identifier ``a.b``) has the
  positions of the form it belongs to and no ``reader``.

Where the work is saved (``Symbol``, ``Integer``, ``Float``, ``Complex`` and ``Expression`` for a dotted name are made from what
``hy.reader.hy_reader.as_identifier`` answered once for the text, :func:`_identifier_answer`, kept by text -- the models themselves are
never shared, they are mutable):

- the answer of ``as_identifier`` per text (``identifier_cache_info`` -- the hits and misses of that cache);
- a string with no escape (no backslash, no carriage return, no prefix) and a bracket string that is not an f-string are built from the
  row's text directly;
- any other string atom (a prefix, an escape, an f-string, bytes) is read again alone by ``HyReader`` -- never the file -- from the row's text,
  and the tree it answers is moved to the atom's place (its positions shifted, its ``reader`` made the read's).

Anything this cannot build exactly (an unknown kind, rows that do not fit the child counts, a text ``as_identifier`` refuses, an atom whose
re-read lands somewhere else than its row, a ``.`` in a keyword) raises, and the exception propagates: the caller reads the whole file with
``hy.reader`` instead.

This module imports Hy, so it is imported only once Hy is loaded (the install of the Rust read path), never at startup.
"""

import dataclasses
import functools
from collections.abc import Callable, Iterator
from collections.abc import Sequence as AbstractSequence
from io import StringIO

from hy.models import (
    Complex,
    Dict,
    Expression,
    Float,
    Integer,
    Keyword,
    List,
    Object,
    Set,
    String,
    Symbol,
    Tuple,
)
from hy.models import Sequence as HySequence
from hy.reader.hy_reader import HyReader, as_identifier

#: One row of ``doeff_hy_reader.read_forms``: kind, start line, start column, end line, end column, text, child count.
Row = tuple[str, int, int, int, int, str, int]

#: At most this many texts are kept (a file reads far fewer distinct identifiers -- past it the least recently used goes).
_IDENTIFIER_CACHE_LIMIT = 1 << 18

#: The root symbol the reader puts in front of the form after each prefix.
_PREFIX_ROOTS = {
    "'": "quote",
    "`": "quasiquote",
    "~": "unquote",
    "~@": "unquote-splice",
    "#*": "unpack-iterable",
    "#**": "unpack-mapping",
}

#: The sequence type of each kind that is a plain bracketed list of children.
_SEQUENCE_TYPES: "dict[str, type[HySequence]]" = {
    "expr": Expression,
    "list": List,
    "dict": Dict,
    "tuple": Tuple,
    "set": Set,
}

#: The kinds that have children (the others are leaves of the row list).
_COMPOSITE_KINDS = frozenset((*_SEQUENCE_TYPES, "prefix", "annotate"))

#: The names of the four positions of a model, in the order of a row's place.
_POSITION_NAMES = ("_start_line", "_start_column", "_end_line", "_end_column")

_NEW_SYMBOL = str.__new__
_NEW_INTEGER = int.__new__
_NEW_FLOAT = float.__new__
_NEW_COMPLEX = complex.__new__


@dataclasses.dataclass(frozen=True, slots=True)
class _LeafRecipe:
    """A symbol or a number: the model is ``new(kind, value)``."""

    new: Callable[..., Object]
    kind: "type[Object]"
    value: object


@dataclasses.dataclass(frozen=True, slots=True)
class _DottedRecipe:
    """A dotted name ``a.b``: the model is the expression of the symbols ``parts``."""

    parts: tuple[str, ...]


#: The immutable recipe of a new model for an identifier text (the model itself is mutable and never shared).
_IdentifierRecipe = _LeafRecipe | _DottedRecipe


@functools.lru_cache(maxsize=_IDENTIFIER_CACHE_LIMIT)
def _identifier_answer(text: str) -> _IdentifierRecipe:
    """Answer the recipe of what ``as_identifier(text)`` answers, raising ``ValueError`` for an answer with no recipe (and what ``as_identifier``
    raises for a text the reader cannot have produced -- the reader is not passed, as Hy's own ``Symbol(text)`` does)."""
    model = as_identifier(text)
    kind = type(model)
    match model:
        case Symbol():
            return _LeafRecipe(_NEW_SYMBOL, kind, text)
        case Integer():
            return _LeafRecipe(_NEW_INTEGER, kind, int(model))
        case Float():
            return _LeafRecipe(_NEW_FLOAT, kind, float(model))
        case Complex():
            return _LeafRecipe(_NEW_COMPLEX, kind, complex(model))
        case Expression() if all(type(part) is Symbol for part in model):
            return _DottedRecipe(tuple(str(part) for part in model))
    raise ValueError(
        f"Hy's as_identifier answered {model!r} for {text!r}, which has no recipe here"
    )


def identifier_cache_info() -> "functools._CacheInfo":  # pyright: ignore[reportPrivateUsage] -- the type functools names its cache_info answer
    """The ``functools`` cache info (hits, misses, maxsize, currsize) of the per-text answer of ``as_identifier`` -- the numbers the preparation
    report shows. They count over the process (not per file)."""
    return _identifier_answer.cache_info()


def clear_identifier_cache() -> None:
    """Forget every kept answer and zero the counts (for a test that counts hits and misses)."""
    _identifier_answer.cache_clear()


def build_forms(
    rows: AbstractSequence[Row], source: str, filename: str, reader: HyReader
) -> list[Object]:
    """Answer the top-level models of ``rows`` (``doeff_hy_reader.read_forms(source)``), the ones ``hy.read_many(source, filename, reader=reader)``
    gives, raising ``ValueError`` (or what Hy raises) for what cannot be built exactly -- the caller falls back to reading the file with ``hy.reader``.

    Each leaf (and each top-level form) carries ``reader`` itself. ``source`` is what the rows were read from -- it is only read to check an
    atom read again (the text of its row must be what stands at its positions)."""
    return _top_forms(iter(rows), _Atoms(_SourceText(source), filename, reader))


def _top_forms(pending: Iterator[Row], atoms: "_Atoms") -> list[Object]:
    """Build every top-level form of the rows left in ``pending``, raising ``ValueError`` when the rows end inside a form."""
    try:
        return [_build(row, pending, atoms, True) for row in pending]
    except StopIteration as error:
        raise ValueError("rows end inside an unfinished form") from error


def _build(row: Row, pending: Iterator[Row], atoms: "_Atoms", top: bool) -> Object:
    """Answer the model of ``row`` with its subtree built from the rows below it, which it consumes from ``pending`` (the next sibling stays at the
    head), raising ``ValueError`` for a leaf row with children or a negative child count (or what :func:`_leaf` or :func:`_finish` raise)."""
    kind, sl, sc, el, ec, text, count = row
    if kind not in _COMPOSITE_KINDS:
        if count:
            raise ValueError(f"row of kind {kind!r} has {count} children")
        return _leaf(kind, (sl, sc, el, ec), text, top, atoms)
    if count < 0:
        raise ValueError(f"negative child count for {kind!r}")
    children = [_build(next(pending), pending, atoms, False) for _ in range(count)]
    return _finish(row, children, top, atoms.reader)


def _finish(row: Row, children: list[Object], top: bool, reader: HyReader) -> HySequence:
    """Answer the sequence model of the composite ``row`` over its built ``children`` with the row's positions and, when ``top``, ``reader``, raising
    ``ValueError`` for a prefix or an annotation whose mark or children have no reading.

    Only the outer sequence carries ``reader``: Hy copies the inner forms and the copy does not carry it."""
    kind, start_line, start_column, end_line, end_column, text, _ = row
    position = {
        "_start_line": start_line,
        "_start_column": start_column,
        "_end_line": end_line,
        "_end_column": end_column,
    }
    match kind:
        case "prefix":
            root = _PREFIX_ROOTS.get(str(text))
            if root is None or len(children) != 1:
                raise ValueError(f"prefix {text!r} with {len(children)} children has no reading")
            node: HySequence = Expression((_synthetic_symbol(root, position), children[0]))
        case "annotate":
            if len(children) != 2:
                raise ValueError(f"annotation with {len(children)} children has no reading")
            annotation, target = children
            node = Expression(
                (_synthetic_symbol("annotate", position), target, annotation)
            )  # Hy writes (annotate target annotation)
        case _:
            node = _SEQUENCE_TYPES[kind](children)
    if top:
        position["reader"] = reader  # pyright: ignore[reportArgumentType] -- the one field that is not a position
    node.__dict__ = position
    return node


def _synthetic_symbol(text: str, position: dict[str, object]) -> Symbol:
    """A symbol the reader makes without reading it: the form's positions, no ``reader``."""
    symbol = _NEW_SYMBOL(Symbol, text)
    symbol.__dict__ = dict(position)
    return symbol


def _leaf(
    kind: str, place: tuple[int, int, int, int], text: str, top: bool, atoms: "_Atoms"
) -> Object:
    """The model of a row without children (``top``: no form encloses it)."""
    start_line, start_column, end_line, end_column = place
    fields: dict[str, object] = {
        "_start_line": start_line,
        "_start_column": start_column,
        "_end_line": end_line,
        "_end_column": end_column,
    }
    match kind:
        case "identifier":
            return _identifier(text, fields, top, atoms.reader)
        case "keyword":
            return _keyword(text, fields, atoms.reader)
        case "string":
            return _string(text, place, fields, top, atoms)
        case _:
            raise ValueError(f"unknown row kind {kind!r}")


def _identifier(text: str, fields: dict[str, object], top: bool, reader: HyReader) -> Object:
    """The model of an identifier text at ``fields``: a symbol, a number, or the expression of a dotted name (``ValueError`` as
    :func:`_identifier_answer` raises it)."""
    match _identifier_answer(text):
        case _LeafRecipe() as recipe:
            return _leaf_model(recipe, fields, reader)
        case _DottedRecipe(parts):
            return _dotted_model(parts, fields, top, reader)


def _leaf_model(recipe: _LeafRecipe, fields: dict[str, object], reader: HyReader) -> Object:
    """The new symbol or number of ``recipe`` with the positions ``fields`` and ``reader`` (a leaf the reader returned carries it)."""
    leaf = recipe.new(recipe.kind, recipe.value)
    leaf.__dict__ = fields
    leaf.reader = reader
    return leaf


def _dotted_model(
    parts: tuple[str, ...], fields: dict[str, object], top: bool, reader: HyReader
) -> Expression:
    """The new expression of the symbols ``parts`` carrying the positions ``fields`` (as each part does) with ``reader`` only when ``top``."""
    node = Expression([_synthetic_symbol(part, fields) for part in parts])
    node.__dict__ = fields
    if top:
        node.reader = reader
    return node


def _keyword(text: str, fields: dict[str, object], reader: HyReader) -> Keyword:
    """The model of a keyword text (the colon included): its name is what follows the colon."""
    if not text.startswith(":"):
        raise ValueError(f"keyword row {text!r} does not start with a colon")
    name = text[1:]
    if "." in name:
        raise ValueError(f"Hy refuses an attribute access on a keyword: {text!r}")
    keyword = Keyword(name, from_parser=True)
    keyword.__dict__.update(fields)
    keyword.reader = reader
    return keyword


def _string(
    text: str,
    place: tuple[int, int, int, int],
    fields: dict[str, object],
    top: bool,
    atoms: "_Atoms",
) -> Object:
    """The model of a string text: built from the text when it has no escape, else read again alone as an atom."""
    plain = _plain_string(text, atoms.reader)
    if plain is None:
        model = atoms.read(text, place)
        if not top and isinstance(model, HySequence):
            model.__dict__.pop("reader", None)  # an inner form is a copy of the one the reader returned, and the copy carries no reader
        return model
    plain.__dict__.update(fields)
    plain.reader = atoms.reader
    return plain


def _plain_string(text: str, reader: HyReader) -> "String | None":
    """The ``String`` of a string text that needs no reading, else None. Carriage returns are turned into newlines by Hy's reader, which only
    the atom read does."""
    if "\r" in text:
        return None
    if text.startswith('"'):
        return _quoted_string(text)
    if text.startswith("#["):
        return _bracket_string(text, reader.bracketed_templates)
    return None


def _quoted_string(text: str) -> "String | None":
    """The ``String`` of ``"..."`` with no backslash (so no escape to read), else None."""
    if "\\" in text or len(text) < 2 or not text.endswith('"'):
        return None
    return String(text[1:-1])


def _bracket_string(text: str, bracketed_templates: bool) -> "String | None":
    """The ``String`` of ``#[delimiter[...]delimiter]`` that is not an f-string (nor a t-string, when the reader reads those), else None."""
    opening = text.find("[", 2)
    if opening < 0:
        return None
    delimiter = text[2:opening]
    closing = f"]{delimiter}]"
    templated = bracketed_templates and (delimiter == "t" or delimiter.startswith("t-"))
    if delimiter == "f" or delimiter.startswith("f-") or templated:
        return None
    if len(text) < opening + 1 + len(closing) or not text.endswith(closing):
        return None
    content = text[opening + 1 : len(text) - len(closing)]
    return String(
        content[1:] if content.startswith("\n") else content, brackets=delimiter
    )  # Hy drops one newline right after the opening


@dataclasses.dataclass(frozen=True)
class _SourceText:
    """The source of one read, which tells what stands at a row's positions."""

    source: str

    @functools.cached_property
    def lines(self) -> list[str]:
        """The lines of the source, split at ``"\\n"`` as Hy counts them."""
        return self.source.split("\n")

    def check(self, text: str, place: tuple[int, int, int, int]) -> None:
        """Raise ``ValueError`` unless ``text`` is what stands at ``place`` in the source (``"\\n"`` ends a line, a column is a code point)."""
        start_line, start_column, end_line, end_column = place
        lines = self.lines
        if not 1 <= start_line <= end_line <= len(lines):
            raise ValueError(f"atom positions {place} are outside the source")
        if start_line == end_line:
            found = lines[start_line - 1][start_column - 1 : end_column]
        else:
            found = "\n".join(
                [
                    lines[start_line - 1][start_column - 1 :],
                    *lines[start_line : end_line - 1],
                    lines[end_line - 1][:end_column],
                ]
            )
        if found != text:
            raise ValueError(f"atom text {text!r} is not what stands at {place} ({found!r})")


@dataclasses.dataclass(frozen=True)
class _Atoms:
    """The reader of one read with the source its string atoms stand in, which reads each atom that needs Hy's own reader (a prefix, an escape, an f-string, bytes)."""

    text: _SourceText
    filename: str
    reader: HyReader

    @functools.cached_property
    def atom_reader(self) -> HyReader:
        """The reader that reads the atoms one by one, made at the first atom."""
        return HyReader(bracketed_templates=self.reader.bracketed_templates)

    def read(self, text: str, place: tuple[int, int, int, int]) -> Object:
        """Answer the model ``HyReader`` makes of the atom ``text`` standing at ``place`` in the source, moved to ``place``, raising ``ValueError``
        when ``text`` is not what stands there or the model does not land on ``place`` (and what Hy raises for the atom)."""
        self.text.check(text, place)
        atom_reader = self.atom_reader
        atom_reader._set_source(StringIO(text), self.filename)
        model = atom_reader.parse_one_form()
        _move_to_place(model, place, atom_reader, self.reader)
        found = _place_of(model)
        if found != place:
            raise ValueError(f"atom {text!r} read at {found} instead of {place}")
        return model


def _place_of(model: object) -> tuple[object, ...]:
    """The four positions of a model (``None`` for one it does not have)."""
    fields = vars(model)
    return tuple(fields.get(name) for name in _POSITION_NAMES)


def _move_to_place(
    model: Object,
    place: tuple[int, int, int, int],
    atom_reader: HyReader,
    reader: HyReader,
) -> None:
    """Shift every position of a model read alone (its first line is the atom's first line) to ``place`` and give ``reader`` to what carries
    ``atom_reader``, in place."""
    start_line, start_column, _, _ = place
    line_shift = start_line - 1
    column_shift = start_column - 1
    seen: set[int] = set()
    pending: list[object] = [model]
    while pending:
        node = pending.pop()
        if id(node) in seen:
            continue
        seen.add(id(node))
        _shift(node, "_start_line", "_start_column", line_shift, column_shift)
        _shift(node, "_end_line", "_end_column", line_shift, column_shift)
        if vars(node).get("reader") is atom_reader:
            vars(node)["reader"] = reader
        if isinstance(node, HySequence):
            pending.extend(node)


def _shift(
    model: object, line_name: str, column_name: str, line_shift: int, column_shift: int
) -> None:
    """Move one position of a model read alone (its first line is the atom's first line) to where the atom stands, if the model has it."""
    fields = vars(model)
    line = fields.get(line_name)
    if isinstance(line, int):
        if line == 1:
            column = fields[column_name]
            assert isinstance(column, int)
            fields[column_name] = column + column_shift
        fields[line_name] = line + line_shift
