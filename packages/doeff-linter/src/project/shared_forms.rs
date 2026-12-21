//! One parse of a source, shared by the readers that follow each other on it.
//!
//! Judging one file reads its Hy several times for different facts (the import bindings, the tags, the call heads, the bare calls, the definitions): each reader parsed the same text again. When the process
//! judges many files in a row (`batch_memo`) the last few sources parsed are kept, found by comparing their text (never by address), so the readers of one file share one parse. With the memo off
//! every call parses, as before.

use std::cell::RefCell;
use std::ops::Deref;
use std::sync::Arc;

use doeff_indexer::hy_index::reader::{Form, Reader};

use super::batch_memo;

/// How many sources are kept (the file being judged and the few modules read between its readers).
const KEPT: usize = 4;

thread_local! {
    static RECENT: RefCell<Vec<(String, Forms)>> = const { RefCell::new(Vec::new()) };
}

/// The top-level forms of one source (shared; read like a `Vec<Form>`), and how many places the reader could not close (a parenthesis or a string).
#[derive(Debug, Clone)]
pub struct Forms(Arc<Vec<Form>>, usize);

impl Forms {
    /// The number of places where a parenthesis or a string was not closed.
    pub fn issues(&self) -> usize {
        self.1
    }
}

impl Deref for Forms {
    type Target = Vec<Form>;

    fn deref(&self) -> &Vec<Form> {
        &self.0
    }
}

impl<'a> IntoIterator for &'a Forms {
    type Item = &'a Form;
    type IntoIter = std::slice::Iter<'a, Form>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

/// Parses `source` (what every reader did on its own before).
fn parse(source: &str) -> Forms {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    Forms(Arc::new(forms), reader.issues.len())
}

/// The top-level forms of `source` — parsed now, or the parse a reader of the same text made a moment ago.
pub fn read(source: &str) -> Forms {
    if !batch_memo::is_on() {
        return parse(source);
    }
    if let Some(kept) = RECENT.with(|recent| recent.borrow().iter().find(|(text, _)| text == source).map(|(_, forms)| forms.clone())) {
        return kept;
    }
    let forms = parse(source);
    RECENT.with(|recent| {
        let mut recent = recent.borrow_mut();
        if recent.len() >= KEPT {
            recent.remove(0);
        }
        recent.push((source.to_string(), forms.clone()));
    });
    forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_forms_are_the_same_with_the_memo_off() {
        let forms = read("(defk a [] 1)\n(defk b [] 2)\n");
        assert_eq!(forms.len(), 2);
        assert_eq!((&forms).into_iter().count(), 2);
    }
}
