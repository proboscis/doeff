"""How the chunk of a top-level definition is built: the defs nested in it, the body facts of each def and the
dispatch reading of each — what the derived-value cache (``derived_cache``) keeps on disk per chunk (``_Chunk``).

This module and the modules it imports (at its top or inside a function, ``_body_walk`` today) are the code a
chunk is a function of, so the chunks' key names their sources and nothing else (``derived_cache._chunk_digest``
— the closure is found from the imports, not listed by hand). A change of the reader that does not touch how a
chunk is built (``_program_effects``, ``_handler_effects``, the caches) keeps every chunk; a change here builds
them all again. What the chunk's values mean when they are read is the readers' (``_program_effects`` reads the
body facts, ``_handler_effects`` the dispatch reading), which import them from here.

Code a chunk is built with lies here and not in a reader module: a helper reached from ``_derive_chunk`` in a
module this one does not import would change without the key changing (a test walks what ``_derive_chunk``
reaches and checks it lies in the closure).
"""

import ast
from collections import Counter, deque
from collections.abc import Iterable, Iterator, Mapping, Sequence
from dataclasses import dataclass

from doeff_effect_analyzer._body_walk import FunctionNode, _body_kinds, _body_nodes, _children_of


@dataclass(frozen=True)
class _Unpacked:
    """A local bound by exactly one destructuring assignment (``[lower, adapter] = f()``,
    Hy's ``(setv [lower adapter] (f))``) and nothing else: the element at ``index`` of what
    ``value`` holds, unpacked into ``count`` names."""

    name: str
    value: ast.expr
    index: int
    count: int


@dataclass(frozen=True)
class _Captured:
    """A name one ``case Cls(…)`` pattern captures and nothing else binds: the pattern's class
    and the field it takes — a keyword (``Cls(program=name)``) or a position in ``Cls``'s
    ``__match_args__`` (``Cls(_, name)``)."""

    cls: ast.expr
    field: str | int


_NAMES_READ: dict[int, tuple[ast.expr, frozenset[str]]] = {}


def _names_read(value: ast.expr) -> frozenset[str]:
    """The names ``value`` reads anywhere inside it, found once per node: the same bound values are asked
    again at every call the reader follows through them, and the tree never changes."""
    cached = _NAMES_READ.get(id(value))
    if cached is not None and cached[0] is value:
        return cached[1]
    found: set[str] = set()
    pending: list[ast.AST] = [value]
    while pending:
        node = pending.pop()
        if isinstance(node, ast.Name):
            found.add(node.id)
        else:
            pending.extend(_children_of(node))
    names = frozenset(found)
    _NAMES_READ[id(value)] = (value, names)
    return names


def _reads_itself(value: ast.expr, name: str) -> bool:
    """Whether the call (or subscript) bound to ``name`` reads ``name`` anywhere — its
    callee, its positional arguments or its keywords (``x = x.method()``,
    ``state = replace(state, ...)``, ``ports = ports[1]``).  There the name inside is the
    earlier value, not the bound one: a local bound that way is neither followed through
    the value nor read as an instance of it."""
    return name in _names_read(value)


@dataclass(frozen=True)
class _Assignment:
    target: ast.expr
    value: ast.expr


def _element_wise(node: ast.AST) -> tuple[_Assignment, ...]:
    """``(a, b) = (va, vb)`` read element by element: a tuple or list target from a tuple or
    list literal of the same length, with no starred part on either side, binds each target
    to its value exactly as plain assignments do.  doeff-hy binds every exit of a ``defk`` /
    ``deff`` with a typed ``:post`` as ``(_contract_result,) = (value,)`` (a53309e37 — the
    tuple target keeps Hy from moving the value's temporary name onto the declared name), so
    an env builder's handler list reaches ``return`` through this shape.  () for any other
    node."""
    match node:
        case ast.Assign(
            targets=[ast.Tuple(elts=targets) | ast.List(elts=targets)],
            value=ast.Tuple(elts=values) | ast.List(elts=values),
        ) if len(targets) == len(values) and not any(
            isinstance(part, ast.Starred) for part in (*targets, *values)
        ):
            return tuple(
                _Assignment(target, value) for target, value in zip(targets, values, strict=True)
            )
        case _:
            return ()


