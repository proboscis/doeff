//! One parse of a source, shared by the readers that follow each other on it.
//!
//! Judging one file reads its Hy several times for different facts (the import bindings, the tags, the call heads, the bare calls, the definitions): each reader parsed the same text again. When the process
//! judges many files in a row (`batch_memo`) the last few sources parsed are kept, found by comparing their text (never by address), so the readers of one file share one parse. With the memo off
//! every call parses, as before.

use std::cell::RefCell;
use std::sync::Arc;

use doeff_indexer::hy_index::reader::{Form, Reader};

use super::batch_memo;

/// How many sources are kept (the file being judged and the few modules read between its readers).
const KEPT: usize = 4;

/// The top-level forms of a source with the number of places the reader could not close (a parenthesis or a string).
type Parsed = (Arc<Vec<Form>>, usize);

thread_local! {
    static RECENT: RefCell<Vec<(String, Parsed)>> = const { RefCell::new(Vec::new()) };
}

/// The top-level forms of `source` with the number of places the reader could not close: parsed now, or the parse a reader of the same text made a moment ago (with the memo off, always parsed now).
pub fn read(source: &str) -> (Arc<Vec<Form>>, usize) {
    if !batch_memo::is_on() {
        return parse(source);
    }
    if let Some(kept) = RECENT.with(|recent| recent.borrow().iter().find(|(text, _)| text == source).map(|(_, parsed)| parsed.clone())) {
        return kept;
    }
    let parsed = parse(source);
    RECENT.with(|recent| {
        let mut recent = recent.borrow_mut();
        if recent.len() >= KEPT {
            recent.remove(0);
        }
        recent.push((source.to_string(), parsed.clone()));
    });
    parsed
}

/// Parses `source` (what every reader did on its own before).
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
