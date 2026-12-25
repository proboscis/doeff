//! The units of a Rust function body, read from design_evidence's tokens: its parameters, its statements as units, its branches, and the reads of each.

use super::super::design_evidence::{Token, TokenKind};
use super::format_captures::captured_names;
use super::ir::{Access, Branch, CallSite, DefaultValue, FunctionBody, Param, Unit, UnitKind};
use super::lines::Lines;

/// The root a Rust program reads the process environment through (`std::env::var`).
pub(super) const ENVIRON: &str = "env";
const KEYWORDS: &[&str] = &[
    "let", "mut", "ref", "if", "else", "match", "for", "in", "while", "loop", "return", "break", "continue", "fn", "move", "as", "true", "false", "impl", "dyn",
    "where", "async", "await", "unsafe", "struct", "enum", "use", "pub", "crate", "super", "type", "const", "static",
];
/// The calls that read one key of a map or one flag of parsed arguments: `m.get("k")`, `matches.get_flag("k")`.
const KEYED_METHODS: &[&str] = &["get", "get_mut", "get_flag", "get_one", "get_many", "contains_key", "remove", "value_of", "is_present"];

/// The tokens of a module with its source.
pub(super) struct Toks<'a> {
    pub(super) tokens: &'a [Token],
    pub(super) source: &'a str,
}

impl Toks<'_> {
    pub(super) fn ident(&self, i: usize) -> Option<&str> {
        match self.tokens.get(i).map(|t| &t.kind) {
            Some(TokenKind::Ident(name)) => Some(name.as_str()),
            _ => None,
        }
    }

    pub(super) fn punct(&self, i: usize, c: char) -> bool {
        matches!(self.tokens.get(i).map(|t| &t.kind), Some(TokenKind::Punct(p)) if *p == c)
    }

    pub(super) fn text(&self, i: usize) -> &str {
        self.tokens.get(i).map(|t| self.source.get(t.start..t.end).unwrap_or("")).unwrap_or("")
    }

    fn string(&self, i: usize) -> Option<&str> {
        matches!(self.tokens.get(i).map(|t| &t.kind), Some(TokenKind::Literal)).then(|| self.text(i)).filter(|t| t.starts_with('"')).map(|t| t.trim_matches('"'))
    }

    /// The source spelling of the tokens `[from, to)`.
    fn spelled(&self, from: usize, to: usize) -> String {
        match (self.tokens.get(from), to.checked_sub(1).and_then(|l| self.tokens.get(l))) {
            (Some(a), Some(b)) if from < to => self.source.get(a.start..b.end).unwrap_or("").to_string(),
            _ => String::new(),
        }
    }

    /// The index of the bracket closing the one at `open` (`(`, `[`, or `{`).
    pub(super) fn close(&self, open: usize) -> usize {
        let mut depth = 0i32;
        for (i, t) in self.tokens.iter().enumerate().skip(open) {
            match t.kind {
                TokenKind::Punct('{' | '(' | '[') => depth += 1,
                TokenKind::Punct('}' | ')' | ']') => {
                    depth -= 1;
                    if depth == 0 {
                        return i;
                    }
                }
                _ => {}
            }
        }
        self.tokens.len().saturating_sub(1)
    }

    /// The ranges of `[from, to)` split at the commas at depth 0.
    fn split_commas(&self, from: usize, to: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let (mut start, mut depth, mut angle) = (from, 0i32, 0i32);
        for i in from..to {
            match self.tokens[i].kind {
                TokenKind::Punct('{' | '(' | '[') => depth += 1,
                TokenKind::Punct('}' | ')' | ']') => depth -= 1,
                TokenKind::Punct('<') if depth == 0 => angle += 1,
                TokenKind::Punct('>') if depth == 0 && !self.punct(i.wrapping_sub(1), '-') && !self.punct(i.wrapping_sub(1), '=') => angle -= 1,
                TokenKind::Punct(',') if depth == 0 && angle <= 0 => {
                    out.push((start, i));
                    start = i + 1;
                }
                _ => {}
            }
        }
        if start < to {
            out.push((start, to));
        }
        out
    }
}