def _assignments(node: ast.AST) -> tuple[_Assignment, ...]:
    """What ``node`` binds, one target per value (what a name or attribute is bound to):
    ``x = v`` / ``x: T = v`` / ``(x := v)`` with one target, and ``(a, b) = (va, vb)`` element
    by element (``_element_wise``).  () for any other node, and for the release of a ``(! e)``
    bind's name (``_is_release`` — the name stays bound once, to what the bind yields)."""
    match node:
        case ast.Assign() if element_wise := _element_wise(node):
            return element_wise
        case ast.Assign(targets=[target], value=value):
            return (_Assignment(target, value),)
        case ast.NamedExpr() if _is_release(node):
            return ()
        case ast.NamedExpr(target=target, value=value):
            return (_Assignment(target, value),)
        case ast.AnnAssign(target=target, value=ast.expr() as value):
            return (_Assignment(target, value),)
        case _:
            return ()


@dataclass(frozen=True)
class _BodyFacts:
    """What one function body binds — independent of the caller's bindings and the enclosing
    scope, so it is read once per def (``_scope_of`` runs for every call the reader follows).
    The mappings are shared between scopes and never mutated."""

    names: frozenset[str]
    imports: dict[str, tuple[str, str | None]]
    values: dict[str, ast.expr]
    local_calls: dict[str, ast.Call]
    local_functions: dict[str, FunctionNode]
    elements: dict[str, ast.expr]
    choices: dict[str, tuple[ast.expr, ...]]
    rewraps: dict[str, tuple[ast.expr, ...]]
    unpacked: dict[str, _Unpacked]
    rows: dict[str, tuple[_Unpacked, ...]]
    declared: dict[str, ast.expr]
    asserted: dict[str, ast.expr]
    rebound: frozenset[str]
    patterns: dict[str, _Captured]


_BODY_FACTS: dict[int, tuple[FunctionNode, _BodyFacts]] = {}


def _body_facts(function: FunctionNode) -> _BodyFacts:
    """The bindings of ``function``'s body, read once per def node (see ``_BodyFacts``)."""
    cached = _BODY_FACTS.get(id(function))
    if cached is not None and cached[0] is function:
        return cached[1]
    facts = _read_body_facts(function)
    _BODY_FACTS[id(function)] = (function, facts)
    return facts


