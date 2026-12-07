//! The names a Rust format macro reads through its inline captures (`format!("{name}")` reads `name`, `println!("{x:?}")` reads `x`).
//!
//! The captures live inside a string literal, so the token reader of `rust_body` (identifiers only) cannot see them: a local or a module constant used only
//! that way looked unread, and the module graph cut it into an island. Only the format string of a known format macro is read — a plain literal such as
//! `"/users/{id}"` is data, not a capture; `{0}`, `{}` and the escapes `{{` / `}}` capture nothing.

use super::super::design_evidence::TokenKind;
use super::rust_body::Toks;

/// Where the format string stands among the arguments of a format macro.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatArg {
    /// The argument at this index (`write!(out, "…")` → 1).
    At(usize),
    /// The first argument that is one string literal (`info!(target: "t", "…")`: the key-value arguments before it are skipped).
    FirstLiteral,
}

/// The format macros and where each holds its format string.
const FORMAT_MACROS: &[(&str, FormatArg)] = &[
    ("format", FormatArg::At(0)),
    ("format_args", FormatArg::At(0)),
    ("print", FormatArg::At(0)),
    ("println", FormatArg::At(0)),
    ("eprint", FormatArg::At(0)),
    ("eprintln", FormatArg::At(0)),
    ("panic", FormatArg::At(0)),
    ("todo", FormatArg::At(0)),
    ("unimplemented", FormatArg::At(0)),
    ("unreachable", FormatArg::At(0)),
    ("write", FormatArg::At(1)),
    ("writeln", FormatArg::At(1)),
    ("assert", FormatArg::At(1)),
    ("debug_assert", FormatArg::At(1)),
    ("assert_eq", FormatArg::At(2)),
    ("assert_ne", FormatArg::At(2)),
    ("debug_assert_eq", FormatArg::At(2)),
    ("debug_assert_ne", FormatArg::At(2)),
    ("anyhow", FormatArg::At(0)),
    ("bail", FormatArg::At(0)),
    ("ensure", FormatArg::At(1)),
    ("error", FormatArg::FirstLiteral),
    ("warn", FormatArg::FirstLiteral),
    ("info", FormatArg::FirstLiteral),
    ("debug", FormatArg::FirstLiteral),
    ("trace", FormatArg::FirstLiteral),
];

/// The names the format macro whose name is the token at `at` captures inline (empty when the token is not a format macro call).
pub(super) fn captured_names<'a>(toks: &'a Toks<'_>, at: usize) -> Vec<&'a str> {
    let Some(name) = toks.ident(at) else { return Vec::new() };
    let Some(&(_, place)) = FORMAT_MACROS.iter().find(|(macro_name, _)| *macro_name == name) else { return Vec::new() };
    if !toks.punct(at + 1, '!') || !matches!(toks.tokens.get(at + 2).map(|t| &t.kind), Some(TokenKind::Punct('(' | '[' | '{'))) {
        return Vec::new();
    }
    let args = top_level_args(toks, at + 2, toks.close(at + 2));
    let Some(index) = format_string_index(toks, &args, place) else { return Vec::new() };
    inline_captures(toks.text(args[index].0))
}