/// The parameters, the return type, and the index of the body's `{` of the function whose name ends at `from`.
pub(super) fn signature(toks: &Toks<'_>, from: usize, end: usize) -> (Vec<Param>, Option<String>, Option<usize>) {
    let mut i = from;
    while i < end && !toks.punct(i, '(') {
        i += 1;
    }
    let close = toks.close(i);
    let mut params = Vec::new();
    for (a, b) in toks.split_commas(i + 1, close) {
        let colon = (a..b).find(|&j| toks.punct(j, ':') && !toks.punct(j + 1, ':') && !toks.punct(j.wrapping_sub(1), ':'));
        let name = (a..colon.unwrap_or(b)).filter_map(|j| toks.ident(j)).find(|n| *n != "mut" && *n != "ref");
        if let Some(name) = name {
            params.push(Param { name: name.to_string(), annotation: colon.map(|c| toks.spelled(c + 1, b)), default: None::<DefaultValue> });
        }
    }
    let mut j = close + 1;
    let mut returns = None;
    if toks.punct(j, '-') && toks.punct(j + 1, '>') {
        let start = j + 2;
        while j <= end && !toks.punct(j, '{') && toks.ident(j) != Some("where") {
            j += 1;
        }
        returns = Some(toks.spelled(start, j));
    }
    while j <= end && !toks.punct(j, '{') && !toks.punct(j, ';') {
        j += 1;
    }
    (params, returns, toks.punct(j, '{').then_some(j))
}

/// Whether an identifier read in a body is a local name (lower-case or `_` first, not a keyword) — a constant or a type is read by the module's graph instead.
fn reads_as_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_lowercase() || c == '_') && !KEYWORDS.contains(&name)
}

/// The reads of the receiver of the method call whose name is at `at` (`self.inner.f(x)` → `self.inner`, `conn.f()` → `conn`); a receiver that is not a chain of
/// names (`g().f()`, `x?.f()`) reads nothing.
fn receiver_reads(toks: &Toks<'_>, at: usize) -> Vec<Access> {
    let mut chain: Vec<&str> = Vec::new();
    let mut j = at.wrapping_sub(2);
    loop {
        let Some(name) = toks.ident(j) else { return Vec::new() };
        chain.push(name);
        if toks.punct(j.wrapping_sub(1), '.') && !toks.punct(j.wrapping_sub(2), '.') {
            j = j.wrapping_sub(2);
        } else {
            break;
        }
    }
    chain.reverse();
    match chain.as_slice() {
        [root] => vec![Access::name(root)],
        [root, field, ..] => vec![Access::field(root, field)],
        [] => Vec::new(),
    }
}

/// The reads of a token range.
#[derive(Debug, Default)]
struct Reads {
    uses: Vec<Access>,
    calls: Vec<CallSite>,
}

impl Reads {
    fn flat(&self) -> Vec<Access> {
        let mut out = self.uses.clone();
        for call in &self.calls {
            out.extend(call.args.iter().flat_map(|(_, r)| r.iter().cloned()));
        }
        out
    }
}

