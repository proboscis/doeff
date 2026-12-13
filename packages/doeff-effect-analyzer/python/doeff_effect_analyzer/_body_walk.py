"""The nodes of a def's body, listed once and sorted by the question each reader asks of them.

The reader of a tree builds, for every def it follows, the list of the nodes of its body (``_body_nodes``) and, from
that list, four small ones: the defs, classes and lambdas written directly in the body (``scopes`` — the defs nested
in it), the nodes that can bind a name (``bindings`` — what the body facts are read from), the tests of its ifs
(``tests``) and the subjects of its matches (``subjects``) — what the dispatch reading asks of each parameter. Each
of the four used to be found by reading the whole list again; here they are filled in the one walk that makes the
list (``_walk_body``), and a def whose list a cache entry gave is sorted in one pass over that list
(``_sort_kinds``), the first time one of the four is asked.

How a body is walked is this module's reason to change (how fast the list is made); what the nodes mean is the
readers', in ``_program_effects`` and ``_handler_effects``.

Nodes that nothing asks for are not listed: the context of a name, attribute or subscript (``ast.Load``,
``ast.Store``, ``ast.Del``) and the operator of an operation or a comparison (``ast.Add``, ``ast.And``, ``ast.Not``,
``ast.Eq``, …) are shared leaves — a third of the nodes of a body — and the readers read them from the node that holds
them (``node.ctx``, ``node.op``, ``node.ops``). A test reads the sources of this repository and the standard library
to see that no reader asks the list for one of them (``test_a_body_lists_no_leaf_nothing_asks_for``).
"""

import ast
from operator import attrgetter
from typing import Any, NamedTuple

FunctionNode = ast.FunctionDef | ast.AsyncFunctionDef | ast.Lambda

_SCOPE_NODES = (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)

# The classes of node the facts of a body are read from: what ``_bound_names``, ``_import_bindings``, ``_assignments``
# and ``_unpacked_places`` find, and the loops and defs ``_read_body_facts`` takes by their class, are in nodes of
# these classes and no others — and of a name, only one that is stored. Most nodes of a body (calls, attributes,
# constants, names that are read) are none of them and are not asked at all — asking each one five questions was
# two thirds of building the facts of a changed module. A test asks the helpers of the nodes of every
# other class in real sources, so a rule added for another class cannot slip by. An ``assert`` is read for the type
# it checks a local holds (``assert isinstance(desk, AdoptDesk)`` — doeff-hy's typed bind writes it).
_BINDING_NODES = frozenset(
    {
        ast.Name,
        ast.FunctionDef,
        ast.AsyncFunctionDef,
        ast.ClassDef,
        ast.Import,
        ast.ImportFrom,
        ast.Assign,
        ast.NamedExpr,
        ast.AnnAssign,
        ast.For,
        ast.AsyncFor,
        ast.MatchClass,
        ast.Assert,
    }
)

# The fields that hold a leaf nothing asks the list for (the context of a name, attribute, subscript, starred, list
# or tuple; the operator of a binary, boolean, unary or augmented operation; the operators of a comparison), and the
# fields that hold only a name, a number, a flag or a constant — never a node. A walk does not read them. A test
# checks both sets and ``_PLAIN_KIND_FIELDS`` against the field types ``ast`` declares for every class of node.
_LEAF_FIELDS = frozenset({"ctx", "op", "ops"})
_PLAIN_FIELDS = frozenset(
    {
        "id",
        "attr",
        "arg",
        "asname",
        "module",
        "level",
        "kind",
        "type_comment",
        "is_async",
        "conversion",
        "simple",
        "kwd_attrs",
        "rest",
    }
)
_LEFT_OUT_FIELDS = _LEAF_FIELDS | _PLAIN_FIELDS

_VALUE_KIND_FIELDS = frozenset({"value"})
_NAME_KIND_FIELDS = frozenset({"name"})

