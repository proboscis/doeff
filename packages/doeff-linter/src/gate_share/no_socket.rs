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
    pub(super) fn call(&self, _asked: &[u8]) -> Result<Vec<u8>, Unanswered> {
        match *self {}
    }
}

/// Why a call has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unanswered {
    /// Nobody listens at the name any more.
    Released,
    /// The call failed otherwise.
    Failed,
}

/// The holder of a name, of which there is none here.
pub(super) enum Listener {}

impl Listener {
    /// The next caller of a holder that cannot be.
    pub(super) fn next_caller(&self) -> Option<Caller> {
        match *self {}
    }
}

/// A caller of a holder, of which there is none here.
pub(super) enum Caller {}

impl Caller {
    /// The question of a caller that cannot be.
    pub(super) fn asked(&mut self) -> Option<Vec<u8>> {
        match *self {}
    }

    /// The reply to a caller that cannot be.
    pub(super) fn reply(self, _reply: &[u8]) -> Option<()> {
        match self {}
    }
}
