//! The Python reader of the EntityCohesionIR (rustpython's syntax tree — no import, no type check, no run).
//!
//! Entities: top-level `def` / `class` / assigned names, the `if __name__ == "__main__":` block (as `__main__`), and the methods of each class (owned by it).
//! A class is a type: its fields are its class-level annotations and the `self.x = …` targets of its methods; a method touches the fields it reads through `self`.

use std::collections::BTreeSet;

use rustpython_ast::{Constant, Expr, Mod, Ranged, Stmt};
use rustpython_parser::{parse, Mode};

use super::ir::{Access, Content, Declaration, Def, DefaultValue, FunctionBody, Language, MesoFacts, Method, ModuleIr, Param, TypeShape, Unit, UnitKind, Visibility};
use super::lines::Lines;
use super::python_expr::{is_carrier_source, reads, Mentions, Reads};
use super::python_lambda::holds_lambda;

/// Reads one Python module (Err = it does not parse).
pub(crate) fn read(rel: &str, source: &str) -> Result<ModuleIr, String> {
    let parsed = parse(source, Mode::Module, rel).map_err(|error| format!("does not form a syntax tree: {}", error))?;
    let Mod::Module(module) = parsed else { return Err("not a module".to_string()) };
    let lines = Lines::new(source);
    let mut ir = ModuleIr { rel: rel.to_string(), language: Language::Python, doc: docstring(&module.body), defs: Vec::new(), types: Vec::new(), effects: Vec::new(), meso: MesoFacts::default() };
    for stmt in &module.body {
        top_level(stmt, source, &lines, &mut ir);
    }
    Ok(ir)
}

fn top_level(stmt: &Stmt, source: &str, lines: &Lines, ir: &mut ModuleIr) {
    let before = ir.defs.len();
    read_top_level(stmt, source, lines, ir);
    let text = stmt_text(source, stmt);
    for def in ir.defs[before..].iter_mut().filter(|d| d.text.is_empty()) {
        def.text = text.to_string();
    }
}

fn stmt_text<'a>(source: &'a str, stmt: &Stmt) -> &'a str {
    let range = stmt.range();
    source.get(range.start().to_usize()..range.end().to_usize()).unwrap_or("")
}

fn read_top_level(stmt: &Stmt, source: &str, lines: &Lines, ir: &mut ModuleIr) {
    let line = lines.line(stmt.range().start().to_usize());
    match stmt {
        Stmt::FunctionDef(_) | Stmt::AsyncFunctionDef(_) => {
            if let Some(syntax) = FnSyntax::of(stmt, source) {
                ir.defs.push(function(&syntax, line, source, lines, None));
            }
        }
        Stmt::ClassDef(class) => class_def(stmt, class, line, source, lines, ir),
        Stmt::Assign(s) => {
            for target in &s.targets {
                value_defs(target, Some(&s.value), None, line, ir);
            }
        }
        Stmt::AnnAssign(s) => value_defs(&s.target, s.value.as_deref(), Some(&s.annotation), line, ir),
        Stmt::If(s) if is_main_guard(&s.test) => {
            let mut mentions = Mentions::default();
            mentions.stmts(&s.body);
            ir.defs.push(Def {
                name: "__main__".to_string(),
                content: Content::MainGuard(body_of(&[], None, &s.body, lines)),
                line,
                private: false,
                visibility: Visibility::Pub,
                doc: None,
                names: mentions.names,
                members: mentions.members,
                owner: None,
                implements: None,
                text: String::new(),
            });
        }
        _ => {}
    }
}

fn is_main_guard(test: &Expr) -> bool {
    let Expr::Compare(compare) = test else { return false };
    matches!(compare.left.as_ref(), Expr::Name(n) if n.id.as_str() == "__name__")
        && matches!(compare.comparators.first(), Some(Expr::Constant(c)) if matches!(&c.value, Constant::Str(s) if s == "__main__"))
}

fn value_defs(target: &Expr, value: Option<&Expr>, annotation: Option<&Expr>, line: usize, ir: &mut ModuleIr) {
    let names: Vec<String> = match target {
        Expr::Name(name) => vec![name.id.to_string()],
        Expr::Tuple(tuple) => tuple.elts.iter().filter_map(|e| if let Expr::Name(n) = e { Some(n.id.to_string()) } else { None }).collect(),
        _ => Vec::new(),
    };
    let mut mentions = Mentions::default();
    value.iter().chain(annotation.iter()).for_each(|e| mentions.expr(e));
    let declaration = Declaration { names: mentions.names.clone(), acts: value.is_some_and(|v| holds_lambda(v)) };
    for name in names.into_iter().filter(|n| n != "__all__") {
        ir.defs.push(Def {
            private: name.starts_with('_'),
            visibility: Visibility::of_private(name.starts_with('_')),
            name,
            content: Content::Value(declaration.clone()),
            line,
            doc: None,
            names: mentions.names.clone(),
            members: mentions.members.clone(),
            owner: None,
            implements: None,
            text: String::new(),
        });
    }
}

