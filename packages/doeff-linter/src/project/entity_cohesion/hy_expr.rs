//! The reads of a Hy form as the EntityCohesionIR spells them (the Hy counterpart of python_expr): the names and fields it reads outside its calls' arguments,
//! the calls with the reads of each argument, and the names and members it mentions at all.

use std::collections::BTreeSet;

use doeff_indexer::hy_index::reader::{Form, Node, Reader, Span, StrKind};

use super::ir::{Access, CallSite};

/// The root a Hy program reads the process environment through (`os.environ`).
pub(super) const ENVIRON: &str = "os.environ";
/// The heads that are not calls: their arguments are read as plain reads.
const SPECIAL: &[&str] = &[
    "if", "when", "unless", "cond", "match", "case", "let", "setv", "setx", "val", "var", "<-", "do", "fn", "fn/a", "lfor", "gfor", "sfor", "dfor", "for", "while",
    "return", "yield", "yield-from", "await", "try", "except", "finally", "else", "with", "with/a", "and", "or", "not", "quote", "quasiquote", "=", "!=", "<", ">",
    "<=", ">=", "+", "-", "*", "/", "//", "%", "**", "is", "is-not", "in", "not-in", "raise", "assert", "del", "global", "nonlocal", "import", "require", ":", "|",
    "->", "->>", "as->", "!", "unpack-iterable", "unpack-mapping", "tuple", "list", "dict", "set",
];
/// The calls that read one key or attribute: `(get m "k")`, `(.get m "k")`, `(getattr x "k")`.
const KEYED: &[&str] = &["get", ".get", "getattr", "hasattr", ".pop", ".setdefault"];

/// A Hy name with `-` read as `_` (the spelling Hy compiles to).
pub(super) fn normal(name: &str) -> String {
    name.replace('-', "_")
}

/// The reads of a form.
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

    pub(super) fn absorb(&mut self, other: Reads) {
        self.uses.extend(other.uses);
        self.calls.extend(other.calls);
    }
}

/// The forms of a sequence without the discarded ones (`#_`).
pub(super) fn live(items: &[Form]) -> Vec<&Form> {
    items.iter().filter(|f| !matches!(f.node, Node::Discarded)).collect()
}

pub(super) fn text<'a>(source: &'a str, form: &Form) -> &'a str {
    source.get(form.span.start..form.span.end).unwrap_or("")
}

/// The head symbol of a `( … )` form and its live items.
pub(super) fn head<'a, 'f>(source: &'a str, form: &'f Form) -> Option<(&'a str, Vec<&'f Form>)> {
    let items = live(form.paren_items()?);
    let first = items.first()?;
    matches!(first.node, Node::Symbol).then(|| (text(source, first), items))
}

/// The read a symbol is: `x` alone, `x.f` a field, `os.environ` the environment.
fn symbol_access(symbol: &str) -> Option<Access> {
    if symbol.is_empty() || symbol.starts_with('.') || symbol == "None" || symbol == "True" || symbol == "False" {
        return None;
    }
    if symbol == ENVIRON || symbol.starts_with("os.environ.") {
        return Some(Access::name(ENVIRON));
    }
    let mut parts = symbol.split('.');
    let root = normal(parts.next()?);
    match parts.next().filter(|p| !p.is_empty()) {
        Some(field) => Some(Access::field(&root, &normal(field))),
        None => Some(Access::name(&root)),
    }
}

/// The root of a keyed read: a plain symbol or the environment.
fn simple_root(source: &str, form: &Form) -> Option<String> {
    if !matches!(form.node, Node::Symbol) {
        return None;
    }
    let symbol = text(source, form);
    if symbol == ENVIRON {
        return Some(ENVIRON.to_string());
    }
    (!symbol.contains('.')).then(|| normal(symbol))
}

/// A string or keyword spelling a key.
fn key_of(source: &str, form: &Form) -> Option<String> {
    match &form.node {
        Node::Str { body, .. } => source.get(body.start..body.end).map(normal),
        Node::Keyword => Some(normal(text(source, form).trim_start_matches(':'))),
        _ => None,
    }
}

