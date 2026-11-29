//! Keeps the lending ledger.

/// The lending of one book.
pub struct Lending {
    holder: String,
    count: u32,
    note: String,
    paused: bool,
}

impl Lending {
    /// Bumps the count of the lending.
    fn bump(&mut self) {
        self.count += 1;
    }

    /// Reads the holder of the lending.
    fn holder(&self) -> &str {
        &self.holder
    }

    /// Reads the note of the lending.
    fn note(&self) -> &str {
        &self.note
    }

    /// Copies every field of the lending.
    fn copied(&self) -> Lending {
        Lending { holder: self.holder.clone(), count: self.count, note: self.note.clone(), paused: self.paused }
    }
}

/// Reports the lending.
pub fn report(lending: &Lending, out: &mut Vec<String>, total: u32) -> u32 {
    out.push(lending.holder().to_string());
    total + 1
}
