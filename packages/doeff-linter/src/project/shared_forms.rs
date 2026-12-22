//! One parse of a source, shared by the readers that follow each other on it.
//!
//! Judging one file reads its Hy several times for different facts (the import bindings, the tags, the call heads, the bare calls, the definitions): each reader parsed the same text again. While a
//! `Session` is open on the thread (a gate judging its files) the last few sources parsed are kept, found by comparing their text, so the readers of one file share one parse. Outside a session every call parses.

use std::cell::RefCell;
use std::sync::Arc;

use doeff_indexer::hy_index::reader::{Form, Reader};

/// How many sources are kept (the file being judged and the few modules read between its readers).
const KEPT: usize = 4;

/// The top-level forms of a source with the number of places the reader could not close (a parenthesis or a string).
pub type Parsed = (Arc<Vec<Form>>, usize);

thread_local! {
    /// The sources parsed last on this thread, each with its parse; None outside a session.
    static RECENT: RefCell<Option<Vec<(String, Parsed)>>> = const { RefCell::new(None) };
}

/// Keeps the parses of a thread shared from its start until it is dropped.
pub struct Session(());

impl Session {
    /// Opens a session on the calling thread.
    pub fn begin() -> Session {
        RECENT.with(|recent| *recent.borrow_mut() = Some(Vec::new()));
        Session(())
    }
}

impl Drop for Session {
    /// Closes the session and lets go of the parses it kept.
    fn drop(&mut self) {
        RECENT.with(|recent| *recent.borrow_mut() = None);
    }
}

/// The top-level forms of `source` with the number of places the reader could not close: the parse kept for the same text in the open session, else parsed now (and kept when a session is open).
pub fn read(source: &str) -> Parsed {
    let kept = RECENT.with(|recent| recent.borrow().as_ref().map(|list| list.iter().find(|(text, _)| text == source).map(|(_, parsed)| parsed.clone())));
    match kept {
        Some(Some(parsed)) => parsed,
        Some(None) => {
            let parsed = parse(source);
            RECENT.with(|recent| {
                if let Some(list) = recent.borrow_mut().as_mut() {
                    if list.len() >= KEPT {
                        list.remove(0);
                    }
                    list.push((source.to_string(), parsed.clone()));
                }
            });
            parsed
        }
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

    #[test]
    fn a_session_shares_the_parse_of_one_text_and_ends_with_its_drop() {
        let text = "(defk shared-one [] 1)\n";
        let outside = (read(text).0, read(text).0);
        assert!(!Arc::ptr_eq(&outside.0, &outside.1));
        {
            let _session = Session::begin();
            let (first, second) = (read(text).0, read(text).0);
            assert!(Arc::ptr_eq(&first, &second));
            assert!(!Arc::ptr_eq(&first, &read("(defk other [] 2)\n").0));
        }
        assert!(!Arc::ptr_eq(&read(text).0, &read(text).0));
    }
}
