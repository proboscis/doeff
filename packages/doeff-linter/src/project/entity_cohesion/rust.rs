//! The Rust reader of the EntityCohesionIR (design_evidence's tokens — no rustc, no cargo, no macro expansion).
//!
//! Entities: the items at the top level (`fn`, `struct`, `enum`, `trait`, `type`, `const`, `static`) and the functions of `impl` blocks (owned by the impl's
//! type); inline modules (`mod tests { … }`) are not read. A function body is read statement by statement: `let` binds, `return` and the tail expression
//! return, and any other statement is an effect; `if` / `match` / `for` / `while` condition the blocks they hold. The types are read by srp_metrics, so LCOM4
//! here is the number DOEFF217 judges. Alongside, the facts `meso` reads across files: each definition's visibility, the types of inherent `impl` blocks, the
//! `use super::*;`, and the code lines (all outside inline modules).

use std::collections::{BTreeMap, BTreeSet};

use super::super::design_evidence::{tokenize_rust, TokenKind};
use super::format_captures::captured_names;
use super::ir::{Content, Declaration, Def, FunctionBody, Language, MesoFacts, ModuleIr, TraitImpl, TraitOrigin, Visibility};
use super::lines::Lines;
use super::rust_body::{body_of, signature, Toks};

const ITEM_KEYWORDS: &[&str] = &["fn", "struct", "enum", "trait", "type", "const", "static", "union"];

/// Reads one Rust module.
pub(crate) fn read(rel: &str, source: &str) -> Result<ModuleIr, String> {
    let tokens = tokenize_rust(source);
    let toks = Toks { tokens: &tokens, source };
    let lines = Lines::new(source);
    let doc = module_doc(source);
    let mut ir = ModuleIr { rel: rel.to_string(), language: Language::Rust, doc, defs: Vec::new(), types: Vec::new(), effects: Vec::new(), meso: MesoFacts::default() };
    items(&toks, &lines, 0, tokens.len(), None, &mut ir);
    let (use_super_globs, held) = outside_inline_modules(&toks, &lines);
    ir.meso.use_super_globs = use_super_globs;
    ir.meso.impl_lines = held.len();
    Ok(ir)
}

/// The code lines of a Rust source, each as the texts of its tokens: the lines `MesoFacts::impl_lines` counts.
pub fn code_lines(source: &str) -> Vec<Vec<&str>> {
    let tokens = tokenize_rust(source);
    let (_, held) = outside_inline_modules(&Toks { tokens: &tokens, source }, &Lines::new(source));
    held.into_values().map(|line| line.into_iter().map(|i| &source[tokens[i].start..tokens[i].end]).collect()).collect()
}

/// The `use super::*;` and the tokens of each line holding one, outside inline modules (`mod tests { … }`).
fn outside_inline_modules(toks: &Toks<'_>, lines: &Lines) -> (usize, BTreeMap<usize, Vec<usize>>) {
    let (mut globs, mut held) = (0, BTreeMap::<usize, Vec<usize>>::new());
    let mut i = 0;
    while i < toks.tokens.len() {
        if toks.ident(i) == Some("mod") && toks.ident(i + 1).is_some() && toks.punct(i + 2, '{') {
            i = toks.close(i + 2) + 1;
            continue;
        }
        let glob = toks.punct(i + 2, ':') && toks.punct(i + 3, ':') && toks.punct(i + 4, '*') && toks.punct(i + 5, ';');
        if toks.ident(i) == Some("use") && toks.ident(i + 1) == Some("super") && glob {
            globs += 1;
        }
        held.entry(lines.line(toks.tokens[i].start)).or_default().push(i);
        i += 1;
    }
    (globs, held)
}

/// The `//!` lines at the top of the file.
fn module_doc(source: &str) -> Option<String> {
    let block: Vec<&str> = source
        .lines()
        .map(str::trim)
        .take_while(|l| l.starts_with("//!") || l.is_empty() || l.starts_with("#!["))
        .filter_map(|l| l.strip_prefix("//!"))
        .map(str::trim)
        .collect();
    let first: Vec<&str> = block.into_iter().skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty()).collect();
    (!first.is_empty()).then(|| first.join(" "))
}