/// The docstring of a body (its first statement as a string literal).
fn docstring(body: &[Stmt]) -> Option<String> {
    match body.first() {
        Some(Stmt::Expr(e)) => match e.value.as_ref() {
            Expr::Constant(c) => match &c.value {
                Constant::Str(text) => Some(text.clone()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

/// The parts of a `def` or `async def` the reader reads.
struct FnSyntax<'a> {
    name: &'a str,
    args: &'a rustpython_ast::Arguments,
    returns: Option<&'a Expr>,
    decorators: &'a [Expr],
    body: &'a [Stmt],
    text: &'a str,
}

impl<'a> FnSyntax<'a> {
    fn of(stmt: &'a Stmt, source: &'a str) -> Option<FnSyntax<'a>> {
        let text = stmt_text(source, stmt);
        match stmt {
            Stmt::FunctionDef(f) => {
                Some(FnSyntax { name: f.name.as_str(), args: &f.args, returns: f.returns.as_deref(), decorators: &f.decorator_list, body: &f.body, text })
            }
            Stmt::AsyncFunctionDef(f) => {
                Some(FnSyntax { name: f.name.as_str(), args: &f.args, returns: f.returns.as_deref(), decorators: &f.decorator_list, body: &f.body, text })
            }
            _ => None,
        }
    }
}

/// The source spelling of an expression.
fn expr_text(source: &str, expr: &Expr) -> String {
    let range = expr.range();
    source.get(range.start().to_usize()..range.end().to_usize()).unwrap_or("").trim().to_string()
}

fn function(syntax: &FnSyntax<'_>, line: usize, source: &str, lines: &Lines, owner: Option<&str>) -> Def {
    let (name, returns, body) = (syntax.name, syntax.returns, syntax.body);
    let mut mentions = Mentions::default();
    mentions.function(syntax.args, returns, syntax.decorators, body);
    let params = params(syntax.args, source);
    Def {
        name: name.to_string(),
        content: Content::Function(body_of(&params, returns.map(|r| expr_text(source, r)), body, lines)),
        line,
        private: name.starts_with('_') && !name.ends_with("__"),
        visibility: Visibility::of_private(name.starts_with('_') && !name.ends_with("__")),
        doc: docstring(body),
        names: mentions.names,
        members: mentions.members,
        owner: owner.map(str::to_string),
        implements: None,
        text: syntax.text.to_string(),
    }
}

fn params(args: &rustpython_ast::Arguments, source: &str) -> Vec<Param> {
    args.posonlyargs
        .iter()
        .chain(&args.args)
        .chain(&args.kwonlyargs)
        .map(|arg| Param {
            name: arg.def.arg.to_string(),
            annotation: arg.def.annotation.as_deref().map(|a| expr_text(source, a)),
            default: arg.default.as_deref().map(|d| match d {
                Expr::Constant(c) => match c.value {
                    Constant::Bool(_) => DefaultValue::Bool,
                    Constant::None => DefaultValue::None,
                    _ => DefaultValue::Other,
                },
                _ => DefaultValue::Other,
            }),
        })
        .collect()
}

/// What a class body says outside its methods: the annotations and the values of its fields. A statement other than a field, a docstring, or `pass` acts.
fn class_declaration(body: &[Stmt]) -> Declaration {
    let mut mentions = Mentions::default();
    let mut acts = false;
    for stmt in body {
        let exprs: Vec<&Expr> = match stmt {
            Stmt::AnnAssign(s) => std::iter::once(s.annotation.as_ref()).chain(s.value.as_deref()).collect(),
            Stmt::Assign(s) => vec![s.value.as_ref()],
            Stmt::Expr(s) if matches!(s.value.as_ref(), Expr::Constant(_)) => Vec::new(),
            Stmt::Pass(_) => Vec::new(),
            _ => {
                acts = true;
                Vec::new()
            }
        };
        acts |= exprs.iter().any(|e| holds_lambda(e));
        exprs.into_iter().for_each(|e| mentions.expr(e));
    }
    Declaration { names: mentions.names, acts }
}

fn class_def(stmt: &Stmt, class: &rustpython_ast::StmtClassDef, line: usize, source: &str, lines: &Lines, ir: &mut ModuleIr) {
    let name = class.name.to_string();
    let mut mentions = Mentions::default();
    mentions.stmts(std::slice::from_ref(stmt));
    let is_enum = class.bases.iter().any(|b| expr_text(source, b).ends_with("Enum"));
    let mut fields: Vec<String> = Vec::new();
    let mut methods = Vec::new();
    for stmt in &class.body {
        let at = lines.line(stmt.range().start().to_usize());
        match stmt {
            Stmt::AnnAssign(s) => {
                if let Expr::Name(n) = s.target.as_ref() {
                    push_new(&mut fields, n.id.as_str());
                }
            }
            Stmt::FunctionDef(_) | Stmt::AsyncFunctionDef(_) => {
                if let Some(syntax) = FnSyntax::of(stmt, source) {
                    methods.push(function(&syntax, at, source, lines, Some(&name)));
                }
            }
            _ => {}
        }
    }
    // The fields the methods assign through `self`.
    for method in &methods {
        for unit in method.content.body().iter().flat_map(|b| &b.units) {
            if unit.kind == UnitKind::Effect {
                for access in unit.uses.iter().filter(|a| a.root == "self") {
                    if let Some(field) = &access.field {
                        if assigned_through_self(method, field) {
                            push_new(&mut fields, field);
                        }
                    }
                }
            }
        }
    }
    let method_names: BTreeSet<&str> = methods.iter().map(|m| m.name.as_str()).collect();
    let field_set: BTreeSet<&str> = fields.iter().map(String::as_str).collect();
    let shape_methods = methods
        .iter()
        .map(|m| {
            let selfish: Vec<&Access> = m.content.body().iter().flat_map(|b| b.units.iter()).flat_map(unit_reads).filter(|a| a.root == "self").collect();
            Method {
                name: m.name.clone(),
                fields: selfish.iter().filter_map(|a| a.field.clone()).filter(|f| field_set.contains(f.as_str())).collect(),
                calls: selfish.iter().filter_map(|a| a.field.clone()).filter(|f| method_names.contains(f.as_str())).collect(),
            }
        })
        .collect();
    if !is_enum {
        ir.types.push(TypeShape { name: name.clone(), line, fields, methods: shape_methods, callable: BTreeSet::new() });
    }
    ir.defs.push(Def {
        private: name.starts_with('_'),
        visibility: Visibility::of_private(name.starts_with('_')),
        name,
        content: Content::Type(class_declaration(&class.body)),
        line,
        doc: docstring(&class.body),
        names: mentions.names,
        members: mentions.members,
        owner: None,
        implements: None,
        text: String::new(),
    });
    ir.defs.extend(methods);
}

fn push_new(fields: &mut Vec<String>, name: &str) {
    if !fields.iter().any(|f| f == name) {
        fields.push(name.to_string());
    }
}

/// Whether the method writes `self.<field>` (the writes are kept as the binds of its Effect units, spelled `self.<field>`).
fn assigned_through_self(method: &Def, field: &str) -> bool {
    let spelled = format!("self.{}", field);
    method.content.body().iter().flat_map(|b| &b.units).any(|u| u.binds.iter().any(|b| *b == spelled))
}

fn unit_reads(unit: &Unit) -> impl Iterator<Item = &Access> {
    unit.uses.iter().chain(unit.conds.iter()).chain(unit.calls.iter().flat_map(|c| c.args.iter().flat_map(|(_, r)| r.iter())))
}

// ---- the units of a body ----

fn body_of(params: &[Param], returns: Option<String>, body: &[Stmt], lines: &Lines) -> FunctionBody {
    let mut reader = BodyReader { lines, out: FunctionBody { params: params.to_vec(), returns, ..FunctionBody::default() } };
    reader.block(body, &[]);
    reader.out
}

struct BodyReader<'a> {
    lines: &'a Lines,
    out: FunctionBody,
}

fn target_names(target: &Expr, out: &mut Vec<String>) {
    match target {
        Expr::Name(n) => out.push(n.id.to_string()),
        Expr::Tuple(t) => t.elts.iter().for_each(|e| target_names(e, out)),
        Expr::List(t) => t.elts.iter().for_each(|e| target_names(e, out)),
        Expr::Starred(s) => target_names(&s.value, out),
        _ => {}
    }
}

/// Whether a block always leaves (its last statement returns, raises, continues, or breaks) — the statements after a guard run under its condition.
fn leaves(block: &[Stmt]) -> bool {
    matches!(block.last(), Some(Stmt::Return(_) | Stmt::Raise(_) | Stmt::Continue(_) | Stmt::Break(_)))
}

impl BodyReader<'_> {
    fn line(&self, stmt: &Stmt) -> usize {
        self.lines.line(stmt.range().start().to_usize())
    }

    fn push(&mut self, kind: UnitKind, line: usize, binds: Vec<String>, found: Reads, conds: &[Access]) {
        self.out.units.push(Unit { kind, line, binds, uses: found.uses, calls: found.calls, conds: conds.to_vec() });
    }

    fn branch(&mut self, line: usize, test: &Expr) -> Vec<Access> {
        let found = reads(test);
        let flat = found.flat();
        self.out.branches.push(super::ir::Branch { line, uses: found.uses, calls: found.calls });
        flat
    }

    fn block(&mut self, stmts: &[Stmt], conds: &[Access]) {
        let mut conds = conds.to_vec();
        for stmt in stmts {
            if let Some(guard) = self.stmt(stmt, &conds) {
                conds.extend(guard);
            }
        }
    }

    /// Reads one statement; returns the reads of a guard whose taken branch leaves (they then condition the statements after it).
    fn stmt(&mut self, stmt: &Stmt, conds: &[Access]) -> Option<Vec<Access>> {
        let line = self.line(stmt);
        match stmt {
            Stmt::Assign(s) => self.assign(&s.targets, &s.value, line, conds),
            Stmt::AnnAssign(s) => {
                if let Some(value) = &s.value {
                    self.assign(std::slice::from_ref(s.target.as_ref()), value, line, conds);
                }
            }
            Stmt::AugAssign(s) => {
                let mut found = reads(&s.value);
                found.uses.extend(reads(&s.target).uses);
                match s.target.as_ref() {
                    Expr::Name(n) => self.push(UnitKind::Bind, line, vec![n.id.to_string()], found, conds),
                    _ => self.push(UnitKind::Effect, line, written(&s.target), found, conds),
                }
            }
            Stmt::Return(s) => match s.value.as_deref() {
                Some(Expr::Tuple(t)) => t.elts.iter().for_each(|e| self.push(UnitKind::Return, line, Vec::new(), reads(e), conds)),
                Some(Expr::Dict(d)) => d.values.iter().for_each(|e| self.push(UnitKind::Return, line, Vec::new(), reads(e), conds)),
                Some(value) => self.push(UnitKind::Return, line, Vec::new(), reads(value), conds),
                None => self.push(UnitKind::Return, line, Vec::new(), Reads::default(), conds),
            },
            Stmt::Expr(s) => {
                if !matches!(s.value.as_ref(), Expr::Constant(_)) {
                    self.push(UnitKind::Effect, line, Vec::new(), reads(&s.value), conds);
                }
            }
            Stmt::Raise(s) => {
                let mut found = Reads::default();
                for part in s.exc.iter().chain(s.cause.iter()) {
                    let inner = reads(part);
                    found.uses.extend(inner.uses);
                    found.calls.extend(inner.calls);
                }
                self.push(UnitKind::Raise, line, Vec::new(), found, conds);
            }
            Stmt::Delete(s) => {
                let mut found = Reads::default();
                s.targets.iter().for_each(|t| found.uses.extend(reads(t).flat()));
                self.push(UnitKind::Effect, line, Vec::new(), found, conds);
            }
            Stmt::If(s) => {
                let test = self.branch(line, &s.test);
                let inner: Vec<Access> = conds.iter().cloned().chain(test.iter().cloned()).collect();
                self.block(&s.body, &inner);
                self.block(&s.orelse, &inner);
                if leaves(&s.body) || (!s.orelse.is_empty() && leaves(&s.orelse)) {
                    return Some(test);
                }
            }
            Stmt::While(s) => {
                let test = self.branch(line, &s.test);
                let inner: Vec<Access> = conds.iter().cloned().chain(test).collect();
                self.block(&s.body, &inner);
                self.block(&s.orelse, conds);
            }
            Stmt::For(s) => self.for_loop(&s.target, &s.iter, &s.body, &s.orelse, line, conds),
            Stmt::AsyncFor(s) => self.for_loop(&s.target, &s.iter, &s.body, &s.orelse, line, conds),
            Stmt::With(s) => self.with(&s.items, &s.body, line, conds),
            Stmt::AsyncWith(s) => self.with(&s.items, &s.body, line, conds),
            Stmt::Match(s) => {
                let mut subject = self.branch(line, &s.subject);
                for case in &s.cases {
                    let mut inner: Vec<Access> = conds.iter().cloned().chain(subject.iter().cloned()).collect();
                    if let Some(guard) = &case.guard {
                        let guard = reads(guard).flat();
                        subject.extend(guard.iter().cloned());
                        inner.extend(guard);
                    }
                    self.block(&case.body, &inner);
                }
            }
            Stmt::Try(s) => {
                self.block(&s.body, conds);
                for rustpython_ast::ExceptHandler::ExceptHandler(h) in &s.handlers {
                    // The name a handler gives the exception is not recorded: it holds no input of the function, so an output that reads it alone is, like a
                    // constant one, no work of its own.
                    self.block(&h.body, conds);
                }
                self.block(&s.orelse, conds);
                self.block(&s.finalbody, conds);
            }
            Stmt::TryStar(s) => {
                self.block(&s.body, conds);
                self.block(&s.orelse, conds);
                self.block(&s.finalbody, conds);
            }
            Stmt::FunctionDef(f) => self.closure(f.name.as_str(), &f.args, &f.body, line, conds),
            Stmt::AsyncFunctionDef(f) => self.closure(f.name.as_str(), &f.args, &f.body, line, conds),
            Stmt::Import(s) => {
                let names = s.names.iter().map(|a| a.asname.as_ref().unwrap_or(&a.name).to_string()).collect();
                self.push(UnitKind::Bind, line, names, Reads::default(), conds);
            }
            Stmt::ImportFrom(s) => {
                let names = s.names.iter().map(|a| a.asname.as_ref().unwrap_or(&a.name).to_string()).collect();
                self.push(UnitKind::Bind, line, names, Reads::default(), conds);
            }
            _ => {}
        }
        None
    }

    fn assign(&mut self, targets: &[Expr], value: &Expr, line: usize, conds: &[Access]) {
        let mut names = Vec::new();
        targets.iter().for_each(|t| target_names(t, &mut names));
        let writes: Vec<&Expr> = targets.iter().filter(|t| matches!(t, Expr::Attribute(_) | Expr::Subscript(_))).collect();
        if is_carrier_source(value) {
            self.out.carriers.extend(names.iter().cloned());
        }
        if writes.is_empty() {
            self.push(UnitKind::Bind, line, names, reads(value), conds);
        } else {
            // A write to a field or a subscript is an effect: it reads the value and the written place's root.
            let mut found = reads(value);
            let mut spelled = Vec::new();
            for target in writes {
                found.uses.extend(reads(target).flat());
                spelled.extend(written(target));
            }
            self.push(UnitKind::Effect, line, spelled, found, conds);
        }
    }

    fn for_loop(&mut self, target: &Expr, iter: &Expr, body: &[Stmt], orelse: &[Stmt], line: usize, conds: &[Access]) {
        let mut names = Vec::new();
        target_names(target, &mut names);
        let found = reads(iter);
        let over = found.flat();
        self.push(UnitKind::Bind, line, names, found, conds);
        let inner: Vec<Access> = conds.iter().cloned().chain(over).collect();
        self.block(body, &inner);
        self.block(orelse, conds);
    }

    fn with(&mut self, items: &[rustpython_ast::WithItem], body: &[Stmt], line: usize, conds: &[Access]) {
        for item in items {
            let mut names = Vec::new();
            if let Some(vars) = &item.optional_vars {
                target_names(vars, &mut names);
            }
            let kind = if names.is_empty() { UnitKind::Effect } else { UnitKind::Bind };
            self.push(kind, line, names, reads(&item.context_expr), conds);
        }
        self.block(body, conds);
    }

    /// A nested function binds its name from the names it reads (a closure is one value of the outer function).
    fn closure(&mut self, name: &str, args: &rustpython_ast::Arguments, body: &[Stmt], line: usize, conds: &[Access]) {
        let mut mentions = Mentions::default();
        mentions.function(args, None, &[], body);
        let found = Reads { uses: mentions.names.iter().map(|n| Access::name(n)).collect(), calls: Vec::new() };
        self.push(UnitKind::Bind, line, vec![name.to_string()], found, conds);
    }
}

/// The spelling of a written place (`self.count` for `self.count = …`), kept in an Effect unit's binds.
fn written(target: &Expr) -> Vec<String> {
    reads(target).flat().iter().map(Access::spelled).collect()
}