fn reads(toks: &Toks<'_>, from: usize, to: usize) -> Reads {
    let mut out = Reads::default();
    let mut i = from;
    while i < to {
        let Some(name) = toks.ident(i) else {
            i += 1;
            continue;
        };
        let after_dot = toks.punct(i.wrapping_sub(1), '.');
        let after_path = toks.punct(i.wrapping_sub(1), ':') && toks.punct(i.wrapping_sub(2), ':');
        let call = toks.punct(i + 1, '(');
        // `env::var("K")`: one key of the environment.
        if name == "var" && after_path && toks.ident(i.wrapping_sub(3)) == Some("env") {
            if let Some(key) = toks.string(i + 2) {
                out.uses.push(Access::field(ENVIRON, key));
                i = toks.close(i + 1) + 1;
                continue;
            }
        }
        if call && !KEYWORDS.contains(&name) {
            let close = toks.close(i + 1);
            // `m.get("k")` on a plain name: one key of it.
            if after_dot && KEYED_METHODS.contains(&name) {
                if let (Some(root), Some(key)) = (toks.ident(i.wrapping_sub(2)).filter(|_| !toks.punct(i.wrapping_sub(3), '.')), toks.string(i + 2)) {
                    out.uses.retain(|a| !(a.root == root && a.field.is_none()));
                    out.uses.push(Access::field(root, key));
                    i = close + 1;
                    continue;
                }
            }
            let receiver = after_dot.then(|| receiver_reads(toks, i));
            let mut site = CallSite { callee: name.to_string(), receiver, args: Vec::new() };
            for (a, b) in toks.split_commas(i + 2, close) {
                let inner = reads(toks, a, b);
                site.args.push((None, inner.flat()));
                out.calls.extend(inner.calls);
            }
            out.calls.push(site);
            i = close + 1;
            continue;
        }
        let macro_call = toks.punct(i + 1, '!');
        // `format!("{x}")`: the string captures `x` (the macro's own arguments are read by the loop going on into them).
        out.uses.extend(captured_names(toks, i).into_iter().filter(|captured| reads_as_name(captured)).map(Access::name));
        if !after_dot && !after_path && !macro_call && reads_as_name(name) && !toks.punct(i + 1, ':') {
            // `x.f` (not `x.f(…)`, a method call whose receiver is x itself).
            let field = toks.punct(i + 1, '.').then(|| toks.ident(i + 2)).flatten().filter(|_| !toks.punct(i + 3, '(') && !toks.punct(i + 3, ':'));
            match field {
                Some(field) => out.uses.push(Access::field(name, field)),
                None => out.uses.push(Access::name(name)),
            }
        }
        i += 1;
    }
    out
}

/// Reads the body whose `{` is at `open`.
pub(super) fn body_of(toks: &Toks<'_>, lines: &Lines, params: Vec<Param>, returns: Option<String>, open: usize) -> FunctionBody {
    let close = toks.close(open);
    let mut reader = BodyReader { toks, lines, out: FunctionBody { params, returns, ..FunctionBody::default() } };
    reader.branches(open + 1, close);
    reader.block(open + 1, close, true, &[]);
    reader.out
}

struct BodyReader<'a, 'b> {
    toks: &'a Toks<'b>,
    lines: &'a Lines,
    out: FunctionBody,
}

impl BodyReader<'_, '_> {
    fn line(&self, i: usize) -> usize {
        self.toks.tokens.get(i).map(|t| self.lines.line(t.start)).unwrap_or(0)
    }

    fn push(&mut self, kind: UnitKind, at: usize, binds: Vec<String>, found: Reads, conds: &[Access]) {
        let line = self.line(at);
        self.out.units.push(Unit { kind, line, binds, uses: found.uses, calls: found.calls, conds: conds.to_vec() });
    }

    /// The index of the `{` ending a condition that starts at `from` (a struct literal is not allowed there, so the first `{` at depth 0).
    fn cond_end(&self, from: usize, to: usize) -> usize {
        let mut depth = 0i32;
        for i in from..to {
            match self.toks.tokens[i].kind {
                TokenKind::Punct('(' | '[') => depth += 1,
                TokenKind::Punct(')' | ']') => depth -= 1,
                TokenKind::Punct('{') if depth == 0 => return i,
                _ => {}
            }
        }
        to
    }

    /// Every `if`, `while`, and `match` of the body, at any depth.
    fn branches(&mut self, from: usize, to: usize) {
        for i in from..to {
            if matches!(self.toks.ident(i), Some("if" | "while" | "match")) {
                let end = self.cond_end(i + 1, to);
                let found = reads(self.toks, i + 1, end);
                self.out.branches.push(Branch { line: self.line(i), uses: found.uses, calls: found.calls });
            }
        }
    }