/// The `///` lines right above the item starting at `start` (attribute lines between them are skipped).
fn doc_above(source: &str, start: usize) -> Option<String> {
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let mut block: Vec<&str> = Vec::new();
    for line in source[..line_start].lines().rev().map(str::trim) {
        if let Some(doc) = line.strip_prefix("///") {
            block.push(doc.trim());
        } else if !(line.starts_with("#[") || line.ends_with(")]") || line.ends_with(']')) {
            break;
        }
    }
    block.reverse();
    let first: Vec<&str> = block.into_iter().skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty()).collect();
    (!first.is_empty()).then(|| first.join(" "))
}

/// Reads the items of `[from, to)`; `owner` is the impl's type when inside an impl block.
fn items(toks: &Toks<'_>, lines: &Lines, from: usize, to: usize, owner: Option<&str>, ir: &mut ModuleIr) {
    let mut i = from;
    let mut public_at: Option<usize> = None;
    let mut visibility = Visibility::Private;
    while i < to {
        match toks.ident(i) {
            Some("pub") => {
                public_at.get_or_insert(i);
                i += 1;
                visibility = Visibility::Pub;
                // `pub(crate)`
                if toks.punct(i, '(') {
                    visibility = restricted(toks.ident(i + 1));
                    i = toks.close(i) + 1;
                }
                continue;
            }
            Some("mod") if toks.ident(i + 1).is_some() && toks.punct(i + 2, '{') => {
                i = toks.close(i + 2) + 1;
            }
            Some("impl") => {
                let (target, open) = impl_target(toks, i);
                match open {
                    Some(open) => {
                        let path = trait_path(toks, i, open);
                        if let (Some(target), None) = (&target, &path) {
                            ir.meso.inherent_impls.insert(target.clone());
                        }
                        let (end, first) = (toks.close(open), ir.defs.len());
                        items(toks, lines, open + 1, end, target.as_deref(), ir);
                        if let Some(path) = path.filter(|p| !p.is_empty()) {
                            let implements = TraitImpl { name: path[path.len() - 1].clone(), origin: trait_origin(toks, &path) };
                            ir.defs[first..].iter_mut().for_each(|d| d.implements = Some(implements.clone()));
                        }
                        i = end + 1;
                    }
                    None => i += 1,
                }
            }
            Some(keyword) if ITEM_KEYWORDS.contains(&keyword) && toks.ident(i + 1).is_some() => {
                let start = public_at.unwrap_or(i);
                let end = item_end(toks, i, to);
                let at = ItemAt { keyword, at: i, start, end, public: public_at.is_some(), visibility };
                ir.defs.push(item(toks, lines, &at, owner));
                i = end + 1;
            }
            Some(name) if name != "macro_rules" && toks.punct(i + 1, '!') && is_open(toks, i + 2) => {
                let (end, first) = (toks.close(i + 2), ir.defs.len());
                items(toks, lines, i + 3, end, owner, ir);
                if let (None, Some(declared)) = (owner, only_type(toks, i + 3, end)) {
                    ir.defs[first..].iter_mut().filter(|def| names_its_type(def)).for_each(|method| own(method, declared));
                }
                i = end + 1;
            }
            _ => i += 1,
        }
        public_at = None;
        visibility = Visibility::Private;
    }
}

/// Whether the token `i` opens the arguments of a macro call.
fn is_open(toks: &Toks<'_>, i: usize) -> bool {
    ['{', '(', '['].into_iter().any(|open| toks.punct(i, open))
}

/// The type the macro arguments `[from, to)` declare, when they declare exactly one and no trait (whose functions may name `Self` too).
fn only_type<'a>(toks: &'a Toks<'_>, from: usize, to: usize) -> Option<&'a str> {
    let (mut found, mut i) = (None, from);
    while i < to {
        if is_open(toks, i) {
            i = toks.close(i) + 1;
            continue;
        }
        if toks.ident(i) == Some("trait") {
            return None;
        }
        if let (Some("enum" | "struct" | "union"), Some(name)) = (toks.ident(i), toks.ident(i + 1)) {
            if found.replace(name).is_some() {
                return None;
            }
        }
        i += 1;
    }
    found
}

