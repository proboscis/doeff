//! The stand-in for `abstract_socket` where there is no abstract socket namespace: no process can meet another, so every run is alone.

/// A name two processes may meet at, of which there is none here.
pub(super) enum SocketName {}

impl SocketName {
    /// None: there is no namespace to have a name in.
    pub(super) fn of(_name: &str) -> Option<Self> {
        None
    }

    /// The holder of a name that cannot be.
    pub(super) fn hold(&self) -> Option<Listener> {
        match *self {}
    }

    /// The answer of the holder of a name that cannot be.
    pub(super) fn call(&self, _asked: &[u8]) -> Option<Vec<u8>> {
        match *self {}
    }
}

/// The holder of a name, of which there is none here.
pub(super) enum Listener {}

impl Listener {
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
