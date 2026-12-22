//! The one place a Hy source is parsed into its top-level forms, with the number of places the reader could not close.

use doeff_indexer::hy_index::reader::{Form, Reader};

/// The top-level forms of a source with the number of places the reader could not close (a parenthesis or a string).
pub type Parsed = (Vec<Form>, usize);

/// The top-level forms of `source` with the number of places the reader could not close.
pub fn read(source: &str) -> Parsed {
    let mut reader = Reader::new(source, 0, source.len());
    let forms = reader.read_all();
    (forms, reader.issues.len())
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
