mod deserializer;
mod input;
mod scalar;

use crate::Error;
use astral_yaml::{Budget, Span};

#[cfg(feature = "editable")]
pub(crate) use deserializer::check_document_keys;
pub(crate) use deserializer::{CanonicalKey, canonical_key};
pub use deserializer::{
    DeserializationPolicy, MappingKeyError, MappingKeyReport, from_document,
    from_document_with_policy, from_str, from_str_with_policy, from_stream, mapping_key_errors,
};

pub(crate) use scalar::ResolvedScalar;

// A failed charge stops a stream scan. A depth error only affects the current key.
pub(crate) enum VisitError {
    Exhausted(Error),
    Invalid(Error),
}

impl From<Error> for VisitError {
    fn from(error: Error) -> Self {
        Self::Invalid(error)
    }
}

impl From<VisitError> for Error {
    fn from(error: VisitError) -> Self {
        match error {
            VisitError::Exhausted(error) | VisitError::Invalid(error) => error,
        }
    }
}

#[inline]
fn charge(
    budget: &Budget,
    amount: usize,
    span: Option<Span>,
    message: &'static str,
) -> Result<(), VisitError> {
    budget
        .try_charge(amount)
        .ok_or_else(|| VisitError::Exhausted(Error::at(message, span)))
}

#[inline]
pub(crate) fn charge_visit(
    depth: usize,
    budget: Option<&Budget>,
    span: Option<Span>,
) -> Result<(), VisitError> {
    const LIMIT: &str = "deserialization resource limit exceeded";
    if depth >= 64 {
        return Err(Error::at(LIMIT, span).into());
    }
    if let Some(budget) = budget {
        charge(budget, 1, span, LIMIT)?;
    }
    Ok(())
}