# Fields whose type depends on the AST node class:
# - ``value`` is a constant/singleton only on ``ast.Constant`` and ``ast.MatchSingleton`` (it is an ``ast.expr`` on
#   assignments, returns, ``ast.TypeAlias``, etc.).
# - ``name`` is a ``str`` (or ``str | None``) on definitions, handlers, patterns, aliases, and type parameters, whereas
#   ``ast.TypeAlias.name`` (Python 3.12+) is an ``ast.Name`` (``ast.expr``) node and must be walked.
_PLAIN_KIND_FIELDS: dict[type, frozenset[str]] = {
    ast.Constant: _VALUE_KIND_FIELDS,
    ast.MatchSingleton: _VALUE_KIND_FIELDS,
    **dict.fromkeys(
        (
            ast.FunctionDef,
            ast.AsyncFunctionDef,
            ast.ClassDef,
            ast.ExceptHandler,
            ast.MatchAs,
            ast.MatchStar,
            ast.alias,
            *(getattr(ast, name) for name in ("TypeVar", "ParamSpec", "TypeVarTuple") if hasattr(ast, name)),
        ),
        _NAME_KIND_FIELDS,
    ),
}

# The fields of each class of node a walk reads, forward; kept per class so that a walk does not ask the class for
# them again (``_children_of``).
_NODE_FIELDS: dict[type, tuple[str, ...]] = {}
# What the walk of the body reads them with (``_plan_of``): one C call that gives the values of the fields last
# first (a stack takes them so), whether the class has several fields, and the names to read them one by one when the
# node lacks one (a node another tool built).
_REVERSED_FIELDS: dict[type, tuple[Any, bool, tuple[str, ...]]] = {}
_NO_FIELDS: tuple[Any, bool, tuple[str, ...]] = (None, False, ())


def _fields_of(kind: type) -> tuple[str, ...]:
    left_out = _LEFT_OUT_FIELDS | _PLAIN_KIND_FIELDS.get(kind, frozenset())
    fields = tuple(name for name in kind._fields if name not in left_out)  # type: ignore[attr-defined]
    _NODE_FIELDS[kind] = fields
    backwards = fields[::-1]
    _REVERSED_FIELDS[kind] = (attrgetter(*backwards), len(backwards) > 1, backwards) if fields else _NO_FIELDS
    return fields


def _children_of(node: ast.AST) -> list[ast.AST]:
    """The child nodes of ``node`` in the order ``ast.iter_child_nodes`` yields them, without the leaves a body does
    not list (the contexts and the operators), read from the fields of the node's class directly: the reader walks
    the nodes of every def of every module whose derived values are built, and asking a generator for each node
    costs more than reading its fields."""
    kind = type(node)
    fields = _NODE_FIELDS.get(kind)
    if fields is None:
        fields = _fields_of(kind)
    children: list[ast.AST] = []
    for name in fields:
        value = getattr(node, name, None)
        if isinstance(value, ast.AST):
            children.append(value)
        elif isinstance(value, list):
            children.extend(item for item in value if isinstance(item, ast.AST))
    return children


class _BodyKinds(NamedTuple):
    """The nodes of a body the readers ask for, each in the order the body lists them."""

    scopes: tuple[ast.AST, ...]
    bindings: tuple[ast.AST, ...]
    tests: tuple[ast.expr, ...]
    subjects: tuple[ast.expr, ...]


class _Walked(NamedTuple):
    """What one walk of a body gives: its nodes and the kinds sorted out of them."""

    nodes: tuple[ast.AST, ...]
    kinds: _BodyKinds


# What a class of node is to the sort: a scope (not entered), a node the facts are read from (a name only when it is
# stored), the test of an if, the subject of a match. Asked once per class — ``_ROLES`` keeps the answer.
_SCOPE = 1
_BINDING = 2
_STORED_ONLY = 4
_TEST = 8
_SUBJECT = 16
_ROLES: dict[type, int] = {}


def _role_of(kind: type) -> int:
    role = 0
    if issubclass(kind, _SCOPE_NODES):
        role |= _SCOPE
    if kind in _BINDING_NODES:
        role |= _BINDING
        if kind is ast.Name:
            role |= _STORED_ONLY
    if issubclass(kind, (ast.If, ast.IfExp)):
        role |= _TEST
    elif issubclass(kind, ast.Match):
        role |= _SUBJECT
    _ROLES[kind] = role
    return role


