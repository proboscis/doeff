"""Which member names a tree reads (doeff_hy/_carry_members.py splits the classes these names are looked up in).

Why: pyright reads a member of a class only when something reads that member by name (an attribute, a keyword argument, a class pattern keyword), or
through a dunder (operators, iteration, construction). attribute_names lists the names a tree may read by name. The dunders pyright reads without their name
being spelled (IMPLICIT_DUNDERS) are always followed: implicit says which they are.
"""

import ast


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
    return dunder(name) and name in IMPLICIT_DUNDERS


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
