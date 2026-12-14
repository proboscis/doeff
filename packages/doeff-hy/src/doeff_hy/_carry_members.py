"""Which part of a class a reader of the carry depends on (doeff_hy/_static_carry.py, header comment "inputs").

Why: the carry used to make a file depend on the whole of every class reached from the names it uses, transitively. A class named only in an annotation
(a field type, a parameter type) pulled in all of its members, and the classes their annotations named, and so on: one new field in a leaf record or one
new method on a handler class made thousands of .hy files "changed" (agora-controllers' daily measurement: 2,360 of 3,821 changed files changed only through
such a chain -- the investigation behind this module). pyright reads a member of a class only when something reads that member by name (an attribute,
a keyword argument, a class pattern keyword), or structurally (a Protocol), or through a dunder (operators, iteration, construction).

This module is pure reading of the syntax tree:
- split_class: a class statement -> its head (decorators, bases, keywords, type parameters, and the body statements that are not members) and its members
  (one entry per member name; a method that assigns attributes of self / cls is also an entry of each attribute it assigns, since pyright infers the
  attribute type from there). A class that is read structurally or by position as a whole (Protocol, TypedDict, NamedTuple, Enum, a class with keywords
  such as metaclass) is not split (None): the reader depends on all of it, as before.
- attribute_names: the member names a tree may read (attribute names, keyword argument names, class pattern keywords, strings spelled like an identifier
  -- getattr / hasattr). The dunders pyright reads without their name being spelled (implicit) are always read.

member_name is also the stub builder's rule for naming the members of a class body (doeff_hy._static_stub): the same statements are fields, class values,
methods and nested classes in both places.
"""

import ast
from collections.abc import Iterator, Sequence
from dataclasses import dataclass


#: Base class names whose classes are read as a whole (structural or positional reading): their members are compared or unpacked without being named.
WHOLE_BASES = frozenset(
    {"Protocol", "TypedDict", "NamedTuple", "Enum", "IntEnum", "StrEnum", "Flag", "IntFlag", "ReprEnum"}
)


@dataclass(frozen=True)
class ClassSplit:
    """One class statement split for the carry: head = the class statement with only the non-member body statements (a `pass` when none); bases = the base
    and keyword expressions (a reader that uses the class as a whole also uses its bases as a whole -- positional construction of a dataclass reads the
    fields of its bases); members = (member name, statement) in body order, a statement appearing once per name it declares."""

    head: ast.ClassDef
    bases: tuple[ast.expr, ...]
    members: tuple[tuple[str, ast.stmt], ...]


#: The dunders pyright reads on a value without the reader spelling them: operators, comparisons, conversions, subscripts, iteration, `with`, `await`,
#: calls, attribute fallbacks, descriptors and class patterns. Other dunders (__init__, __post_init__, __slots__, __repr__, the macros' bookkeeping names)
#: are read only where they are spelled or where the class is used as a whole (construction names the class) -- an attribute __init__ assigns is a member
#: under that attribute's name.
IMPLICIT_DUNDERS = frozenset(
    {
        "__call__", "__getitem__", "__setitem__", "__delitem__", "__iter__", "__next__", "__reversed__", "__aiter__", "__anext__",
        "__await__", "__enter__", "__exit__", "__aenter__", "__aexit__", "__len__", "__length_hint__", "__contains__", "__bool__",
        "__getattr__", "__getattribute__", "__setattr__", "__delattr__", "__get__", "__set__", "__delete__", "__set_name__",
        "__match_args__", "__class_getitem__", "__hash__", "__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__",
        "__add__", "__radd__", "__iadd__", "__sub__", "__rsub__", "__isub__", "__mul__", "__rmul__", "__imul__",
        "__matmul__", "__rmatmul__", "__imatmul__", "__truediv__", "__rtruediv__", "__itruediv__", "__floordiv__", "__rfloordiv__",
        "__ifloordiv__", "__mod__", "__rmod__", "__imod__", "__divmod__", "__rdivmod__", "__pow__", "__rpow__", "__ipow__",
        "__and__", "__rand__", "__iand__", "__or__", "__ror__", "__ior__", "__xor__", "__rxor__", "__ixor__",
        "__lshift__", "__rlshift__", "__ilshift__", "__rshift__", "__rrshift__", "__irshift__",
        "__neg__", "__pos__", "__invert__", "__abs__", "__index__", "__int__", "__float__", "__complex__", "__round__",
        "__trunc__", "__floor__", "__ceil__", "__bytes__", "__fspath__", "__buffer__", "__format__",
    }
)


def implicit(name: str) -> bool:
    """Whether pyright reads a member on a value without the member being spelled (IMPLICIT_DUNDERS)."""
    return name in IMPLICIT_DUNDERS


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
            members.extend((assigned, inner) for assigned in _assigned_attributes(inner) if assigned != name)
    head = ast.ClassDef(
        name=statement.name,
        bases=statement.bases,
        keywords=statement.keywords,
        body=rest or [ast.Pass()],
        decorator_list=statement.decorator_list,
        **({"type_params": statement.type_params} if hasattr(statement, "type_params") else {}),
    )
    return ClassSplit(head, tuple(statement.bases), tuple(dict.fromkeys(members)))


def _assigned_attributes(function: ast.FunctionDef | ast.AsyncFunctionDef) -> Iterator[str]:
    """The attribute names a method assigns on its first argument (self / cls), in order and without repeats."""
    positional = [*function.args.posonlyargs, *function.args.args]
    if not positional:
        return
    owner = positional[0].arg
    seen: dict[str, None] = {}
    for node in ast.walk(function):
        targets: Sequence[ast.expr] = ()
        match node:
            case ast.Assign(targets=found) | ast.Delete(targets=found):
                targets = found
            case ast.AnnAssign(target=found) | ast.AugAssign(target=found):
                targets = (found,)
            case _:
                pass
        for target in targets:
            for inner in ast.walk(target):
                if isinstance(inner, ast.Attribute) and isinstance(inner.value, ast.Name) and inner.value.id == owner:
                    seen.setdefault(inner.attr)
    yield from seen


def attribute_names(tree: ast.AST) -> frozenset[str]:
    """Pure: the member names a tree may read by name (dunders excluded: see dunder)."""
    names: set[str] = set()
    for node in ast.walk(tree):
        match node:
            case ast.Attribute(attr=attr):
                names.add(attr)
            case ast.keyword(arg=str(arg)):
                names.add(arg)
            case ast.MatchClass(kwd_attrs=kwd_attrs):
                names.update(kwd_attrs)
            case ast.Constant(value=str(text)) if text.isidentifier():
                names.add(text)
            case _:
                pass
    return frozenset(name for name in names if not dunder(name))


def dunder(name: str) -> bool:
    """Whether a name is a dunder. A dunder read by name (`super().__init__`, `cls.__new__`) is not a member read of the classes a reader reaches: the
    implicit ones are always followed, and construction members are read with the class the file names."""
    return len(name) > 4 and name.startswith("__") and name.endswith("__")
