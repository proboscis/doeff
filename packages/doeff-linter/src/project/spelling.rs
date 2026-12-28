//! A tool that finds a name's spelling in a file's text: a one-file run selects only the files that spell a name, without parsing all the Hy in the repo.
//!
//! The repo facts that a one-file check looks up (the Program a caller passes as an argument, the declaration of a failure type) have fixed names to look up. A file that holds such a fact always includes the spelling of the name's last segment in
//! its text: a symbol is resolved to its module by `Scope::qualify` (the resolution lives in one place, `smells::Scope::qualify`), the last segment of the resolved name is the mangle of the symbol's last segment,
//! and neither import bindings, aliases, nor module segments affect the last segment. Mangle turns `-` into `_` (it leaves the run of leading `_` and the one character after it alone), so a `_` in a name can also be
//! spelled `-`, and it escapes the characters an identifier cannot hold (`ok?` is `hyx_okXquestion_markX`), so an escaped name is spelled either unescaped or as the escaped name itself (`spelled_forms`).
//! Escaped names used to match every file: a change to one predicate that calls its own argument made the gate parse all 9,920 Hy files of agora-controllers, which defines 2,268 names with a `?`.

use regex::Regex;

use super::names::{is_identifier, unescaped};

/// How to look for the spelling of one name.
pub struct Spelling {
    /// A regex made of the name's spellings plus the trailing delimiter. None = no mangled name (not an identifier), treated as matching every file.
    pattern: Option<Regex>,
    /// The spellings with `-` folded to `_` (`spelled_forms`). Used by the memo lookup (`blob_spell`) and the base's index (`spell_index`).
    folded: Vec<String>,
}

impl Spelling {
    /// The spelling of a mangled name (the last segment, without module segments).
    pub fn of(name: &str) -> Spelling {
        let folded = spelled_forms(name);
        let any_form = folded.iter().map(|form| spelling_pattern(form)).collect::<Vec<_>>().join("|");
        let pattern = if folded.is_empty() { None } else { Regex::new(&format!("(?:{any_form}){SYMBOL_END}")).ok() };
        Spelling { pattern, folded }
    }

    /// The spellings of the name with `-` folded to `_` (None for no mangled name, which matches every file).
    pub fn folded_forms(&self) -> Option<&[String]> {
        self.pattern.as_ref().map(|_| self.folded.as_slice())
    }

    /// Whether the source has a place that spells the name as the last segment of a symbol. A regex that starts with the spelling has a fixed first character and searches fast (putting the preceding delimiter
    /// into the regex would leave the start undetermined), so find the matches first and then check the preceding delimiter per match. A match includes the trailing delimiter character, but the spelling
    /// contains no delimiter character, so a match discarded because its preceding delimiter did not fit never eats the start of the next match.
    pub fn in_source(&self, source: &str) -> bool {
        let Some(pattern) = &self.pattern else { return true };
        pattern.find_iter(source).any(|found| starts_a_segment(source, found.start()))
    }
}

/// What follows the last segment of a symbol. A symbol ends at whitespace or `( ) [ ] { } " ;` (the reader's `is_delimiter`).
/// In the middle of a longer symbol (`rows-by-text` in `rows-by-text-all`) or in a module path segment (`entry` in `controllers.entry.system`), the spelling of the name is not the last segment either.
/// Whitespace is the ASCII kind (the reader's `is_ascii_whitespace` plus vertical tab). Nothing is missed; an extra match only increases the files to parse and does not change the answer.
const SYMBOL_END: &str = r#"(?:[ \t\n\x0B\x0C\r()\[\]{}";]|$)"#;

/// Whether `at` (the start of the name's spelling) is the start of a symbol, or right after a `.`, i.e. before the last segment.
fn starts_a_segment(source: &str, at: usize) -> bool {
    match at.checked_sub(1).map(|before| source.as_bytes()[before]) {
        None => true,
        Some(byte) => byte.is_ascii_whitespace() || matches!(byte, 0x0B | b'.' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b';'),
    }
}