/// The expressions an f-string formats: the first form of each replacement field of the string whose body is `body` (`f"{x:.2f} {(f y)!r}"` → `x`, `(f y)`).
/// The reader's field range runs to the closing brace, so the `!r` conversion and the `:spec` after the expression are cut here — else `x:.2f` reads as one name.
fn fstring_expressions(source: &str, body: &Span) -> Vec<Form> {
    Reader::format_fields(source, body.start, body.end)
        .into_iter()
        .filter_map(|(start, end)| Reader::new(source, start, expression_end(source, start, end)).read_all().into_iter().next())
        .collect()
}

/// Where the expression of the replacement field `[start, end)` ends: before the first `:` outside brackets and strings (the format spec), and before a trailing `!r` / `!s` / `!a`.
fn expression_end(source: &str, start: usize, end: usize) -> usize {
    let bytes = source.as_bytes();
    let (mut depth, mut pos, mut stop) = (0usize, start, end);
    while pos < end {
        match bytes[pos] {
            b'"' => {
                pos += 1;
                while pos < end && bytes[pos] != b'"' {
                    pos += if bytes[pos] == b'\\' { 2 } else { 1 };
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && pos > start => {
                stop = pos;
                break;
            }
            _ => {}
        }
        pos += 1;
    }
    let field = source.get(start..stop).unwrap_or("").trim_end();
    let conversion = field.len() >= 2 && field.as_bytes()[field.len() - 2] == b'!' && matches!(field.as_bytes()[field.len() - 1], b'r' | b's' | b'a');
    if conversion {
        start + field.len() - 2
    } else {
        stop
    }
}

pub(super) fn reads(source: &str, form: &Form) -> Reads {
    let mut out = Reads::default();
    walk(source, form, &mut out);
    out
}

fn walk(source: &str, form: &Form, out: &mut Reads) {
    match &form.node {
        Node::Symbol => out.uses.extend(symbol_access(text(source, form))),
        Node::Seq { items, .. } => {
            if form.paren_items().is_some() {
                if seq_call(source, form, out) {
                    return;
                }
            }
            for item in live(items) {
                walk(source, item, out);
            }
        }
        Node::Prefixed { inner, .. } | Node::Tagged { inner } => {
            if let Some(inner) = inner {
                walk(source, inner, out);
            }
        }
        Node::Annotated { target, .. } => {
            if let Some(target) = target {
                walk(source, target, out);
            }
        }
        Node::Str { kind: StrKind::Format | StrKind::FormatBracket, body } => {
            for expression in fstring_expressions(source, body) {
                walk(source, &expression, out);
            }
        }
        Node::Keyword | Node::Str { .. } | Node::Number | Node::Discarded => {}
    }
}

/// Reads a `( … )` form that is a keyed read or a call (false = a special form or a bare sequence, read item by item).
fn seq_call(source: &str, form: &Form, out: &mut Reads) -> bool {
    let items = live(form.paren_items().unwrap_or(&[]));
    let Some(first) = items.first() else { return true };
    // `(:k x)`: the field k of x.
    if matches!(first.node, Node::Keyword) {
        if let Some(root) = items.get(1).and_then(|f| simple_root(source, f)) {
            out.uses.push(Access::field(&root, &normal(text(source, first).trim_start_matches(':'))));
            return true;
        }
        return false;
    }
    if !matches!(first.node, Node::Symbol) {
        return false;
    }
    let name = text(source, first);
    if name == "." {
        if let (Some(root), Some(field)) = (items.get(1).and_then(|f| simple_root(source, f)), items.get(2)) {
            out.uses.push(Access::field(&root, &normal(text(source, field))));
            items.iter().skip(3).for_each(|f| walk(source, f, out));
            return true;
        }
        return false;
    }
    if KEYED.contains(&name) {
        if let (Some(root), Some(key)) = (items.get(1).and_then(|f| simple_root(source, f)), items.get(2).and_then(|f| key_of(source, f))) {
            out.uses.push(Access::field(&root, &key));
            items.iter().skip(3).for_each(|f| walk(source, f, out));
            return true;
        }
    }
    if name == "os.getenv" {
        if let Some(key) = items.get(1).and_then(|f| key_of(source, f)) {
            out.uses.push(Access::field(ENVIRON, &key));
            return true;
        }
    }
    if SPECIAL.contains(&name) {
        return false;
    }
    // A call. `(.m x …)` reads its receiver x; `(x.m …)` reads x.m.
    let mut rest = &items[1..];
    let (callee, receiver) = if let Some(method) = name.strip_prefix('.') {
        let mut receiver = Some(Vec::new());
        if let Some(first) = rest.first() {
            walk(source, first, out);
            receiver = Some(reads(source, first).flat());
            rest = &rest[1..];
        }
        (normal(method), receiver)
    } else {
        if name.contains('.') {
            out.uses.extend(symbol_access(name));
        }
        // `(a.b.m x)` calls `m` on `a.b`.
        let receiver = name.rsplit_once('.').map(|(head, _)| symbol_access(head).into_iter().collect());
        (normal(name.rsplit('.').next().unwrap_or(name)), receiver)
    };
    let mut site = CallSite { callee, receiver, args: Vec::new() };
    let mut i = 0;
    while i < rest.len() {
        let (keyword, value) = match &rest[i].node {
            Node::Keyword if i + 1 < rest.len() => {
                i += 1;
                (Some(normal(text(source, rest[i - 1]).trim_start_matches(':'))), rest[i])
            }
            _ => (None, rest[i]),
        };
        let inner = reads(source, value);
        site.args.push((keyword, inner.flat()));
        out.calls.extend(inner.calls);
        i += 1;
    }
    out.calls.push(site);
    true
}

/// Whether a form produces an untransformed carrier: `(.parse-args …)`, `(vars …)`, `(json.loads …)`, `(dict …)`, a dict literal, or `os.environ`.
pub(super) fn is_carrier_source(source: &str, form: &Form) -> bool {
    match &form.node {
        Node::Seq { delim: doeff_indexer::hy_index::reader::Delim::Brace, .. } => true,
        Node::Symbol => text(source, form) == ENVIRON,
        _ => match head(source, form) {
            Some((name, _)) => {
                let last = name.rsplit('.').next().unwrap_or(name);
                matches!(last, "parse-args" | "parse_args" | "parse-known-args" | "vars" | "loads" | "load" | "safe-load" | "dict" | "asdict")
            }
            None => false,
        },
    }
}

/// The names and members a form mentions at all.
#[derive(Debug, Default)]
pub(super) struct Mentions {
    pub(super) names: BTreeSet<String>,
    pub(super) members: BTreeSet<String>,
}

impl Mentions {
    pub(super) fn form(&mut self, source: &str, form: &Form) {
        match &form.node {
            Node::Symbol => {
                let symbol = text(source, form);
                let parts: Vec<&str> = symbol.split('.').filter(|p| !p.is_empty()).collect();
                if let Some(first) = parts.first() {
                    self.names.insert(normal(first));
                }
                if let Some(last) = parts.last() {
                    self.names.insert(normal(last));
                }
                self.members.extend(parts.iter().skip(1).map(|p| normal(p)));
            }
            Node::Keyword => {
                self.members.insert(normal(text(source, form).trim_start_matches(':')));
            }
            Node::Seq { items, .. } => {
                let items = live(items);
                if let Some((name, _)) = head(source, form) {
                    if name == "." {
                        self.members.extend(items.iter().skip(2).filter(|f| matches!(f.node, Node::Symbol)).map(|f| normal(text(source, f))));
                    } else if KEYED.contains(&name) {
                        self.members.extend(items.get(2).and_then(|f| key_of(source, f)));
                    }
                }
                for item in items {
                    self.form(source, item);
                }
            }
            Node::Prefixed { inner, .. } | Node::Tagged { inner } => {
                if let Some(inner) = inner {
                    self.form(source, inner);
                }
            }
            Node::Annotated { annotation, target } => {
                for part in [annotation, target].into_iter().flatten() {
                    self.form(source, part);
                }
            }
            Node::Str { kind: StrKind::Format | StrKind::FormatBracket, body } => {
                for expression in fstring_expressions(source, body) {
                    self.form(source, &expression);
                }
            }
            Node::Str { .. } | Node::Number | Node::Discarded => {}
        }
    }
}
