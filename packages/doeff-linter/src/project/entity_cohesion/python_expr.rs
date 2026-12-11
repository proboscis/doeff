//! The reads of a Python expression as the EntityCohesionIR spells them: the names and fields it reads outside its calls' arguments, the calls with the reads of
//! each argument, and the names and members it mentions at all (the k_mod edges).

use std::collections::BTreeSet;

use rustpython_ast::{Constant, Expr, Stmt};

use super::ir::{Access, CallSite};

/// The root a Python program reads the process environment through.
pub(super) const ENVIRON: &str = "os.environ";
/// The calls that read one key of a mapping or one attribute: `m.get("k")`, `getattr(x, "k")`.
const KEYED_METHODS: &[&str] = &["get", "pop", "setdefault", "getlist", "get_flag", "get_one", "getenv"];
const KEYED_FUNCTIONS: &[&str] = &["getattr", "hasattr", "getenv"];

/// The reads of an expression.
#[derive(Debug, Default)]
pub(super) struct Reads {
    pub(super) uses: Vec<Access>,
    pub(super) calls: Vec<CallSite>,
}

impl Reads {
    /// Every read, the calls' arguments included.
    pub(super) fn flat(&self) -> Vec<Access> {
        let mut out = self.uses.clone();
        for call in &self.calls {
            out.extend(call.args.iter().flat_map(|(_, reads)| reads.iter().cloned()));
        }
        out
    }
}

