"""How an expanded module tree is cut into its top-level definitions — the one place that decides it.

The import side stores a module's tree one top-level definition at a time (``_expansion_trees`` — the
format of tree tag 4), and doeff-effect-analyzer builds what it derives from a module one top-level
definition at a time and numbers those pieces by the same cut (its derived-value cache: the index of an
entry and the chunk files). Both read the cut from here, so the number of a definition in a stored tree is
the number of its chunk; the cut is not written in two places that could drift apart.

The cut: the *roots* of a module are the defs, classes and lambdas of its body that are not nested in
another one, in the order a walk of the body meets them (a statement's children in the order
``ast.iter_child_nodes`` yields them). A def or class statement of the body is a root by itself; a lambda
or a def inside another statement of the body (an assignment, an ``if``, a ``try``) is a root found inside
that statement. Each root is named by its first name-path part: the def's or class's name, ``<lambda>``
for a lambda.

The *definition statements* of a module are the def and class statements of its body (each one root);
the other statements of the body are its *prelude* (imports, assignments, what a macro left at the top) —
the roots found inside them are read with the prelude.

This module imports nothing but ``ast``: the analyzer names its source in the key of the chunks it builds.
"""

import ast
from collections.abc import Iterable, Iterator, Sequence

#: The statements of a module's body that are a top-level definition by themselves.
DEFINITION_STATEMENTS: tuple[type[ast.stmt], ...] = (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)

_ROOT_KINDS: tuple[type[ast.AST], ...] = (*DEFINITION_STATEMENTS, ast.Lambda)


def top_level_definitions(statements: Iterable[ast.AST]) -> Iterator[ast.AST]:
    """The roots among ``statements`` (a module's body, or part of it, in order): defs, classes and
    lambdas not nested in another one, in the order a walk meets them."""
    stack: list[ast.AST] = list(reversed(list(statements)))
    while stack:
        node = stack.pop()
        if isinstance(node, _ROOT_KINDS):
            yield node
            continue
        children: list[ast.AST] = []
        for name in node._fields:  # the fields in order, as ``ast.iter_child_nodes`` reads them, without its two nested generators
            child = getattr(node, name, None)
            if isinstance(child, ast.AST):
                children.append(child)
            elif isinstance(child, list):
                children.extend(item for item in child if isinstance(item, ast.AST))
        stack.extend(reversed(children))


def definition_name(root: ast.AST) -> str:
    """The name a root is indexed under: the first part of the name path of every definition in it."""
    if isinstance(root, ast.Lambda):
        return "<lambda>"
    if isinstance(root, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
        return root.name
    raise TypeError(f"{type(root).__name__} is not a top-level definition")


def is_definition_statement(statement: ast.AST) -> bool:
    """Whether a statement of a module's body is a top-level definition by itself (else it is prelude)."""
    return isinstance(statement, DEFINITION_STATEMENTS)


class Definitions:
    """A module tree as its top-level definitions: their names (``names`` — one per root, in order), each
    root by its number (``root``), and the whole tree (``whole``). A tree held in memory is
    :class:`HeldDefinitions`; a tree read from the import side's store decodes only the parts asked for
    (``_expansion_trees.StoredDefinitions``)."""

    @property
    def names(self) -> tuple[str, ...]:
        """The name of each root, in order (``definition_name``)."""
        raise NotImplementedError

    def root(self, number: int) -> ast.AST:
        """The root numbered ``number`` (the order of ``top_level_definitions`` over the body)."""
        raise NotImplementedError

    def whole(self) -> ast.Module:
        """The whole module tree."""
        raise NotImplementedError


class HeldDefinitions(Definitions):
    """The top-level definitions of a tree held whole in memory (an expansion made in this process, or a
    tree read whole). The roots are found the first time they are asked for."""

    def __init__(self, tree: ast.Module) -> None:
        self._tree = tree
        self._roots: Sequence[ast.AST] | None = None

    @property
    def names(self) -> tuple[str, ...]:
        return tuple(definition_name(root) for root in self._found())

    def root(self, number: int) -> ast.AST:
        return self._found()[number]

    def whole(self) -> ast.Module:
        return self._tree

    def _found(self) -> Sequence[ast.AST]:
        if self._roots is None:
            self._roots = tuple(top_level_definitions(self._tree.body))  # noqa: DOEFF002 — found once, when first asked for
        return self._roots
