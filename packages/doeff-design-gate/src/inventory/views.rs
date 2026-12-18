//! The views of RisingWave, read from `deploy/risingwave/schema/*.sql` with the `sqlparser` tokenizer.

use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::tokenizer::{Token, Tokenizer};

use super::wire::View;

/// The dir of the SQL files that define views.
const VIEW_DIR: &str = "deploy/risingwave/schema/";

/// The views of the SQL files of the schema dir among `files`, with the file text given by `read`. They come in the order of path. Within a file they come in the order of appearance.
/// A file the tokenizer cannot read is left out and named on stderr.
pub(super) fn views_in(files: &[String], read: &impl Fn(&str) -> Result<String, String>) -> Result<Vec<View>, String> {
    let mut found = Vec::new();
    for rel in files.iter().filter(|rel| rel.starts_with(VIEW_DIR) && rel.ends_with(".sql")) {
        match views_of(rel, &read(rel)?) {
            Ok(views) => found.extend(views),
            Err(reason) => eprintln!("doeff-design-gate inventory: left out a SQL file the tokenizer cannot read — {}: {}", rel, reason),
        }
    }
    Ok(found)
}

/// The views of one SQL file in the order they appear: `CREATE [MATERIALIZED] VIEW [IF NOT EXISTS] <name>` in any case. A comment or a string is not read as code.
fn views_of(path: &str, text: &str) -> Result<Vec<View>, String> {
    let tokens = Tokenizer::new(&PostgreSqlDialect {}, text).tokenize().map_err(|error| error.to_string())?;
    let code: Vec<&Token> = tokens.iter().filter(|token| !matches!(token, Token::Whitespace(_))).collect();
    let views = (0..code.len()).filter_map(|at| view_at(&code[at..])).map(|name| View { name, path: path.to_string() });
    Ok(views.collect())
}

/// Whether the token is the unquoted word `keyword` in any case.
fn is_word(token: Option<&&Token>, keyword: &str) -> bool {
    matches!(token, Some(Token::Word(word)) if word.quote_style.is_none() && word.value.eq_ignore_ascii_case(keyword))
}

/// The name of the view a `CREATE [MATERIALIZED] VIEW [IF NOT EXISTS] <name>` at the head of `tokens` defines (None if the head is anything else).
fn view_at(tokens: &[&Token]) -> Option<String> {
    let mut at = 0;
    if !is_word(tokens.get(at), "CREATE") {
        return None;
    }
    at += 1;
    if is_word(tokens.get(at), "MATERIALIZED") {
        at += 1;
    }
    if !is_word(tokens.get(at), "VIEW") {
        return None;
    }
    at += 1;
    if is_word(tokens.get(at), "IF") && is_word(tokens.get(at + 1), "NOT") && is_word(tokens.get(at + 2), "EXISTS") {
        at += 3;
    }
    name_at(&tokens[at.min(tokens.len())..])
}

/// The dotted name at the head of `tokens` (None if it does not start with a word).
fn name_at(tokens: &[&Token]) -> Option<String> {
    let Some(Token::Word(first)) = tokens.first() else { return None };
    let mut name = first.value.clone();
    let mut rest = &tokens[1..];
    while let [Token::Period, Token::Word(part), after @ ..] = rest {
        name = format!("{}.{}", name, part.value);
        rest = after;
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(sql: &str) -> Vec<String> {
        views_of("d/a.sql", sql).unwrap().into_iter().map(|view| view.name).collect()
    }

    #[test]
    fn views_are_read_in_any_case_outside_comments_and_tables_are_not_views() {
        let sql = "-- CREATE VIEW commented AS SELECT 1;\nCREATE TABLE IF NOT EXISTS t (a int);\ncreate materialized view if not exists mv_roster AS SELECT 1;\n/* CREATE VIEW in_block */\nCREATE VIEW v_plain AS SELECT 1;\nCREATE VIEW \"quoted\" AS SELECT 1;\nCREATE VIEW s.dotted AS SELECT 1;\n";
        assert_eq!(names(sql), vec!["mv_roster", "v_plain", "quoted", "s.dotted"]);
    }

    #[test]
    fn a_dash_dash_inside_a_string_or_a_dollar_quote_hides_nothing_and_a_view_inside_one_is_not_a_view() {
        let sql = "SELECT '-- not a comment'; CREATE VIEW real_one AS SELECT 1;\nSELECT 'CREATE VIEW in_string AS SELECT 1';\nCREATE FUNCTION f() AS $$ -- CREATE VIEW in_body\n CREATE VIEW in_dollar $$;\n";
        assert_eq!(names(sql), vec!["real_one"]);
    }

    #[test]
    fn a_text_the_tokenizer_cannot_read_is_an_error() {
        assert!(views_of("d/a.sql", "SELECT 'unterminated").is_err());
    }

    #[test]
    fn only_sql_files_of_the_schema_dir_are_read_in_path_order() {
        let read = |rel: &str| Ok(format!("CREATE VIEW v_of_{} AS SELECT 1;", rel.len()));
        let files: Vec<String> = ["deploy/other/x.sql", "deploy/risingwave/schema/10.sql", "deploy/risingwave/schema/notes.md", "deploy/risingwave/schema/30.sql"].map(String::from).to_vec();
        let found = views_in(&files, &read).unwrap();
        assert_eq!(found.iter().map(|view| view.path.as_str()).collect::<Vec<_>>(), vec!["deploy/risingwave/schema/10.sql", "deploy/risingwave/schema/30.sql"]);
    }
}
