//! `read_rows`: the rows (kind, positions, text, child count) of Hy source, and the places it gives up so that `hy.reader` reads the source instead.
//!
//! The positions are Hy's (`hy.reader.Reader.getc`): 1-based, the column counts code points from the start of the line, the end is the last character of the form.
//! tests/test_read_forms.py holds the rows to `hy.read_many` itself; these tests hold the shape of the rows and every place the reader gives up.

use doeff_hy_reader::{read_rows, Kind, Refusal};

type Shape<'a> = (Kind, (usize, usize), (usize, usize), &'a str, usize);

fn shapes(source: &str) -> Vec<Shape<'_>> {
    read_rows(source)
        .unwrap_or_else(|refusal| panic!("{source:?} was refused: {refusal:?}"))
        .into_iter()
        .map(|row| (row.kind, (row.span.start.line, row.span.start.column), (row.span.end.line, row.span.end.column), row.text, row.child_count))
        .collect()
}

fn refused(source: &str) -> Refusal {
    match read_rows(source) {
        Ok(rows) => panic!("{source:?} was read as {rows:?}"),
        Err(refusal) => refusal,
    }
}

#[test]
fn an_empty_source_has_no_rows() {
    assert_eq!(shapes(""), vec![]);
    assert_eq!(shapes("  ; only a comment\n\n"), vec![]);
}

#[test]
fn an_expression_comes_before_its_items_with_their_count() {
    assert_eq!(
        shapes("(a b)"),
        vec![
            (Kind::Expr, (1, 1), (1, 5), "", 2),
            (Kind::Identifier, (1, 2), (1, 2), "a", 0),
            (Kind::Identifier, (1, 4), (1, 4), "b", 0),
        ]
    );
}

#[test]
fn the_top_level_forms_are_rows_one_after_another() {
    assert_eq!(shapes("a (b) c"), vec![
        (Kind::Identifier, (1, 1), (1, 1), "a", 0),
        (Kind::Expr, (1, 3), (1, 5), "", 1),
        (Kind::Identifier, (1, 4), (1, 4), "b", 0),
        (Kind::Identifier, (1, 7), (1, 7), "c", 0),
    ]);
}

#[test]
fn each_sequence_has_its_own_kind() {
    let kinds: Vec<Kind> = shapes("(a) [a] {a} #(a) #{a}").into_iter().map(|row| row.0).filter(|kind| *kind != Kind::Identifier).collect();
    assert_eq!(kinds, vec![Kind::Expr, Kind::List, Kind::Dict, Kind::Tuple, Kind::Set]);
}

#[test]
fn a_form_over_lines_has_hys_line_and_column() {
    assert_eq!(
        shapes("(a\n  b)\n  c"),
        vec![
            (Kind::Expr, (1, 1), (2, 4), "", 2),
            (Kind::Identifier, (1, 2), (1, 2), "a", 0),
            (Kind::Identifier, (2, 3), (2, 3), "b", 0),
            (Kind::Identifier, (3, 3), (3, 3), "c", 0),
        ]
    );
}

#[test]
fn the_column_counts_code_points_and_a_tab_is_one() {
    assert_eq!(
        shapes("(é\tb \u{65e5}\u{672c})"),
        vec![
            (Kind::Expr, (1, 1), (1, 8), "", 3),
            (Kind::Identifier, (1, 2), (1, 2), "é", 0),
            (Kind::Identifier, (1, 4), (1, 4), "b", 0),
            (Kind::Identifier, (1, 6), (1, 7), "\u{65e5}\u{672c}", 0),
        ]
    );
}

#[test]
fn a_carriage_return_is_a_column_and_only_a_line_feed_starts_a_line() {
    assert_eq!(
        shapes("(a\r\nb)"),
        vec![(Kind::Expr, (1, 1), (2, 2), "", 2), (Kind::Identifier, (1, 2), (1, 2), "a", 0), (Kind::Identifier, (2, 1), (2, 1), "b", 0)]
    );
}

#[test]
fn a_multiline_string_ends_on_its_last_line() {
    assert_eq!(shapes("\"ab\ncd\" x"), vec![(Kind::String, (1, 1), (2, 3), "\"ab\ncd\"", 0), (Kind::Identifier, (2, 5), (2, 5), "x", 0)]);
}

#[test]
fn identifiers_numbers_and_keywords_keep_their_source_text() {
    assert_eq!(
        shapes("[a.b 1.5 -2 1e3 :kw ..]"),
        vec![
            (Kind::List, (1, 1), (1, 23), "", 6),
            (Kind::Identifier, (1, 2), (1, 4), "a.b", 0),
            (Kind::Identifier, (1, 6), (1, 8), "1.5", 0),
            (Kind::Identifier, (1, 10), (1, 11), "-2", 0),
            (Kind::Identifier, (1, 13), (1, 15), "1e3", 0),
            (Kind::Keyword, (1, 17), (1, 19), ":kw", 0),
            (Kind::Identifier, (1, 21), (1, 22), "..", 0),
        ]
    );
}

