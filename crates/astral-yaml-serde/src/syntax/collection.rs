use std::marker::PhantomData;

/// A cursor whose node has been checked to be a collection of this kind.
#[derive(Debug)]
pub struct Collection<Kind>(pub(crate) PhantomData<Kind>);

/// Mapping cursor state.
#[derive(Debug)]
pub enum Mapping {}

/// Sequence cursor state.
#[derive(Debug)]
pub enum Sequence {}