    /// The statements of `[from, to)`: each ends at a `;` at depth 0, or at the `}` closing a block statement not followed by `else`.
    fn statements(&self, from: usize, to: usize) -> Vec<(usize, usize, bool)> {
        let mut out = Vec::new();
        let mut start = from;
        let mut i = from;
        while i < to {
            match self.toks.tokens[i].kind {
                TokenKind::Punct('{' | '(' | '[') => {
                    let end = self.toks.close(i);
                    // In a block statement a `{` at its depth 0 is a body (a condition cannot hold a struct literal).
                    let block_statement =
                        matches!(self.toks.ident(start), Some("if" | "match" | "for" | "while" | "loop" | "unsafe")) || (self.toks.punct(start, '{') && i == start);
                    let continues = self.toks.ident(end + 1) == Some("else") || self.toks.punct(end + 1, '.') || self.toks.punct(end + 1, '?');
                    if self.toks.punct(i, '{') && block_statement && !continues {
                        out.push((start, end + 1, end + 1 >= to));
                        start = end + 1;
                    }
                    i = end + 1;
                    continue;
                }
                TokenKind::Punct(';') => {
                    out.push((start, i, false));
                    start = i + 1;
                }
                _ => {}
            }
            i += 1;
        }
        if start < to {
            out.push((start, to, true));
        }
        out
    }

    fn block(&mut self, from: usize, to: usize, tail: bool, conds: &[Access]) {
        let statements = self.statements(from, to);
        let count = statements.len();
        let mut conds = conds.to_vec();
        for (n, (a, b, open_end)) in statements.into_iter().enumerate() {
            self.statement(a, b, tail && open_end && n + 1 == count, &conds);
            conds.extend(self.guard(a, b));
        }
    }

    /// The reads of the conditions of an `if` statement up to its last branch that leaves: the statements after it run only when that branch is not taken.
    /// Empty for any other statement (what a `?`, a `let … else`, or a `match` leaves on is not a condition of the statements after it).
    fn guard(&self, a: usize, b: usize) -> Vec<Access> {
        let toks = self.toks;
        let (mut seen, mut guard, mut at) = (Vec::new(), Vec::new(), Some(a));
        while let Some(i) = at.filter(|&i| toks.ident(i) == Some("if")) {
            let open = self.cond_end(i + 1, b);
            seen.extend(reads(toks, i + 1, open).flat());
            let close = toks.close(open);
            // What follows `else`: another `if`, or the block of the last branch.
            at = (toks.ident(close + 1) == Some("else")).then_some(close + 2);
            if self.leaves(open) || at.is_some_and(|other| toks.punct(other, '{') && self.leaves(other)) {
                guard.clone_from(&seen);
            }
        }
        guard
    }

    /// Whether the block at `open` always leaves: its last statement is a `return`, a `continue`, or a `break`.
    fn leaves(&self, open: usize) -> bool {
        self.statements(open + 1, self.toks.close(open)).last().is_some_and(|(a, _, _)| matches!(self.toks.ident(*a), Some("return" | "continue" | "break")))
    }

    fn statement(&mut self, a: usize, b: usize, tail: bool, conds: &[Access]) {
        if a >= b {
            return;
        }
        let toks = self.toks;
        match toks.ident(a) {
            // The value of a `static` or a `const` is fixed when the program is compiled: declaring one runs nothing where it stands.
            Some("static" | "const") if !toks.punct(a + 1, '{') => {}
            Some("let") => {
                let eq = (a..b).find(|&j| toks.punct(j, '=') && !toks.punct(j + 1, '=') && !toks.punct(j.wrapping_sub(1), '='));
                let pattern_end = (a + 1..eq.unwrap_or(b)).find(|&j| toks.punct(j, ':') && !toks.punct(j + 1, ':')).or(eq).unwrap_or(b);
                let binds: Vec<String> = (a + 1..pattern_end)
                    .filter_map(|j| toks.ident(j))
                    .filter(|n| !KEYWORDS.contains(n) && n.chars().next().is_some_and(|c| c.is_lowercase() || c == '_'))
                    .map(str::to_string)
                    .collect();
                let found = eq.map(|e| reads(toks, e + 1, b)).unwrap_or_default();
                self.push(UnitKind::Bind, a, binds, found, conds);
            }
            Some("return") => self.push(UnitKind::Return, a, Vec::new(), reads(toks, a + 1, b), conds),
            Some("if") | Some("while") => self.conditional(a, b, tail, conds),
            Some("match") => self.matched(a, b, tail, conds),
            Some("for") => {
                let in_at = (a..b).find(|&j| toks.ident(j) == Some("in")).unwrap_or(a);
                let open = self.cond_end(in_at + 1, b);
                let binds = (a + 1..in_at).filter_map(|j| toks.ident(j)).filter(|n| !KEYWORDS.contains(n)).map(str::to_string).collect();
                let found = reads(toks, in_at + 1, open);
                let over = found.flat();
                self.push(UnitKind::Bind, a, binds, found, conds);
                let inner: Vec<Access> = conds.iter().cloned().chain(over).collect();
                self.block(open + 1, toks.close(open), false, &inner);
            }
            Some("loop") | Some("unsafe") if toks.punct(a + 1, '{') => self.block(a + 2, toks.close(a + 1), tail, conds),
            _ if toks.punct(a, '{') => self.block(a + 1, toks.close(a), tail, conds),
            _ => self.expression(a, b, tail, conds),
        }
    }