def _read_body_facts(function: FunctionNode) -> _BodyFacts:
    """Walk the body once and collect what it binds (parameters, assignments, loops, defs)."""
    arguments = function.args
    names = {arg.arg for arg in (*arguments.posonlyargs, *arguments.args, *arguments.kwonlyargs)}
    if arguments.vararg:
        names.add(arguments.vararg.arg)
    if arguments.kwarg:
        names.add(arguments.kwarg.arg)
    assigned: dict[str, list[ast.expr]] = {}
    imports: dict[str, tuple[str, str | None]] = {}
    functions: dict[str, list[FunctionNode]] = {}
    loops: dict[str, list[ast.expr]] = {}
    places: list[_Unpacked] = []
    row_places: list[_Unpacked] = []
    captures: list[tuple[str, _Captured]] = []
    for node in _body_kinds(function).bindings:
        kind = type(node)
        if kind is ast.Name:  # a stored name binds itself and nothing else (the helpers below give nothing more)
            names.add(node.id)
            continue
        if kind is ast.MatchClass:
            captures.extend(_captured_names(node))
            continue
        names |= _bound_names(node)
        imports.update(_import_bindings(node))
        places.extend(_unpacked_places(node))
        for assignment in _assignments(node):
            match assignment:
                case _Assignment(target=ast.Name(id=name), value=value):
                    assigned.setdefault(name, []).append(value)
                case _:
                    pass
        match node:
            case ast.For(target=ast.Name(id=name), iter=walked) | ast.AsyncFor(
                target=ast.Name(id=name), iter=walked
            ):
                loops.setdefault(name, []).append(walked)
            case ast.For(
                target=ast.Tuple(elts=targets) | ast.List(elts=targets), iter=walked
            ) | ast.AsyncFor(target=ast.Tuple(elts=targets) | ast.List(elts=targets), iter=walked) if all(
                isinstance(target, ast.Name) for target in targets
            ):
                row_places.extend(
                    _Unpacked(target.id, walked, index, len(targets))
                    for index, target in enumerate(targets)
                    if isinstance(target, ast.Name)
                )
            case _:
                pass
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)):
            functions.setdefault(node.name, []).append(node)
    # A local bound exactly once can be followed through what it was bound to.
    values = {name: exprs[0] for name, exprs in assigned.items() if len(exprs) == 1}
    # A call that reads the name it is bound to is not followed (``_reads_itself`` —
    # following it would read the call as its own argument without end).
    local_calls = {
        name: value
        for name, value in values.items()
        if isinstance(value, ast.Call) and not _reads_itself(value, name)
    }
    local_functions = {name: nodes[0] for name, nodes in functions.items() if len(nodes) == 1}
    # A loop variable bound by one loop and nothing else holds an element of what it walks.
    elements = {
        name: walked[0]
        for name, walked in loops.items()
        if len(walked) == 1 and name not in assigned
    }
    choices = {
        name: tuple(exprs)
        for name, exprs in assigned.items()
        if len(exprs) > 1 and name not in loops and not any(_reads_itself(e, name) for e in exprs)
    }
    rewraps = {
        name: seeds
        for name, exprs in assigned.items()
        if len(exprs) > 1 and (seeds := _rewrapped_seeds(exprs, name))
    }
    times = Counter(place.name for place in places)
    # A name unpacked once and bound nowhere else holds that element.
    unpacked = {
        place.name: place
        for place in places
        if times[place.name] == 1 and place.name not in assigned and place.name not in loops
    }
    row_times = Counter(place.name for place in row_places)
    rebound = frozenset(assigned) | frozenset(loops) | frozenset(times) | frozenset(row_times)
    # A name loops unpack from each element they walk, and bound nowhere else, holds that place
    # of an element of one of them (any element of any — the loops are not told apart).
    rows = {
        name: tuple(place for place in row_places if place.name == name)
        for name in row_times
        if name not in assigned and name not in loops and name not in times
    }
    # A name bound nowhere else, which every pattern capturing it takes out of the same field of the
    # same class (``case Run(program=program, inline=True)`` and ``case Run(program=program)`` in
    # two cases), holds that field.
    taken: dict[str, set[tuple[str, str | int]]] = {}
    for name, captured in captures:
        taken.setdefault(name, set()).add((ast.dump(captured.cls), captured.field))
    patterns = {
        name: captured
        for name, captured in captures
        if len(taken[name]) == 1 and name not in names and name not in rebound
    }
    return _BodyFacts(
        names=frozenset(names),
        imports=imports,
        values=values,
        local_calls=local_calls,
        local_functions=local_functions,
        elements=elements,
        choices=choices,
        rewraps=rewraps,
        unpacked=unpacked,
        rows=rows,
        declared={
            name: annotation for name, annotation in _annotations(function).items() if name not in rebound
        },
        asserted={
            **_asserted_types(_body_kinds(function).bindings, values),
            **_annotated_types(_body_kinds(function).bindings, values),
        },
        rebound=rebound,
        patterns=patterns,
    )


def _captured_names(pattern: ast.MatchClass) -> list[tuple[str, _Captured]]:
    """The names ``case Cls(a, field=b)`` captures directly in its arguments, each with the
    field it takes (a nested pattern binds what its own class takes, not a field of ``Cls``)."""
    positional = [
        (sub.name, _Captured(pattern.cls, index))
        for index, sub in enumerate(pattern.patterns)
        if isinstance(sub, ast.MatchAs) and sub.pattern is None and sub.name is not None
    ]
    keywords = [
        (sub.name, _Captured(pattern.cls, attr))
        for attr, sub in zip(pattern.kwd_attrs, pattern.kwd_patterns, strict=True)
        if isinstance(sub, ast.MatchAs) and sub.pattern is None and sub.name is not None
    ]
    return [*positional, *keywords]


def _asserted_types(
    nodes: Sequence[ast.AST], values: Mapping[str, ast.expr]
) -> dict[str, ast.expr]:
    """The type each local bound once (``values``) is checked to hold by ``assert isinstance(name, T)``
    among ``nodes`` (the binding nodes of the body — an ``assert`` binds nothing, but is listed with
    them for this): the check doeff-hy's typed bind writes after the bind.  The bind writes the check
    twice (the second in ``except TypeError`` with ``runtime_class(T)``): a ``T`` that is a call is
    not read, and a name checked against two different types is not read."""
    if not values:
        return {}
    checked: dict[str, set[str]] = {}
    types_of: dict[str, ast.expr] = {}
    for node in nodes:
        match node:
            case ast.Assert(
                test=ast.Call(func=ast.Name(id="isinstance"), args=[ast.Name(id=name), cls], keywords=[])
            ) if name in values and not isinstance(cls, ast.Call):
                checked.setdefault(name, set()).add(ast.dump(cls))
                types_of.setdefault(name, cls)
            case _:
                pass
    return {name: types_of[name] for name, dumps in checked.items() if len(dumps) == 1}