#[test]
fn every_kind_of_string_keeps_its_source_text() {
    let source = "\"p\" r\"r\\n\" b\"b\" f\"{x}\" fr\"{x}\\n\" #[[br]] #[f[{x}]f] #[x[a]x]";
    let strings: Vec<&str> = shapes(source).into_iter().map(|row| row.3).collect();
    assert_eq!(strings, vec!["\"p\"", "r\"r\\n\"", "b\"b\"", "f\"{x}\"", "fr\"{x}\\n\"", "#[[br]]", "#[f[{x}]f]", "#[x[a]x]"]);
    assert!(shapes(source).iter().all(|row| row.0 == Kind::String));
}

#[test]
fn an_f_string_with_a_string_in_its_field_ends_after_the_field() {
    assert_eq!(shapes("f\"{(.join \", \" xs)}\" y"), vec![
        (Kind::String, (1, 1), (1, 20), "f\"{(.join \", \" xs)}\"", 0),
        (Kind::Identifier, (1, 22), (1, 22), "y", 0),
    ]);
}

#[test]
fn a_prefix_mark_has_one_child_and_the_mark_as_text() {
    assert_eq!(
        shapes("'a `b ~c ~@d #* e #** f"),
        vec![
            (Kind::Prefix, (1, 1), (1, 2), "'", 1),
            (Kind::Identifier, (1, 2), (1, 2), "a", 0),
            (Kind::Prefix, (1, 4), (1, 5), "`", 1),
            (Kind::Identifier, (1, 5), (1, 5), "b", 0),
            (Kind::Prefix, (1, 7), (1, 8), "~", 1),
            (Kind::Identifier, (1, 8), (1, 8), "c", 0),
            (Kind::Prefix, (1, 10), (1, 12), "~@", 1),
            (Kind::Identifier, (1, 12), (1, 12), "d", 0),
            (Kind::Prefix, (1, 14), (1, 17), "#*", 1),
            (Kind::Identifier, (1, 17), (1, 17), "e", 0),
            (Kind::Prefix, (1, 19), (1, 23), "#**", 1),
            (Kind::Identifier, (1, 23), (1, 23), "f", 0),
        ]
    );
}

#[test]
fn a_prefix_before_a_sequence_ends_with_the_sequence() {
    assert_eq!(
        shapes("'(a b)"),
        vec![
            (Kind::Prefix, (1, 1), (1, 6), "'", 1),
            (Kind::Expr, (1, 2), (1, 6), "", 2),
            (Kind::Identifier, (1, 3), (1, 3), "a", 0),
            (Kind::Identifier, (1, 5), (1, 5), "b", 0),
        ]
    );
}

#[test]
fn an_annotation_has_the_annotation_then_the_target() {
    assert_eq!(
        shapes("#^ int x"),
        vec![
            (Kind::Annotate, (1, 1), (1, 8), "", 2),
            (Kind::Identifier, (1, 4), (1, 6), "int", 0),
            (Kind::Identifier, (1, 8), (1, 8), "x", 0),
        ]
    );
    assert_eq!(shapes("#^(list int) x").iter().map(|row| row.0).collect::<Vec<_>>(), vec![
        Kind::Annotate,
        Kind::Expr,
        Kind::Identifier,
        Kind::Identifier,
        Kind::Identifier,
    ]);
}

#[test]
fn a_discarded_form_is_not_a_row() {
    assert_eq!(
        shapes("(a #_ b c) #_ d e"),
        vec![
            (Kind::Expr, (1, 1), (1, 10), "", 2),
            (Kind::Identifier, (1, 2), (1, 2), "a", 0),
            (Kind::Identifier, (1, 9), (1, 9), "c", 0),
            (Kind::Identifier, (1, 17), (1, 17), "e", 0),
        ]
    );
    assert_eq!(shapes("#_(a b)"), vec![]);
    assert_eq!(shapes("(#_ x)"), vec![(Kind::Expr, (1, 1), (1, 6), "", 0)]);
}

#[test]
fn a_shebang_line_is_skipped_and_the_lines_still_count_it() {
    assert_eq!(shapes("#!/usr/bin/env hy\n(a)"), vec![(Kind::Expr, (2, 1), (2, 3), "", 1), (Kind::Identifier, (2, 2), (2, 2), "a", 0)]);
}

#[test]
fn a_reader_macro_is_tagged() {
    assert_eq!(refused("#tag x"), Refusal::Tagged);
    assert_eq!(refused("(a #tag (b))"), Refusal::Tagged);
    assert_eq!(refused("#_ #tag x"), Refusal::Tagged);
    assert_eq!(refused("#tag (a"), Refusal::Issues, "a broken spot is an issue even where a tag also is");
}