def _walk_body(function: FunctionNode) -> _Walked:
    """Walk the body depth-first in source order (the order ``_body_nodes`` keeps), not entering a def, a class or a
    lambda, and sort the nodes as they are listed."""
    stack: list[ast.AST] = [function.body] if isinstance(function, ast.Lambda) else function.body[::-1]
    listed: list[ast.AST] = []
    scopes: list[ast.AST] = []
    bindings: list[ast.AST] = []
    tests: list[ast.expr] = []
    subjects: list[ast.expr] = []
    roles = _ROLES
    reverse_fields = _REVERSED_FIELDS
    pop = stack.pop
    push = stack.append
    while stack:
        node = pop()
        listed.append(node)
        kind = node.__class__
        role = roles.get(kind)
        if role is None:
            role = _role_of(kind)
        if role:
            if role & _BINDING and (not role & _STORED_ONLY or isinstance(node.ctx, ast.Store)):  # type: ignore[attr-defined]
                bindings.append(node)
            if role & _SCOPE:
                scopes.append(node)
                continue
            if role & _TEST:
                tests.append(node.test)  # type: ignore[attr-defined]
            elif role & _SUBJECT:
                subjects.append(node.subject)  # type: ignore[attr-defined]
        plan = reverse_fields.get(kind)
        if plan is None:
            _fields_of(kind)
            plan = reverse_fields[kind]
        getter, several, names = plan
        if getter is None:
            continue
        try:
            values = getter(node)
        except AttributeError:
            values = tuple(getattr(node, name, None) for name in names)
            several = True
        for value in values if several else (values,):
            if value is None:
                continue
            if value.__class__ is list:
                for item in value[::-1]:
                    if isinstance(item, ast.AST):
                        push(item)
            elif isinstance(value, ast.AST):
                push(value)
    return _Walked(tuple(listed), _BodyKinds(tuple(scopes), tuple(bindings), tuple(tests), tuple(subjects)))


def _walk_body_nodes(function: FunctionNode) -> tuple[ast.AST, ...]:
    """The nodes of the body, as ``_body_nodes`` keeps them."""
    return _walk_body(function)[0]


def _sort_kinds(nodes: tuple[ast.AST, ...]) -> _BodyKinds:
    """The kinds of the nodes of a body listed by a walk elsewhere (a cache entry's) — what ``_walk_body`` fills while
    it walks, found in one pass over the list."""
    scopes: list[ast.AST] = []
    bindings: list[ast.AST] = []
    tests: list[ast.expr] = []
    subjects: list[ast.expr] = []
    roles = _ROLES
    for node in nodes:
        kind = node.__class__
        role = roles.get(kind)
        if role is None:
            role = _role_of(kind)
        if not role:
            continue
        if role & _BINDING and (not role & _STORED_ONLY or isinstance(node.ctx, ast.Store)):  # type: ignore[attr-defined]
            bindings.append(node)
        if role & _SCOPE:
            scopes.append(node)
        elif role & _TEST:
            tests.append(node.test)  # type: ignore[attr-defined]
        elif role & _SUBJECT:
            subjects.append(node.subject)  # type: ignore[attr-defined]
    return _BodyKinds(tuple(scopes), tuple(bindings), tuple(tests), tuple(subjects))


# Per process, by the id of the def node (the node is kept beside the value so a recycled id is not mistaken for it).
_BODY_NODES: dict[int, tuple[ast.AST, tuple[ast.AST, ...]]] = {}
_BODY_KINDS: dict[int, tuple[ast.AST, _BodyKinds]] = {}


def _body_nodes(function: FunctionNode) -> tuple[ast.AST, ...]:
    """Nodes of the function body, not descending into nested functions/classes/lambdas.

    Listed once per def node: the reader and the handler reader walk the same bodies many
    times over (every call followed, every clause read), and the tree never changes.
    """
    cached = _BODY_NODES.get(id(function))
    if cached is not None and cached[0] is function:
        return cached[1]
    nodes, kinds = _walk_body(function)
    _BODY_NODES[id(function)] = (function, nodes)
    _BODY_KINDS[id(function)] = (function, kinds)
    return nodes


def _body_kinds(function: FunctionNode) -> _BodyKinds:
    """The scopes, the nodes that bind, the if tests and the match subjects of the body, in the order it lists them —
    from the walk that listed the body, or, when the list was read from a cache entry, sorted from it once."""
    cached = _BODY_KINDS.get(id(function))
    if cached is not None and cached[0] is function:
        return cached[1]
    nodes = _body_nodes(function)
    cached = _BODY_KINDS.get(id(function))
    if cached is not None and cached[0] is function:
        return cached[1]
    kinds = _sort_kinds(nodes)
    _BODY_KINDS[id(function)] = (function, kinds)
    return kinds