fn string(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Constant(c) => match &c.value {
            Constant::Str(text) => Some(text.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// The root a field read hangs on: a plain name, or the process environment (`os.environ`).
pub(super) fn simple_root(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(name) => Some(name.id.to_string()),
        Expr::Attribute(attr) if attr.attr.as_str() == "environ" && matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == "os") => {
            Some(ENVIRON.to_string())
        }
        _ => None,
    }
}

/// The last name of a callee (`f`, `x.f` → `f`).
fn callee_name(func: &Expr) -> String {
    match func {
        Expr::Name(name) => name.id.to_string(),
        Expr::Attribute(attr) => attr.attr.to_string(),
        _ => String::new(),
    }
}

/// The reads of an expression.
pub(super) fn reads(expr: &Expr) -> Reads {
    let mut out = Reads::default();
    walk(expr, &mut out);
    out
}

fn all(exprs: &[Expr], out: &mut Reads) {
    for expr in exprs {
        walk(expr, out);
    }
}

fn walk(expr: &Expr, out: &mut Reads) {
    match expr {
        Expr::Name(name) => out.uses.push(Access::name(name.id.as_str())),
        Expr::Attribute(attr) => match simple_root(expr) {
            Some(root) => out.uses.push(Access::name(&root)),
            None => match simple_root(&attr.value) {
                Some(root) => out.uses.push(Access::field(&root, attr.attr.as_str())),
                None => walk(&attr.value, out),
            },
        },
        Expr::Subscript(sub) => match (simple_root(&sub.value), string(&sub.slice)) {
            (Some(root), Some(key)) => out.uses.push(Access::field(&root, key)),
            _ => {
                walk(&sub.value, out);
                walk(&sub.slice, out);
            }
        },
        Expr::Call(call) => walk_call(call, out),
        Expr::BoolOp(e) => all(&e.values, out),
        Expr::NamedExpr(e) => walk(&e.value, out),
        Expr::BinOp(e) => {
            walk(&e.left, out);
            walk(&e.right, out);
        }
        Expr::UnaryOp(e) => walk(&e.operand, out),
        Expr::Lambda(e) => walk(&e.body, out),
        Expr::IfExp(e) => {
            walk(&e.test, out);
            walk(&e.body, out);
            walk(&e.orelse, out);
        }
        Expr::Dict(e) => {
            for key in e.keys.iter().flatten() {
                walk(key, out);
            }
            all(&e.values, out);
        }
        Expr::Set(e) => all(&e.elts, out),
        Expr::List(e) => all(&e.elts, out),
        Expr::Tuple(e) => all(&e.elts, out),
        Expr::ListComp(e) => comprehension(std::slice::from_ref(e.elt.as_ref()), &e.generators, out),
        Expr::SetComp(e) => comprehension(std::slice::from_ref(e.elt.as_ref()), &e.generators, out),
        Expr::GeneratorExp(e) => comprehension(std::slice::from_ref(e.elt.as_ref()), &e.generators, out),
        Expr::DictComp(e) => {
            walk(&e.key, out);
            comprehension(std::slice::from_ref(e.value.as_ref()), &e.generators, out);
        }
        Expr::Await(e) => walk(&e.value, out),
        Expr::Yield(e) => {
            if let Some(value) = &e.value {
                walk(value, out);
            }
        }
        Expr::YieldFrom(e) => walk(&e.value, out),
        Expr::Compare(e) => {
            walk(&e.left, out);
            all(&e.comparators, out);
        }
        Expr::FormattedValue(e) => walk(&e.value, out),
        Expr::JoinedStr(e) => all(&e.values, out),
        Expr::Starred(e) => walk(&e.value, out),
        Expr::Slice(e) => {
            for part in [&e.lower, &e.upper, &e.step].into_iter().flatten() {
                walk(part, out);
            }
        }
        Expr::Constant(_) => {}
    }
}

fn comprehension(elts: &[Expr], generators: &[rustpython_ast::Comprehension], out: &mut Reads) {
    all(elts, out);
    for generator in generators {
        walk(&generator.iter, out);
        all(&generator.ifs, out);
    }
}

fn walk_call(call: &rustpython_ast::ExprCall, out: &mut Reads) {
    let key = call.args.first().and_then(string);
    // `m.get("k")`, `os.environ.get("K")`, `os.getenv("K")`: one key of a mapping.
    if let Expr::Attribute(attr) = call.func.as_ref() {
        let method = attr.attr.as_str();
        if KEYED_METHODS.contains(&method) {
            let root = if method == "getenv" && matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == "os") {
                Some(ENVIRON.to_string())
            } else {
                simple_root(&attr.value)
            };
            if let (Some(root), Some(key)) = (root, key) {
                out.uses.push(Access::field(&root, key));
                all(&call.args[1..], out);
                return;
            }
        }
    }
    // `getattr(x, "k")`, `getenv("K")`.
    if let Expr::Name(name) = call.func.as_ref() {
        let function = name.id.as_str();
        if KEYED_FUNCTIONS.contains(&function) {
            if function == "getenv" {
                if let Some(key) = key {
                    out.uses.push(Access::field(ENVIRON, key));
                    return;
                }
            } else if let (Some(root), Some(key)) = (call.args.first().and_then(simple_root), call.args.get(1).and_then(string)) {
                out.uses.push(Access::field(&root, key));
                return;
            }
        }
    }
    // The receiver of a method call is read: `self.items.append(x)` reads `self.items`.
    if let Expr::Attribute(attr) = call.func.as_ref() {
        walk(&attr.value, out);
    }
    let receiver = match call.func.as_ref() {
        Expr::Attribute(attr) => Some(reads(&attr.value).flat()),
        _ => None,
    };
    let mut site = CallSite { callee: callee_name(&call.func), receiver, args: Vec::new() };
    for arg in &call.args {
        let inner = reads(arg);
        site.args.push((None, inner.flat()));
        out.calls.extend(inner.calls);
    }
    for keyword in &call.keywords {
        let inner = reads(&keyword.value);
        site.args.push((keyword.arg.as_ref().map(|a| a.to_string()), inner.flat()));
        out.calls.extend(inner.calls);
    }
    out.calls.push(site);
}

/// Whether an expression produces an untransformed carrier: `parse_args()`, `vars(…)`, `json.loads(…)`, `dict(…)`, a dict literal, or `os.environ`.
pub(super) fn is_carrier_source(expr: &Expr) -> bool {
    match expr {
        Expr::Dict(_) | Expr::DictComp(_) => true,
        Expr::Attribute(_) => simple_root(expr).as_deref() == Some(ENVIRON),
        Expr::Call(call) => {
            let name = callee_name(&call.func);
            matches!(name.as_str(), "parse_args" | "parse_known_args" | "vars" | "loads" | "load" | "safe_load" | "dict" | "copy" | "to_dict" | "asdict")
                && (name != "copy" || matches!(call.func.as_ref(), Expr::Attribute(a) if simple_root(&a.value).as_deref() == Some(ENVIRON)))
        }
        Expr::Await(e) => is_carrier_source(&e.value),
        _ => false,
    }
}

/// The names and members an expression mentions at all (a definition's k_mod edges and the fields it touches).
#[derive(Debug, Default)]
pub(super) struct Mentions {
    pub(super) names: BTreeSet<String>,
    pub(super) members: BTreeSet<String>,
}