#[test]
fn a_source_the_reader_cannot_read_to_its_end_is_issues() {
    for source in ["(a", "a)", "(a]", "\"abc", "#[[abc", "[a (b])", "{a"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
    assert_eq!(refused("(#tag x"), Refusal::Issues);
}

#[test]
fn a_vertical_tab_is_issues_because_hy_counts_it_as_a_space() {
    assert_eq!(refused("(a\x0bb)"), Refusal::Issues);
}

#[test]
fn where_hy_ends_an_identifier_and_the_rust_reader_does_not_is_issues() {
    for source in ["a'b", "a`b", "a~b", "(f x'y)", ":k'v"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
}

#[test]
fn an_identifier_before_a_quote_is_issues_unless_the_prefix_is_a_string_prefix_hy_takes() {
    for source in ["t\"x\"", "x\"y\"", "F\"x\"", "R\"x\"", "B\"x\"", "ff\"x\"", "bf\"x\"", "1\"x\"", "rr\"x\""] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
    assert!(read_rows("f\"x\" r\"x\" b\"x\" fr\"x\" rf\"x\" br\"x\" rb\"x\" :k\"x\"").is_ok());
}

#[test]
fn a_bare_colon_is_the_empty_keyword() {
    assert_eq!(
        shapes("(: x T)"),
        vec![
            (Kind::Expr, (1, 1), (1, 7), "", 3),
            (Kind::Keyword, (1, 2), (1, 2), ":", 0),
            (Kind::Identifier, (1, 4), (1, 4), "x", 0),
            (Kind::Identifier, (1, 6), (1, 6), "T", 0),
        ]
    );
    assert_eq!(shapes(":\"s\"").iter().map(|row| row.0).collect::<Vec<_>>(), vec![Kind::Keyword, Kind::String]);
}

#[test]
fn a_keyword_hy_refuses_is_issues() {
    for source in [":a.b", ":a.", "(:a.b)"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
}

#[test]
fn an_unpack_or_annotation_hy_would_read_as_one_longer_tag_is_issues() {
    for source in ["#*x", "#**x", "#***x", "#^int x", "#_x y", "#_(a)#_b c"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
    assert!(read_rows("#* x #** y #^ int x #_ y").is_ok());
    assert!(read_rows("#*(a) #**{a 1} #_(a)").is_ok());
}

#[test]
fn a_mark_with_nothing_to_mark_is_issues() {
    for source in ["(a ')", "(a ~)", "(a #*)", "'", "(a #^ int)", "(#^)", "`;comment\n"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
}

#[test]
fn a_discard_hy_reads_through_or_refuses_is_issues() {
    for source in ["(a #_)", "#_", "#_ #_ a b", "'#_ a b", "#^ #_ a int x", "(a #_ ; comment\n)"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
}

#[test]
fn a_discarded_form_that_hy_would_refuse_while_reading_is_issues() {
    // The rows of a `#_` form are dropped, so the checks building them would do are not done: refuse what they would refuse.
    for source in ["#_ a..b", "#_ (a.b)", "#_ 1.5", "#_ \"a\\q\"", "#_ f\"x\"", "#_ b\"x\"", "#_ (a 'b'c)"] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
    assert!(read_rows("#_ (a [b] \"c\" r\"d\\q\" :k #(1 2)) x").is_ok());
}

#[test]
fn an_f_string_hy_may_end_elsewhere_is_issues() {
    for source in ["f\"{x ; c\n}\"", "f\"{(a \\\"b\\\")}\"", "f\"\\{x}\"", "f\"\\}\""] {
        assert_eq!(refused(source), Refusal::Issues, "{source:?}");
    }
    assert!(read_rows("f\"a\\\\{x}\" f\"\\n{x}\" f\"\\N{DASH}\"").is_ok());
}

#[test]
fn an_unclosed_string_prefix_with_no_quote_is_an_identifier() {
    assert_eq!(shapes("f r b"), vec![
        (Kind::Identifier, (1, 1), (1, 1), "f", 0),
        (Kind::Identifier, (1, 3), (1, 3), "r", 0),
        (Kind::Identifier, (1, 5), (1, 5), "b", 0),
    ]);
}

#[test]
fn kind_names_are_the_spelling_the_python_side_sees() {
    let names: Vec<&str> = [
        Kind::Expr,
        Kind::List,
        Kind::Dict,
        Kind::Tuple,
        Kind::Set,
        Kind::Identifier,
        Kind::Keyword,
        Kind::String,
        Kind::Prefix,
        Kind::Annotate,
    ]
    .into_iter()
    .map(Kind::name)
    .collect();
    assert_eq!(names, ["expr", "list", "dict", "tuple", "set", "identifier", "keyword", "string", "prefix", "annotate"]);
    assert_eq!(Refusal::Issues.reason(), "issues");
    assert_eq!(Refusal::Tagged.reason(), "tagged");
}