def _annotated_types(
    nodes: Sequence[ast.AST], values: Mapping[str, ast.expr]
) -> dict[str, ast.expr]:
    """The type each local bound once (``values``) is annotated with by ``name: T = v`` among
    ``nodes`` — what doeff-hy's typed bind ``(<- name T e)`` writes, element types included (its
    ``isinstance`` check holds only the outer type).  The same fact as ``_asserted_types`` (the
    declared type of a local bound once), so it goes in the same mapping and takes the place of the
    outer type the check gives.  A name annotated with two different types is not read."""
    if not values:
        return {}
    annotated: dict[str, set[str]] = {}
    types_of: dict[str, ast.expr] = {}
    for node in nodes:
        match node:
            case ast.AnnAssign(target=ast.Name(id=name), annotation=annotation) if name in values:
                annotated.setdefault(name, set()).add(ast.dump(annotation))
                types_of.setdefault(name, annotation)
            case _:
                pass
    return {name: types_of[name] for name, dumps in annotated.items() if len(dumps) == 1}


def _annotations(function: FunctionNode) -> dict[str, ast.expr]:
    """The annotated parameters of ``function`` (a lambda has none)."""
    if isinstance(function, ast.Lambda):
        return {}
    arguments = function.args
    return {
        arg.arg: arg.annotation
        for arg in (*arguments.posonlyargs, *arguments.args, *arguments.kwonlyargs)
        if arg.annotation is not None
    }


def _unpacked_places(node: ast.AST) -> tuple[_Unpacked, ...]:
    """The names ``[a, b] = v`` / ``a, b = v`` binds, each with its place (only when every
    target is a plain name — a starred or nested target is not followed).  A same-length
    literal on the right is read element by element instead (``_element_wise``)."""
    match node:
        case ast.Assign(
            targets=[ast.List(elts=targets) | ast.Tuple(elts=targets)], value=value
        ) if all(isinstance(target, ast.Name) for target in targets) and not _element_wise(node):
            return tuple(
                _Unpacked(target.id, value, index, len(targets))
                for index, target in enumerate(targets)
                if isinstance(target, ast.Name)
            )
        case _:
            return ()


def _rewrapped_seeds(exprs: Sequence[ast.expr], name: str) -> tuple[ast.expr, ...]:
    """The first values of a local every other assignment of which wraps it
    (``prog = effect.program`` · ``prog = h(prog)`` · ``prog = try_handler(prog)``), or
    ().  A wrapping call takes the local as its one argument and reads it nowhere else
    (not in its callee).  A local first bound on several paths (one per branch — the
    Traverse and Reduce clauses of doeff-traverse's ``sequential``) has a first value for
    each."""
    seeds = tuple(expr for expr in exprs if not _reads_itself(expr, name))
    wraps = [expr for expr in exprs if _reads_itself(expr, name)]
    if not seeds or not wraps or not all(_wraps(expr, name) for expr in wraps):
        return ()
    return seeds


def _wraps(expr: ast.expr, name: str) -> bool:
    """``f(name)`` / ``(f x)(name)`` with ``name`` read only as the one argument, or
    ``f(g(name))`` — wraps put around a wrap (``prog = try_handler(install_self(prog))``)."""
    match expr:
        case ast.Call(args=[ast.Name(id=argument)], keywords=[], func=func):
            return argument == name and not _reads_itself(func, name)
        case ast.Call(args=[ast.Call() as inner], keywords=[], func=func):
            return _wraps(inner, name) and not _reads_itself(func, name)
        case _:
            return False


def _bound_names(node: ast.AST) -> set[str]:
    """Names a body node binds locally (assignment targets, nested defs)."""
    if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Store):
        return {node.id}
    if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        return {node.name}
    return set()


def _import_bindings(node: ast.AST) -> dict[str, tuple[str, str | None]]:
    """``import`` inside a body: local name → (module, attribute or None)."""
    if isinstance(node, ast.Import):
        return {
            (alias.asname or alias.name.split(".")[0]): (
                alias.name if alias.asname else alias.name.split(".")[0],
                None,
            )
            for alias in node.names
        }
    if isinstance(node, ast.ImportFrom) and node.module and node.level == 0:
        return {(alias.asname or alias.name): (node.module, alias.name) for alias in node.names}
    return {}


