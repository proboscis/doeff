"""Which part of a class a reader of the carry depends on (doeff_hy/_static_carry.py, header comment "inputs").

Why: the carry used to make a file depend on the whole of every class reached from the names it uses, transitively. A class named only in an annotation
(a field type, a parameter type) pulled in all of its members, and the classes their annotations named, and so on: one new field in a leaf record or one
new method on a handler class made thousands of .hy files "changed" (agora-controllers' daily measurement: 2,360 of 3,821 changed files changed only through
such a chain -- the investigation behind this module). pyright reads a member of a class only when something reads that member by name (an attribute,
a keyword argument, a class pattern keyword), or structurally (a Protocol), or through a dunder (operators, iteration, construction).

This module is pure reading of the syntax tree. split_class turns a class statement into its head (decorators, bases, keywords, type parameters, and the
body statements that are not members) and its members (one entry per member name; a method that assigns attributes of self / cls is also an entry of each
attribute it assigns, since pyright infers the attribute type from there). A class that is read structurally or by position as a whole (Protocol,
TypedDict, NamedTuple, Enum, a class with keywords such as metaclass) is not split (None): the reader depends on all of it, as before. The names a tree
reads are in doeff_hy._carry_reads.

member_name is also the stub builder's rule for naming the members of a class body (doeff_hy._static_stub): the same statements are fields, class values,
methods and nested classes in both places.
"""

import ast
from collections.abc import Iterator
from dataclasses import dataclass

#: Base class names whose classes are read as a whole (structural or positional reading): their members are compared or unpacked without being named.
WHOLE_BASES = frozenset(
    {"Protocol", "TypedDict", "NamedTuple", "Enum", "IntEnum", "StrEnum", "Flag", "IntFlag", "ReprEnum"}
)


@dataclass(frozen=True)
class ClassSplit:
    """One class statement split for the carry into its head, its bases and its members.

    head is the class statement with only the non-member body statements (a `pass` when none). bases are the base and keyword expressions: a reader that
    uses the class as a whole also uses its bases as a whole, since positional construction of a dataclass reads the fields of its bases. members are
    (member name, statement) in body order, a statement appearing once per name it declares.
    """

    head: ast.ClassDef
    bases: tuple[ast.expr, ...]
    members: tuple[tuple[str, ast.stmt], ...]


def member_name(member: ast.stmt) -> str | None:
    """Names bound by one class-body declaration (so fields of __init__ are not declared again on top)."""
    match member:
        case ast.AnnAssign(target=ast.Name(id=name)) | ast.Assign(targets=[ast.Name(id=name)]):
            return name
        case ast.FunctionDef(name=name) | ast.AsyncFunctionDef(name=name) | ast.ClassDef(name=name):
            return name
        case _:
            return None


def _base_name(expression: ast.expr) -> str | None:
    """The last name of a base expression (`typing.Protocol` -> Protocol, `Protocol[T]` -> Protocol, `Generic[T]` -> Generic)."""
    match expression:
        case ast.Subscript(value=value):
            return _base_name(value)
        case ast.Attribute(attr=attr):
            return attr
        case ast.Name(id=name):
            return name
        case _:
            return None


def split_class(statement: ast.ClassDef) -> ClassSplit | None:
    """Pure: split one (already reduced) class statement into its head and members, or None when the class is read as a whole (module docstring of this file)."""
    if statement.keywords or any(_base_name(base) in WHOLE_BASES for base in statement.bases):
        return None
    members: list[tuple[str, ast.stmt]] = []
    rest: list[ast.stmt] = []
    for inner in statement.body:
        name = member_name(inner)
        if name is None:
            rest.append(inner)
            continue
        members.append((name, inner))
        if isinstance(inner, (ast.FunctionDef, ast.AsyncFunctionDef)):
            members.extend((assigned, inner) for assigned in assigned_attributes(inner) if assigned != name)
    head = ast.ClassDef(
        name=statement.name,
        bases=statement.bases,
        keywords=statement.keywords,
        body=rest or [ast.Pass()],
        decorator_list=statement.decorator_list,
        **({"type_params": statement.type_params} if hasattr(statement, "type_params") else {}),
    )
    return ClassSplit(head, tuple(statement.bases), tuple(dict.fromkeys(members)))


def assigned_attributes(function: ast.FunctionDef | ast.AsyncFunctionDef) -> Iterator[str]:
    """The attribute names a method assigns to or deletes on its first argument (self / cls), in order and without repeats (pyright infers them there)."""
    positional = [*function.args.posonlyargs, *function.args.args]
    if not positional:
        return
    owner = positional[0].arg
    seen: dict[str, None] = {}
    for node in ast.walk(function):
        if not isinstance(node, ast.stmt):
            continue
        for target in _assignment_targets(node):
            for inner in ast.walk(target):
                if isinstance(inner, ast.Attribute) and isinstance(inner.value, ast.Name) and inner.value.id == owner:
                    seen.setdefault(inner.attr)
    yield from seen


def _assignment_targets(statement: ast.stmt) -> Iterator[ast.expr]:
    """The targets of the assignments and deletions of one statement (a `for` or `with` target assigns too)."""
    match statement:
        case ast.Assign(targets=targets) | ast.Delete(targets=targets):
            yield from targets
        case ast.AnnAssign(target=target) | ast.AugAssign(target=target) | ast.For(target=target) | ast.AsyncFor(target=target):
            yield target
        case ast.With(items=items) | ast.AsyncWith(items=items):
            yield from (item.optional_vars for item in items if item.optional_vars is not None)
        case _:
            pass
