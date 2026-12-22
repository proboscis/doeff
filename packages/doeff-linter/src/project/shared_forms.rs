//! One parse of a source, shared by the readers that follow each other on it.
//!
//! Judging one file reads its Hy several times for different facts (the import bindings, the tags, the call heads, the bare calls, the definitions): each reader parsed the same text again. While a gate
//! judges its files (`BatchMemo::enter`) the last few sources parsed are kept by the memo, so the readers of one file share one parse. Outside a gate every call parses, as before.

use std::sync::Arc;

use doeff_indexer::hy_index::reader::{Form, Reader};

use super::batch_memo;

/// The top-level forms of a source with the number of places the reader could not close (a parenthesis or a string).
pub type Parsed = (Arc<Vec<Form>>, usize);

/// The top-level forms of `source` with the number of places the reader could not close: those of the gate's memo when a gate is judging on this thread, else parsed now.
pub fn read(source: &str) -> Parsed {
    match batch_memo::current() {
        Some(memo) => memo.parse_once(source, parse),
        None => parse(source),
    }
}

/// Parses `source`.
fn parse(source: &str) -> Parsed {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    (Arc::new(forms), reader.issues.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_forms_and_the_unclosed_places_are_those_of_the_text() {
        let (forms, issues) = read("(defk a [] 1)\n(defk b [] 2)\n");
        assert_eq!((forms.len(), issues), (2, 0));
        let (_, unclosed) = read("(defk a [] (1)\n");
        assert!(unclosed > 0);
    }
}