def _is_release(node: ast.NamedExpr) -> bool:
    """Whether ``node`` is the ``(b := None)`` of a released ``(! e)`` name (``_released_name``):
    not a value ``b`` holds for the reader, so ``b`` stays bound once (to ``W``)."""
    from doeff_hy_bytecode_guard._records import RELEASED_BIND_PREFIX

    match node:
        case ast.NamedExpr(target=ast.Name(id=name), value=ast.Constant(value=None)):
            return name.startswith(RELEASED_BIND_PREFIX)
        case _:
            return False


def _definition_lines(node: FunctionNode) -> tuple[int, ...]:
    """The lines a def may be reported at — its own and its decorators' (a code object's
    first line is the first decorator's)."""
    decorators = [] if isinstance(node, ast.Lambda) else node.decorator_list
    return (node.lineno, *(decorator.lineno for decorator in decorators))


def _definition_params(node: FunctionNode) -> tuple[str, ...]:
    """The positional parameter names a def declares (compared with the code object's)."""
    return tuple(a.arg for a in (*node.args.posonlyargs, *node.args.args))


def _direct_definitions(
    members: Iterable[ast.AST],
) -> Iterator[ast.FunctionDef | ast.AsyncFunctionDef | ast.ClassDef | ast.Lambda]:
    """Defs, classes and lambdas in ``members`` that belong to this scope (not nested in another)."""
    stack: list[ast.AST] = list(reversed(list(members)))
    while stack:
        node = stack.pop()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            yield node
            continue
        stack.extend(reversed(_children_of(node)))


_CLAUSE_FUNCTIONS: dict[
    int, tuple[FunctionNode, tuple[tuple[FunctionNode, tuple[FunctionNode, ...]], ...]]
] = {}


def _clause_functions(
    root: FunctionNode,
) -> tuple[tuple[FunctionNode, tuple[FunctionNode, ...]], ...]:
    """``root`` and the functions nested in it that dispatch on a parameter.

    Found once per def node (as ``_body_nodes`` lists a body once): a handler is read again
    for every Program that installs it, and the tree never changes."""
    cached = _CLAUSE_FUNCTIONS.get(id(root))
    if cached is not None and cached[0] is root:
        return cached[1]
    found = tuple(_walk_clause_functions(root))
    _CLAUSE_FUNCTIONS[id(root)] = (root, found)
    return found


@dataclass(frozen=True)
class DispatchReading:
    """What the handler reader finds in one def alone — its dispatchers (``_clause_functions``) and, when it
    dispatches on a parameter, its branches (``_dispatch_of``) — as a tree cache keeps it beside the def's
    body facts. Both are functions of the def's nodes, so a reader that finds them in a cache entry reads
    the same answer as one that walks the def."""

    clause_functions: tuple[tuple[FunctionNode, tuple[tuple[FunctionNode, tuple[FunctionNode, ...]], ...]], ...]
    dispatches: tuple[tuple[FunctionNode, "_Dispatch"], ...]


def read_dispatch(functions: Iterable[FunctionNode]) -> DispatchReading:
    """The dispatch reading of each def in ``functions`` (a def the reader cannot read is left out
    and read on demand as before)."""
    clause_functions: list[tuple[FunctionNode, tuple[tuple[FunctionNode, tuple[FunctionNode, ...]], ...]]] = []
    dispatches: list[tuple[FunctionNode, _Dispatch]] = []
    for function in functions:
        try:
            clause_functions.append((function, _clause_functions(function)))
            if _effect_param(function) is not None:
                dispatches.append((function, _dispatch_of(function)))
        except Exception:  # noqa: BLE001 — read (and failing) when followed, as before
            continue
    return DispatchReading(tuple(clause_functions), tuple(dispatches))


def adopt_dispatch(reading: DispatchReading) -> None:
    """Keep a dispatch reading read from a cache entry where the reader looks for what it has found."""
    for function, found in reading.clause_functions:
        _CLAUSE_FUNCTIONS[id(function)] = (function, found)
    for function, dispatch in reading.dispatches:
        _DISPATCHES[id(function)] = (function, dispatch)


def _walk_clause_functions(
    root: FunctionNode,
) -> Iterator[tuple[FunctionNode, tuple[FunctionNode, ...]]]:
    """Walk the dispatchers under ``root`` for ``_clause_functions``, with the defs enclosing each
    (their scopes are rebuilt when a clause is read)."""

    def walk(
        node: FunctionNode, enclosing: tuple[FunctionNode, ...]
    ) -> Iterator[tuple[FunctionNode, tuple[FunctionNode, ...]]]:
        if _effect_param(node) is not None:
            yield node, enclosing
        for child in _nested_functions(node):
            yield from walk(child, (*enclosing, node))

    yield from walk(root, ())