/// Every way a source spells the mangled name `name`, with `-` folded to `_` (empty when `name` is no mangled name). An escaped name is spelled as itself or as the text it was escaped from.
pub(super) fn spelled_forms(name: &str) -> Vec<String> {
    if !is_identifier(name) {
        return Vec::new();
    }
    std::iter::once(name.to_string()).chain(unescaped(name).map(|text| text.replace('-', "_"))).collect()
}

/// A regex matching every spelling that folds to `form`: each `_` may be a `-` (a leading one too, which mangle never makes from a `-` but which only adds matches).
fn spelling_pattern(form: &str) -> String {
    form.chars().map(|c| if c == '_' { "[-_]".to_string() } else { regex::escape(&c.to_string()) }).collect()
}

#[cfg(test)]
mod tests {
    use super::super::names::hy_mangle;
    use super::*;

    /// The name-spelling regex picks up every spelling (mixes of `-` and `_`) that mangles to the name.
    #[test]
    fn the_spelling_pattern_matches_every_spelling_that_mangles_to_the_name() {
        for name in ["rows_by_text", "a", "a_b", "a__b", "_private_fn", "__dunder__", "x_1_y", "é_è", "ab_"] {
            let pattern = Regex::new(&format!("^{}$", spelling_pattern(name))).unwrap();
            let underscores: Vec<usize> = name.char_indices().filter(|(_, c)| *c == '_').map(|(at, _)| at).collect();
            for mask in 0..(1u32 << underscores.len()) {
                let mut spelling = name.to_string();
                for (bit, at) in underscores.iter().enumerate() {
                    if mask >> bit & 1 == 1 {
                        spelling.replace_range(*at..*at + 1, "-");
                    }
                }
                if hy_mangle(&spelling) == name {
                    assert!(pattern.is_match(&spelling), "does not pick up {spelling}, which mangles to {name}");
                }
            }
        }
    }

    /// An escaped name is found under every text that mangles to it, the escaped name itself included, and only there.
    #[test]
    fn an_escaped_name_is_found_under_the_text_it_was_escaped_from() {
        for text in ["is-ok?", "is_ok?", "_kept?", "ok?", "a->b", "-dash?", "+", "Xs?", "x、y", "<=>", "a/b", "rows*"] {
            let spelling = Spelling::of(&hy_mangle(text));
            for hit in [format!("({text} x)"), format!("(app.hof.{text})"), hy_mangle(text)] {
                assert!(spelling.in_source(&hit), "{hit:?} spells {text:?}");
            }
            for miss in [format!("({text}x 1)"), format!("(x{text} 1)"), "nothing here".to_string()] {
                assert!(!spelling.in_source(&miss), "{miss:?} does not spell {text:?}");
            }
        }
        // A name written escaped in the source is its own mangle, so it has only that spelling.
        assert_eq!(spelled_forms("hyx_a"), vec!["hyx_a"]);
        assert_eq!(spelled_forms("hyx_is_okXquestion_markX"), vec!["hyx_is_okXquestion_markX", "is_ok?"]);
    }

    /// Picks up only places spelled as the last segment of a symbol: it picks up a symbol's start, right after `.`, and next to various brackets and quotes, but not the middle of a longer symbol or a module path segment.
    #[test]
    fn only_the_last_segment_of_a_symbol_counts() {
        let spelling = Spelling::of("rows_by_text");
        for hit in [
            "(rows-by-text x)",
            "(rows_by_text)",
            "(app.hof.rows-by-text x)",
            "[rows-by-text]",
            "{:f rows_by_text}",
            "rows-by-text",
            "  (  rows-by-text x)",
            "\"rows_by_text\"",
            ";rows-by-text\n",
            "(a)\n(rows-by-text\n x)",
            "xrows-by-text rows-by-text ",
        ] {
            assert!(spelling.in_source(hit), "{hit:?}");
        }
        for miss in ["(rows-by-text-all x)", "(all-rows-by-text x)", "(import controllers.rows-by-text.system)", "(rowsXby-text x)", "(x.rows-by-textx)", "xrows-by-text "] {
            assert!(!spelling.in_source(miss), "{miss:?}");
        }
        // What is no mangled name matches every file.
        assert!(Spelling::of("check?").in_source("nothing here"));
    }
}