/// Whether a definition of no type is a function whose signature says it belongs to one: it takes `self`, or writes `Self` in the type of a parameter or of its
/// answer. A `Self` in the body alone says nothing.
fn names_its_type(def: &Def) -> bool {
    let Some(body) = def.content.body().filter(|_| def.owner.is_none()) else { return false };
    let takes_self = body.params.first().is_some_and(|param| param.name == "self");
    let mut types = body.params.iter().filter_map(|param| param.annotation.as_deref()).chain(body.returns.as_deref());
    takes_self || types.any(|spelled| spelled.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|word| word == "Self"))
}

/// Makes `method` a method of the type `declared`.
fn own(method: &mut Def, declared: &str) {
    method.owner = Some(declared.to_string());
    if method.names.remove("Self") {
        method.names.insert(declared.to_string());
    }
}

/// The visibility of `pub(<word> …)` (`pub(self)` is private).
fn restricted(word: Option<&str>) -> Visibility {
    match word {
        Some("crate") => Visibility::PubCrate,
        Some("super") => Visibility::PubSuper,
        Some("in") => Visibility::PubIn,
        _ => Visibility::Private,
    }
}

/// The path of the trait the `impl` header from `at` to its `{` at `open` implements (`impl<T> serde::Serialize for T` → serde, Serialize); None for an
/// inherent impl (a `for<'a>` bound after `where` is not one).
fn trait_path(toks: &Toks<'_>, at: usize, open: usize) -> Option<Vec<String>> {
    let (mut angle, mut paren, mut path) = (0i32, 0i32, Vec::new());
    for j in at + 1..open {
        match &toks.tokens[j].kind {
            TokenKind::Punct('<') => angle += 1,
            TokenKind::Punct('>') if !toks.punct(j.saturating_sub(1), '-') => angle -= 1,
            TokenKind::Punct('(') => paren += 1,
            TokenKind::Punct(')') => paren -= 1,
            _ if angle != 0 || paren != 0 => {}
            TokenKind::Ident(word) if word == "where" => return None,
            TokenKind::Ident(word) if word == "for" => return Some(path),
            TokenKind::Ident(word) if word != "dyn" => path.push(word.clone()),
            _ => {}
        }
    }
    None
}

/// Where the trait of `path` is defined, from what the file shows: a trait it defines, its `mod` items, and its `use` statements. A name no `use` brings
/// is the prelude's or a glob's — the crate's when the file has a glob of `crate::`, `self::`, `super::`, or a module of the file (`use super::*;`).
fn trait_origin(toks: &Toks<'_>, path: &[String]) -> TraitOrigin {
    let declares = |keyword: &str, name: &str| (0..toks.tokens.len()).any(|i| toks.ident(i) == Some(keyword) && toks.ident(i + 1) == Some(name));
    let local = |root: &str| matches!(root, "crate" | "self" | "super") || declares("mod", root);
    let root = path[0].as_str();
    let (mut imported, mut local_glob) = (None, false);
    let mut i = 0;
    while i < toks.tokens.len() {
        if toks.ident(i) != Some("use") {
            i += 1;
            continue;
        }
        let from = (i + 1..toks.tokens.len()).find(|&j| toks.ident(j).is_some()).unwrap_or(i);
        let end = (i..toks.tokens.len()).find(|&j| toks.punct(j, ';')).unwrap_or(toks.tokens.len());
        let use_root = toks.ident(from).unwrap_or("");
        local_glob |= local(use_root) && (from..end).any(|j| toks.punct(j, '*'));
        if imported.is_none() && (from + 1..end).any(|j| toks.ident(j) == Some(root)) {
            imported = Some(use_root);
        }
        i = end;
    }
    let ours = match imported {
        Some(use_root) => local(use_root),
        None => local(root) || (path.len() == 1 && (declares("trait", root) || local_glob)),
    };
    if ours {
        TraitOrigin::ThisCrate
    } else {
        TraitOrigin::Foreign
    }
}