def _nested_functions(parent: FunctionNode) -> Iterator[FunctionNode]:
    """The defs and lambdas written directly in ``parent``'s body, in ``ast.walk`` order.

    Breadth-first from the body like ``ast.walk``, but stopping at every def / class / lambda,
    so each level reads its own body only — walking the whole subtree at every level read a
    node once per function enclosing it. Leaving out the other fields
    (arguments, decorators) and the subtrees below does not reorder the nodes kept.

    The defs and lambdas are the ones the body's node list holds (``_body_nodes`` — listed for the facts anyway, and
    stopping at the same scopes), in that list's depth-first order. That is the breadth-first order when there is
    at most one, or when each is a statement of the body itself; any other layout is walked breadth-first as above
    (building what a changed module's entry holds, this walk was the largest part of the dispatch
    reading)."""
    listed = [node for node in _body_kinds(parent).scopes if not isinstance(node, ast.ClassDef)]
    statements = () if isinstance(parent, ast.Lambda) else {id(statement) for statement in parent.body}
    if len(listed) < 2 or all(id(node) in statements for node in listed):
        yield from listed
        return
    queue: deque[ast.AST] = deque([parent.body] if isinstance(parent, ast.Lambda) else parent.body)
    while queue:
        node = queue.popleft()
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.Lambda)):
            yield node
        elif not isinstance(node, ast.ClassDef):
            queue.extend(_children_of(node))


# Per process, by the id of the def node (the node is kept beside the answer so a recycled id is not mistaken for it).
_EFFECT_PARAMS: dict[int, tuple[FunctionNode, str | None]] = {}


def _effect_param(node: FunctionNode) -> str | None:
    """The parameter the body dispatches on (``isinstance(p, T)`` / ``match p``).

    Found once per def node: a nested def is asked again by the dispatch walk of every def enclosing it
    (``_walk_clause_functions``) and once more by ``read_dispatch``, and the tree never changes."""
    cached = _EFFECT_PARAMS.get(id(node))
    if cached is not None and cached[0] is node:
        return cached[1]
    found = _effect_param_of(node)
    _EFFECT_PARAMS[id(node)] = (node, found)
    return found


def _effect_param_of(node: FunctionNode) -> str | None:
    positional = [arg.arg for arg in (*node.args.posonlyargs, *node.args.args)]
    if len(positional) < 2:
        return None
    # The tests of the body's ifs and the subjects of its matches are listed once and asked of each parameter in
    # turn: a def takes many parameters and has a long body, and asking the body for each of them was most of the
    # dispatch reading of a changed module.
    kinds = _body_kinds(node)
    tests, subjects = kinds.tests, kinds.subjects
    for param in positional:
        if any(_isinstance_target(test, param) is not None for test in tests):
            return param
        if any(_is_name(subject, param) for subject in subjects):
            return param
    return None


def _is_name(expr: ast.expr, name: str | None) -> bool:
    return isinstance(expr, ast.Name) and expr.id == name


@dataclass(frozen=True)
class _IsInstance:
    classes: ast.expr
    negated: bool


def _isinstance_target(test: ast.expr, param: str | None) -> _IsInstance | None:
    """``isinstance(param, X)`` in ``test`` (possibly inside ``and`` / ``not``)."""
    if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not):
        inner = _isinstance_target(test.operand, param)
        return None if inner is None else _IsInstance(inner.classes, not inner.negated)
    if isinstance(test, ast.BoolOp) and isinstance(test.op, ast.And):
        for value in test.values:
            found = _isinstance_target(value, param)
            if found is not None:
                return found
        return None
    if (
        isinstance(test, ast.Call)
        and isinstance(test.func, ast.Name)
        and test.func.id == "isinstance"
        and len(test.args) == 2
        and _is_name(test.args[0], param)
    ):
        return _IsInstance(test.args[1], negated=False)
    return None


@dataclass(frozen=True)
class _Branch:
    """A branch of a dispatcher, taken when the effect is of the classes ``classes`` names: the
    node that tests it (``at``) and the nodes it runs (``region``).

    ``guard`` = the ``if`` among the branch's own statements that may be its guard (``:when``) — it
    does nothing but yield a call on the effect (``_guards_in``); None for a branch without one.
    Whether the call is a ``Pass`` is decided where the names are known (``_sent_on_guards``)."""

    at: ast.AST
    classes: ast.expr
    region: tuple[ast.AST, ...]
    guard: ast.If | None = None


