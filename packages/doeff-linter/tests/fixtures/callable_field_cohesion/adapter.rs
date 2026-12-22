//! A write made of three closures, adapted to the `Write` trait: each method of the trait calls one closure field.

use std::marker::PhantomData;

/// The kinds of write a store takes.
pub trait Write<C> {
    /// What the write answers.
    type Done;
    /// The label of the write.
    fn kind(&self) -> &'static str;
    /// Names what the write holds.
    fn toward(&self, hands: &Hands) -> Result<Names, Failure>;
    /// Writes under the hold.
    fn apart(&self, lane: &Lane<C>, hands: &Hands, names: &Names) -> Option<Self::Done>;
    /// Writes under the whole lock.
    fn whole(&self, lane: &Lane<C>, store: &mut Store) -> Result<Self::Done, Failure>;
}

/// A write of the kind `kind` made of the calls `toward`, `apart`, and `whole`.
pub struct Adapter<N, D, T, P, W> {
    kind: &'static str,
    toward: T,
    apart: P,
    whole: W,
    of: PhantomData<fn() -> (N, D)>,
}

/// The write of the kind `kind` of the three calls.
pub fn adapter<C, N, D, T, P, W>(kind: &'static str, (toward, apart, whole): (T, P, W)) -> Adapter<N, D, T, P, W>
where
    T: Fn(&Hands) -> Result<Names, Failure>,
    P: Fn(&Lane<C>, &Hands, &Names) -> Option<D>,
    W: Fn(&Lane<C>, &mut Store) -> Result<D, Failure>,
{
    let of = PhantomData;
    Adapter { kind, toward, apart, whole, of }
}

impl<C, N, D, T, P, W> Write<C> for Adapter<N, D, T, P, W>
where
    T: Fn(&Hands) -> Result<Names, Failure>,
    P: Fn(&Lane<C>, &Hands, &Names) -> Option<D>,
    W: Fn(&Lane<C>, &mut Store) -> Result<D, Failure>,
{
    type Done = D;

    fn kind(&self) -> &'static str {
        self.kind
    }

    fn toward(&self, hands: &Hands) -> Result<Names, Failure> {
        (self.toward)(hands)
    }

    fn apart(&self, lane: &Lane<C>, hands: &Hands, names: &Names) -> Option<D> {
        (self.apart)(lane, hands, names)
    }

    fn whole(&self, lane: &Lane<C>, store: &mut Store) -> Result<D, Failure> {
        (self.whole)(lane, store)
    }
}
