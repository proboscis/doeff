//! The answer of `source_forms::read` in the shape most rules ask for: the forms of a Hy source with the number of places the reader could not close.

use std::sync::Arc;

use doeff_indexer::hy_index::reader::Form;
use doeff_indexer::hy_index::source_forms;

/// The top-level forms of a source with the number of places the reader could not close (a parenthesis or a string).
pub type Parsed = (Arc<Vec<Form>>, usize);

/// The top-level forms of `source` with the number of places the reader could not close.
pub fn read(source: &str) -> Parsed {
    let read = source_forms::read(source);
    (read.forms, read.issues.len())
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