@dataclass(frozen=True)
class _Dispatch:
    """What a dispatcher's def dispatches on: its effect parameter and its branches."""

    param: str | None
    branches: tuple[_Branch, ...]


_DISPATCHES: dict[int, tuple[FunctionNode, _Dispatch]] = {}


def _dispatch_of(node: FunctionNode) -> _Dispatch:
    """The effect parameter and the branches of ``node``, found once per def node: a handler is
    read again wherever it is installed, and the tree never changes — finding them at every read
    ran ``_branches`` 544,643 times for 924 reads in five closure checks."""
    cached = _DISPATCHES.get(id(node))
    if cached is not None and cached[0] is node:
        return cached[1]
    param = _effect_param(node)
    everything = list(_body_nodes(node))
    guards = _guards_in(everything, param)
    dispatch = _Dispatch(
        param,
        tuple(
            _Branch(child, classes, tuple(region), guards.get(id(child)))
            for child in everything
            for classes, region in _branches(child, param, everything)
        ),
    )
    _DISPATCHES[id(node)] = (node, dispatch)
    return dispatch


def _guards_in(everything: Iterable[ast.AST], param: str | None) -> dict[int, ast.If]:
    """The ``if`` that may be the guard of each ``if isinstance(effect, T):`` branch, by the branch's
    node.

    A clause with ``:when`` is written by doeff-hy as ``if isinstance(effect, T): <fields>; <the
    session values the guard reads, taken>; if not guard: yield Pass(effect, k) else: <clause>`` —
    the guard is the ``if`` among the branch's own statements whose only act is to yield a call on
    the effect; what stands ahead of it is run for the effect it sends on too (``_ahead_of``).
    Whether that call is ``Pass`` is asked of the names (``_sent_on_guards``): the macro writes
    ``Pass`` under an alias."""
    found: dict[int, ast.If] = {}
    for child in everything:
        if not isinstance(child, ast.If):
            continue
        target = _isinstance_target(child.test, param)
        if target is None or target.negated:
            continue
        for statement in child.body:
            if isinstance(statement, ast.If) and _yielded_call_on(statement.body, param) is not None:
                found[id(child)] = statement
                break
    return found


def _yielded_call_on(statements: Sequence[ast.stmt], param: str | None) -> ast.Call | None:
    """The call in ``statements`` when they are only ``yield <call>(<the effect>, …)`` (assigned,
    returned or bare), else None."""
    if len(statements) != 1:
        return None
    value = getattr(statements[0], "value", None)
    if isinstance(value, ast.Yield):
        value = value.value
    if isinstance(value, ast.Call) and value.args and _is_name(value.args[0], param):
        return value
    return None


def _branches(
    child: ast.AST, param: str | None, everything: list[ast.AST]
) -> list[tuple[ast.expr, list[ast.AST]]]:
    """(classes expression, nodes run when the effect is of those classes)."""
    if isinstance(child, ast.If):
        return _if_branches(child, param, everything)
    if isinstance(child, ast.IfExp):
        found = _isinstance_target(child.test, param)
        if found is None:
            return []
        branch = child.orelse if found.negated else child.body
        return [(found.classes, list(ast.walk(branch)))]
    if isinstance(child, ast.Match) and _is_name(child.subject, param):
        return [
            (cls, _region(case.body))
            for case in child.cases
            for cls in _pattern_classes(case.pattern)
        ]
    return []


def _pattern_classes(pattern: ast.pattern) -> list[ast.expr]:
    """The class expressions a ``case`` pattern matches the effect by: a class pattern ``A(...)``, each
    alternative of an or pattern ``A(...) | B(...)`` (every one runs the same body), and the pattern
    under ``... as name``. Other patterns (``_``, values) name no class."""
    if isinstance(pattern, ast.MatchClass):
        return [pattern.cls]
    if isinstance(pattern, ast.MatchOr):
        return [cls for alternative in pattern.patterns for cls in _pattern_classes(alternative)]
    if isinstance(pattern, ast.MatchAs) and pattern.pattern is not None:
        return _pattern_classes(pattern.pattern)
    return []


def _if_branches(
    child: ast.If, param: str | None, everything: list[ast.AST]
) -> list[tuple[ast.expr, list[ast.AST]]]:
    found = _isinstance_target(child.test, param)
    if found is None:
        return []
    taken = _region(child.body)
    if not found.negated:
        return [(found.classes, taken)]
    # `if not isinstance(effect, T): <pass it on>` — the rest of the body handles T.
    skipped = {id(node) for node in taken}
    return [(found.classes, [n for n in everything if id(n) not in skipped])]