/// The ranges of the arguments between the brackets `open` and `close`, split at the commas outside any nested bracket.
fn top_level_args(toks: &Toks<'_>, open: usize, close: usize) -> Vec<(usize, usize)> {
    let (mut args, mut start, mut depth) = (Vec::new(), open + 1, 0i32);
    for i in open + 1..close {
        match toks.tokens[i].kind {
            TokenKind::Punct('{' | '(' | '[') => depth += 1,
            TokenKind::Punct('}' | ')' | ']') => depth -= 1,
            TokenKind::Punct(',') if depth == 0 => {
                args.push((start, i));
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < close {
        args.push((start, close));
    }
    args
}

/// The index, among `args`, of the argument that is the format string (a single string literal token), if the macro has one.
fn format_string_index(toks: &Toks<'_>, args: &[(usize, usize)], place: FormatArg) -> Option<usize> {
    let is_string = |&(a, b): &(usize, usize)| b == a + 1 && matches!(toks.tokens[a].kind, TokenKind::Literal) && is_string_literal(toks.text(a));
    match place {
        FormatArg::At(index) => args.get(index).filter(|arg| is_string(*arg)).map(|_| index),
        FormatArg::FirstLiteral => args.iter().position(is_string),
    }
}

/// Whether the source spelling of a literal token is a string (`"…"` or `r#"…"#`), not a character or a lifetime.
fn is_string_literal(spelled: &str) -> bool {
    spelled.starts_with('"') || (spelled.starts_with('r') && spelled.trim_start_matches('r').trim_start_matches('#').starts_with('"'))
}

/// The text between the quotes of a string literal's spelling (`"a{x}"` and `r#"a{x}"#` → `a{x}`).
fn literal_body(spelled: &str) -> &str {
    let raw = spelled.starts_with('r');
    let hashes = if raw { spelled[1..].len() - spelled[1..].trim_start_matches('#').len() } else { 0 };
    let inner = &spelled[usize::from(raw) + hashes..];
    let inner = inner.strip_prefix('"').unwrap_or(inner);
    let tail = 1 + hashes;
    inner.get(..inner.len().saturating_sub(tail)).unwrap_or("")
}

/// The identifiers a format string captures: `{name}`, `{name:?}`, and the width or precision names of a spec (`{:width$}`, `{:.prec$}`).
///
/// `spelled` is the literal as written in the source. `{{` and `}}` are escapes; `{0}`, `{}` and `{:?}` capture nothing.
pub(super) fn inline_captures(spelled: &str) -> Vec<&str> {
    let body = literal_body(spelled);
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('{') {
        rest = &rest[open + 1..];
        if let Some(escaped) = rest.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let Some(close) = rest.find('}') else { break };
        let (argument, spec) = rest[..close].split_once(':').unwrap_or((rest[..close].trim(), ""));
        out.extend(Some(argument.trim()).filter(|name| is_identifier(name)));
        out.extend(spec.split('$').rev().skip(1).filter_map(|before| trailing_identifier(before)));
        rest = &rest[close + 1..];
    }
    out
}

/// The identifier ending `before` (`.prec` of `.prec$` → `prec`), if it is one.
fn trailing_identifier(before: &str) -> Option<&str> {
    let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + before[i..].chars().next().map_or(1, char::len_utf8));
    Some(&before[start..]).filter(|name| is_identifier(name))
}

/// Whether the text is an identifier (a letter or `_` first, then letters, digits, `_`) — a number like `0` is a position, not a name.
fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plain_and_specced_names() {
        assert_eq!(inline_captures(r#""hi {name} and {other:?} {third:>8.2}""#), vec!["name", "other", "third"]);
    }

    #[test]
    fn reads_the_width_and_precision_names_of_a_spec() {
        assert_eq!(inline_captures(r#""{value:width$} {value:.prec$} {:>w$}""#), vec!["value", "width", "value", "prec", "w"]);
    }

    #[test]
    fn skips_escapes_positions_and_empty_placeholders() {
        assert!(inline_captures(r#""{{name}} {0} {} {:?} {1:>5} {{{{x}}}}""#).is_empty());
        assert_eq!(inline_captures(r#""{{{name}}}""#), vec!["name"]);
    }

    #[test]
    fn reads_raw_strings() {
        assert_eq!(inline_captures(r##"r#"{{"k": "{v}"}}"#"##), vec!["v"]);
        assert_eq!(inline_captures(r#"r"{plain}""#), vec!["plain"]);
    }

    #[test]
    fn leaves_an_unclosed_placeholder_alone() {
        assert!(inline_captures(r#""{name""#).is_empty());
    }
}