    fn expression(&mut self, a: usize, b: usize, tail: bool, conds: &[Access]) {
        let toks = self.toks;
        // `x = …` / `x += …`: a plain name rebinds; a field, a deref, or an index is an effect on it.
        let assign = (a..b).find(|&j| toks.punct(j, '=') && !toks.punct(j + 1, '=') && !matches!(toks.text(j.wrapping_sub(1)), "=" | "!" | "<" | ">"));
        if let Some(eq) = assign {
            let target_end = if matches!(toks.text(eq - 1), "+" | "-" | "*" | "/" | "%" | "|" | "&" | "^") { eq - 1 } else { eq };
            let mut found = reads(toks, eq + 1, b);
            if target_end == a + 1 && toks.ident(a).is_some() {
                found.uses.extend(reads(toks, a, target_end).uses);
                self.push(UnitKind::Bind, a, vec![toks.text(a).to_string()], found, conds);
            } else {
                let place = reads(toks, a, target_end).flat();
                let spelled = place.iter().map(Access::spelled).collect();
                found.uses.extend(place);
                self.push(UnitKind::Effect, a, spelled, found, conds);
            }
            return;
        }
        if tail && toks.punct(a, '(') && toks.close(a) + 1 == b {
            // A returned tuple is one output per element.
            for (x, y) in toks.split_commas(a + 1, b - 1) {
                self.push(UnitKind::Return, x, Vec::new(), reads(toks, x, y), conds);
            }
            return;
        }
        let kind = if tail { UnitKind::Return } else { UnitKind::Effect };
        self.push(kind, a, Vec::new(), reads(toks, a, b), conds);
    }

    /// `if c { … } else if d { … } else { … }` and `while c { … }`.
    fn conditional(&mut self, a: usize, b: usize, tail: bool, conds: &[Access]) {
        let toks = self.toks;
        let mut seen = conds.to_vec();
        let mut i = a;
        while i < b {
            if matches!(toks.ident(i), Some("if" | "while")) {
                let open = self.cond_end(i + 1, b);
                seen.extend(reads(toks, i + 1, open).flat());
                let close = toks.close(open);
                self.block(open + 1, close, tail && toks.ident(i) == Some("if"), &seen);
                i = close + 1;
            } else if toks.ident(i) == Some("else") && toks.punct(i + 1, '{') {
                let close = toks.close(i + 1);
                self.block(i + 2, close, tail, &seen);
                i = close + 1;
            } else {
                i += 1;
            }
        }
    }

    /// `match s { pat => expr, pat => { … } }`.
    fn matched(&mut self, a: usize, b: usize, tail: bool, conds: &[Access]) {
        let toks = self.toks;
        let open = self.cond_end(a + 1, b);
        let inner: Vec<Access> = conds.iter().cloned().chain(reads(toks, a + 1, open).flat()).collect();
        let close = toks.close(open);
        for (x, y) in toks.split_commas(open + 1, close) {
            let Some(arrow) = (x..y).find(|&j| toks.punct(j, '=') && toks.punct(j + 1, '>')) else { continue };
            let start = arrow + 2;
            if toks.punct(start, '{') && toks.close(start) + 1 >= y {
                self.block(start + 1, toks.close(start), tail, &inner);
            } else {
                self.statement(start, y, tail, &inner);
            }
        }
    }
}