def _region(statements: Iterable[ast.stmt]) -> list[ast.AST]:
    out: list[ast.AST] = []
    for statement in statements:
        out.append(statement)
        if isinstance(statement, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            continue
        stack = list(ast.iter_child_nodes(statement))
        while stack:
            node = stack.pop()
            out.append(node)
            if not isinstance(
                node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)
            ):
                stack.extend(ast.iter_child_nodes(node))
    return out


@dataclass(frozen=True)
class _Definition:
    """One def / class / lambda of a chunk: its place among the chunk's definitions, and what
    ``_find_function`` compares — so a candidate is chosen without building any node."""

    position: int
    is_class: bool
    lines: tuple[int, ...]
    params: tuple[str, ...]


@dataclass(frozen=True)
class _Chunk:
    """One top-level definition of a tree with what is derived from it alone: its
    definitions (itself and the ones nested in it, in index order) with the name path of each
    (``paths`` — the index ``find`` chooses from, in ``_definitions_by_path``'s order) and, for every
    def and lambda in it, the body nodes, the body facts and what the handler reader finds in the def
    alone (its dispatchers and branches). Pickled on its own, so its values point at
    its own nodes; nothing in it points into another chunk (a def's facts are its own body's)."""

    definitions: tuple[ast.AST, ...]
    paths: tuple[tuple[tuple[str, ...], _Definition], ...]
    body_nodes: tuple[tuple[FunctionNode, tuple[ast.AST, ...]], ...]
    body_facts: tuple[tuple[FunctionNode, _BodyFacts], ...]
    dispatch: DispatchReading


def _members_of(definition: ast.AST) -> list[ast.AST]:
    """The defs, classes and lambdas written directly in the body of a def, a lambda or a class (not
    in another one nested in it), in the order ``_direct_definitions`` finds them. A def's body is listed
    for the chunk anyway (``_body_nodes`` — what the reader walks), so they are the ``scopes`` the walk of the
    body sorted out, and the body is not read a second time."""
    if isinstance(definition, ast.ClassDef):
        return list(_direct_definitions(definition.body))
    return list(_body_kinds(definition).scopes)


def _definitions_under(definition: ast.AST, path: tuple[str, ...]) -> list[tuple[ast.AST, tuple[str, ...]]]:
    """``definition`` and every def, class and lambda nested in it, each with its name path, depth-first in the
    order ``_definitions_by_path`` lists them (``path`` is the name path of the scope ``definition`` is written in)."""
    name = "<lambda>" if isinstance(definition, ast.Lambda) else definition.name
    here = (*path, name)
    placed = [(definition, here)]
    for inner in _members_of(definition):
        placed.extend(_definitions_under(inner, here))
    return placed


def _derive_chunk(root: ast.AST) -> _Chunk:
    """The chunk of one top-level definition: its definitions with their name paths, and the body nodes,
    body facts and dispatch reading of each def and lambda in it (a def the reader cannot read is left out
    and read on demand as before). The paths keep ``_definitions_by_path``'s order, so ties in ``find``
    resolve as they do on the whole tree.

    The definitions of a chunk are found through the body nodes of its defs — the lists
    that are kept for the chunk anyway — and not by walking the chunk again for them, and once more
    for its defs (the changed modules of the screen job's closure took 17-19 s of 32 s
    to build, and the walks were most of what was not the facts themselves). A lambda written in the
    decorators or the defaults of a def is not one of the chunk's defs, and is read when followed,
    as any def the reader finds elsewhere is."""
    placed = _definitions_under(root, ())
    paths = []
    for position, (definition, here) in enumerate(placed):
        is_class = isinstance(definition, ast.ClassDef)
        paths.append(
            (
                here,
                _Definition(
                    position=position,
                    is_class=is_class,
                    lines=() if is_class else _definition_lines(definition),
                    params=() if is_class else _definition_params(definition),
                ),
            )
        )
    functions = [definition for definition, _ in placed if isinstance(definition, FunctionNode)]
    facts: list[tuple[FunctionNode, _BodyFacts]] = []
    for function in functions:
        try:
            facts.append((function, _body_facts(function)))
        except Exception:  # noqa: BLE001 — a def the reader cannot read now is read (and fails) when followed, as before
            continue
    return _Chunk(
        definitions=tuple(definition for definition, _ in placed),
        paths=tuple(paths),
        body_nodes=tuple((function, _body_nodes(function)) for function in functions),
        body_facts=tuple(facts),
        dispatch=read_dispatch(functions),
    )
