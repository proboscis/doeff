//! The stand-in for `abstract_socket` where there is no abstract socket namespace: no name can be held, so every run is alone.

/// The holder of a name, of which there is none here.
pub(super) enum Listener {}

impl Listener {
    /// None: no name can be held.
    pub(super) fn bind(_name: &str) -> Option<Self> {
        None
    }

    /// The callers of a holder that cannot be.
    pub(super) fn waiting_callers(self) -> impl Iterator<Item = Caller> {
        std::iter::empty()
    }
}

/// A caller of a holder, of which there is none here.
pub(super) enum Caller {}

impl Caller {
    /// The answer to a caller that cannot be.
    pub(super) fn answer(self, _answer: impl FnOnce(&[u8]) -> Option<Vec<u8>>) -> Option<()> {
        match self {}
    }
}

/// None: nobody holds a name.
pub(super) fn call(_name: &str, _asked: &[u8]) -> Option<Vec<u8>> {
    None
}