impl Mentions {
    pub(super) fn expr(&mut self, expr: &Expr) {
        let found = reads(expr);
        for access in found.flat() {
            self.names.insert(access.root.clone());
            if let Some(field) = access.field {
                self.members.insert(field);
            }
        }
        for call in &found.calls {
            self.names.insert(call.callee.clone());
        }
        // A keyword argument names a member: `Record(field=…)`.
        self.keywords(expr);
    }

    fn keywords(&mut self, expr: &Expr) {
        if let Expr::Call(call) = expr {
            self.members.extend(call.keywords.iter().filter_map(|k| k.arg.as_ref().map(|a| a.to_string())));
            for arg in call.args.iter().chain(call.keywords.iter().map(|k| &k.value)) {
                self.keywords(arg);
            }
        }
    }

    pub(super) fn stmts(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::FunctionDef(f) => {
                self.names.insert(f.name.to_string());
                self.function(&f.args, f.returns.as_deref(), &f.decorator_list, &f.body);
            }
            Stmt::AsyncFunctionDef(f) => {
                self.names.insert(f.name.to_string());
                self.function(&f.args, f.returns.as_deref(), &f.decorator_list, &f.body);
            }
            Stmt::ClassDef(c) => {
                for expr in c.bases.iter().chain(&c.decorator_list).chain(c.keywords.iter().map(|k| &k.value)) {
                    self.expr(expr);
                }
                self.stmts(&c.body);
            }
            Stmt::Return(s) => s.value.iter().for_each(|v| self.expr(v)),
            Stmt::Delete(s) => s.targets.iter().for_each(|t| self.expr(t)),
            Stmt::Assign(s) => {
                s.targets.iter().for_each(|t| self.expr(t));
                self.expr(&s.value);
            }
            Stmt::AugAssign(s) => {
                self.expr(&s.target);
                self.expr(&s.value);
            }
            Stmt::AnnAssign(s) => {
                self.expr(&s.target);
                self.expr(&s.annotation);
                s.value.iter().for_each(|v| self.expr(v));
                if let Expr::Name(name) = s.target.as_ref() {
                    self.members.insert(name.id.to_string());
                }
            }
            Stmt::For(s) => {
                self.expr(&s.target);
                self.expr(&s.iter);
                self.stmts(&s.body);
                self.stmts(&s.orelse);
            }
            Stmt::AsyncFor(s) => {
                self.expr(&s.iter);
                self.stmts(&s.body);
                self.stmts(&s.orelse);
            }
            Stmt::While(s) => {
                self.expr(&s.test);
                self.stmts(&s.body);
                self.stmts(&s.orelse);
            }
            Stmt::If(s) => {
                self.expr(&s.test);
                self.stmts(&s.body);
                self.stmts(&s.orelse);
            }
            Stmt::With(s) => {
                s.items.iter().for_each(|i| self.expr(&i.context_expr));
                self.stmts(&s.body);
            }
            Stmt::AsyncWith(s) => {
                s.items.iter().for_each(|i| self.expr(&i.context_expr));
                self.stmts(&s.body);
            }
            Stmt::Match(s) => {
                self.expr(&s.subject);
                for case in &s.cases {
                    case.guard.iter().for_each(|g| self.expr(g));
                    self.stmts(&case.body);
                }
            }
            Stmt::Raise(s) => s.exc.iter().chain(s.cause.iter()).for_each(|e| self.expr(e)),
            Stmt::Try(s) => {
                self.stmts(&s.body);
                for rustpython_ast::ExceptHandler::ExceptHandler(h) in &s.handlers {
                    h.type_.iter().for_each(|t| self.expr(t));
                    self.stmts(&h.body);
                }
                self.stmts(&s.orelse);
                self.stmts(&s.finalbody);
            }
            Stmt::TryStar(s) => {
                self.stmts(&s.body);
                self.stmts(&s.orelse);
                self.stmts(&s.finalbody);
            }
            Stmt::Assert(s) => {
                self.expr(&s.test);
                s.msg.iter().for_each(|m| self.expr(m));
            }
            Stmt::Expr(s) => self.expr(&s.value),
            _ => {}
        }
    }

    pub(super) fn function(&mut self, args: &rustpython_ast::Arguments, returns: Option<&Expr>, decorators: &[Expr], body: &[Stmt]) {
        for arg in args.posonlyargs.iter().chain(&args.args).chain(&args.kwonlyargs) {
            arg.def.annotation.iter().for_each(|a| self.expr(a));
            arg.default.iter().for_each(|d| self.expr(d));
        }
        returns.iter().for_each(|r| self.expr(r));
        decorators.iter().for_each(|d| self.expr(d));
        self.stmts(body);
    }
}
