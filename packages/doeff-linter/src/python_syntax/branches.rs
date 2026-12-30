//! The `if` statement read as CPython's `ast` nests it: Ruff lists the `elif` and `else` clauses side by side, while the measures count an `elif` as a branch inside the one before it.

use std::iter::successors;

use ruff_python_ast::{ElifElseClause, Expr, Stmt, StmtIf};
use ruff_text_size::{Ranged, TextRange};

/// An `if` or `elif` as a two-way branch.
#[derive(Clone, Copy)]
pub struct Branch<'a> {
    pub range: TextRange,
    pub test: &'a Expr,
    pub body: &'a [Stmt],
    rest: &'a [ElifElseClause],
}

/// What a branch does when its test fails.
#[derive(Clone, Copy)]
pub enum Otherwise<'a> {
    /// An `elif`: the next two-way branch.
    Elif(Branch<'a>),
    /// The statements of `else` (empty when there is no `else`).
    Else(&'a [Stmt]),
}

impl<'a> Branch<'a> {
    /// The branch the `if` of a statement opens.
    pub fn of(if_stmt: &'a StmtIf) -> Self {
        Self { range: if_stmt.range, test: &if_stmt.test, body: &if_stmt.body, rest: &if_stmt.elif_else_clauses }
    }

    /// What runs when the test of this branch fails.
    pub fn otherwise(self) -> Otherwise<'a> {
        match self.rest {
            [] => Otherwise::Else(&[]),
            [clause, rest @ ..] => match &clause.test {
                Some(test) => {
                    Otherwise::Elif(Branch { range: TextRange::new(clause.start(), self.range.end()), test, body: &clause.body, rest })
                }
                None => Otherwise::Else(&clause.body),
            },
        }
    }

    /// This branch followed by every `elif` after it.
    pub fn chain(self) -> impl Iterator<Item = Branch<'a>> {
        successors(Some(self), |branch| match branch.otherwise() {
            Otherwise::Elif(next) => Some(next),
            Otherwise::Else(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python_syntax::parse_module;

    #[test]
    fn an_elif_is_a_branch_inside_the_one_before_it() {
        let source = "if a:\n    1\nelif b:\n    2\nelse:\n    3\n";
        let module = parse_module(source).unwrap();
        let first = Branch::of(module.body[0].as_if_stmt().unwrap());
        let Otherwise::Elif(second) = first.otherwise() else { panic!("the `elif` is missing") };
        assert_eq!(&source[second.range.start().to_usize()..second.range.end().to_usize()], "elif b:\n    2\nelse:\n    3");
        assert!(matches!(second.otherwise(), Otherwise::Else([_])));
        assert_eq!(first.chain().count(), 2);
    }
}