/// The type an `impl … {` block is for (`impl<T> Trait for Type<T>` → Type) and the index of its `{`. The type ends where `where` begins: a path in a bound (`where S::Future: Send`) is not the type.
fn impl_target(toks: &Toks<'_>, at: usize) -> (Option<String>, Option<usize>) {
    let mut j = at + 1;
    let (mut angle, mut target, mut in_where) = (0i32, None::<String>, false);
    while j < toks.tokens.len() && !(angle == 0 && toks.punct(j, '{')) && !toks.punct(j, ';') {
        match &toks.tokens[j].kind {
            TokenKind::Punct('<') => angle += 1,
            TokenKind::Punct('>') if !toks.punct(j.saturating_sub(1), '-') => angle -= 1,
            TokenKind::Ident(name) if angle == 0 && name == "where" => in_where = true,
            _ if in_where => {}
            TokenKind::Ident(name) if angle == 0 && name == "for" => target = None,
            TokenKind::Ident(name) if angle == 0 && name != "dyn" && target.is_none() => target = Some(name.clone()),
            TokenKind::Punct(':') if angle == 0 && toks.punct(j + 1, ':') => target = None,
            _ => {}
        }
        j += 1;
    }
    (target, toks.punct(j, '{').then_some(j))
}

/// The last token of the item starting at `at` (its `;` at depth 0, or the `}` closing its body).
fn item_end(toks: &Toks<'_>, at: usize, to: usize) -> usize {
    let mut j = at;
    let mut depth = 0i32;
    while j < to {
        match &toks.tokens[j].kind {
            TokenKind::Punct('(' | '[') => depth += 1,
            TokenKind::Punct(')' | ']') => depth -= 1,
            TokenKind::Punct('<') if depth == 0 => {}
            TokenKind::Punct(';') if depth == 0 => return j,
            TokenKind::Punct('{') if depth == 0 => {
                let end = toks.close(j);
                // `const X: T = S { … };` continues after the literal.
                if toks.punct(end + 1, ';') {
                    return end + 1;
                }
                return end;
            }
            _ => {}
        }
        j += 1;
    }
    to.saturating_sub(1)
}

/// Whether the tokens `[from, end]` of a constant write a function or a closure (every `|` is read as a closure's).
fn writes_function(toks: &Toks<'_>, from: usize, end: usize) -> bool {
    (from..=end).any(|j| toks.ident(j) == Some("fn") || toks.punct(j, '|'))
}

/// Where an item is: its keyword's token, its first token (`pub` included), its last token, and whether it is public.
struct ItemAt<'a> {
    keyword: &'a str,
    at: usize,
    start: usize,
    end: usize,
    public: bool,
    visibility: Visibility,
}

fn item(toks: &Toks<'_>, lines: &Lines, place: &ItemAt<'_>, owner: Option<&str>) -> Def {
    let ItemAt { keyword, at, start, end, public, visibility } = *place;
    let name = toks.text(at + 1).to_string();
    let mut names = BTreeSet::new();
    let mut members = BTreeSet::new();
    for j in at + 2..=end.min(toks.tokens.len().saturating_sub(1)) {
        if let Some(ident) = toks.ident(j) {
            names.insert(if ident == "Self" { owner.unwrap_or("Self").to_string() } else { ident.to_string() });
            if toks.punct(j.wrapping_sub(1), '.') {
                members.insert(ident.to_string());
            }
            // `format!("{LIMIT}")` reads the constant through its string.
            names.extend(captured_names(toks, j).into_iter().map(str::to_string));
        }
    }
    let content = match keyword {
        "fn" => {
            let (params, returns, open) = signature(toks, at + 2, end);
            Content::Function(match open {
                Some(open) => body_of(toks, lines, params, returns, open),
                None => FunctionBody { params, returns, ..FunctionBody::default() },
            })
        }
        "struct" | "enum" | "type" | "union" => Content::Type(Declaration { names: names.clone(), acts: false }),
        "trait" => Content::Type(Declaration { names: names.clone(), acts: true }),
        _ => Content::Value(Declaration { names: names.clone(), acts: writes_function(toks, at + 2, end) }),
    };
    let start_byte = toks.tokens[start].start;
    Def {
        name,
        content,
        line: lines.line(start_byte),
        private: !public,
        visibility,
        doc: doc_above(toks.source, start_byte),
        names,
        members,
        owner: owner.map(str::to_string),
        implements: None,
        text: toks.source.get(start_byte..toks.tokens[end.min(toks.tokens.len() - 1)].end).unwrap_or("").to_string(),
    }
}
