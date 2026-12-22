mod deserializer;
mod input;
pub(crate) mod mapping;
mod scalar;

use crate::Error;
use astral_yaml::Budget;
use astral_yaml::schema::{Integer, ScalarType};
use serde::de::{Error as _, Expected, Unexpected, Visitor};
use std::fmt;

pub use deserializer::{
    from_document, from_document_with_work_budget, from_documents, from_str, from_str_with_options,
    from_stream, from_stream_with_work_budget,
};

#[cfg(feature = "editable")]
pub(crate) use deserializer::{BufferedVariants, read_edit};
pub(crate) use scalar::{ResolvedScalar, ScalarError, finite_f32};

// Serde's scalar variants include the value in the diagnostic.
#[cold]
pub(crate) fn unexpected_scalar(kind: ScalarType) -> Unexpected<'static> {
    Unexpected::Other(match kind {
        ScalarType::Null => "null",
        ScalarType::Bool => "boolean",
        ScalarType::Int => "integer",
        ScalarType::Float => "float",
        ScalarType::String => "string",
    })
}

impl ScalarError {
    #[cold]
    pub(crate) fn expected(self, expected: &dyn Expected) -> Error {
        match self {
            Self::Type(kind) => Error::invalid_type(unexpected_scalar(kind), expected),
            Self::Value(reason) => Error::invalid_value(Unexpected::Other(reason), expected),
        }
    }
}

pub(crate) struct EnumExpected<'a>(pub(crate) &'a dyn Expected);

impl Expected for EnumExpected<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (a variant name or a single-entry mapping)", self.0)
    }
}

// Serde visitors may only implement the 64-bit methods.
#[inline]
pub(crate) fn visit_integer<'de, V: Visitor<'de>>(
    integer: Integer,
    visitor: V,
) -> Result<V::Value, Error> {
    match integer {
        Integer::Signed(n) => match i64::try_from(n) {
            Ok(value) => visitor.visit_i64(value),
            Err(_) => visitor.visit_i128(n),
        },
        Integer::Unsigned(n) => match u64::try_from(n) {
            Ok(value) => visitor.visit_u64(value),
            Err(_) => visitor.visit_u128(n),
        },
    }
}

// Bound preallocation for large streams and untrusted external size hints.
pub(crate) fn collection<T>(size_hint: Option<usize>) -> Vec<T> {
    const MAX_BYTES: usize = 1024 * 1024;
    Vec::with_capacity(
        size_hint
            .unwrap_or(0)
            .min(MAX_BYTES / size_of::<T>().max(1)),
    )
}

#[inline]
pub(crate) fn charge_visit(depth: usize, budget: Option<&Budget>) -> Result<(), Error> {
    if depth >= 64 || budget.is_some_and(|budget| budget.try_charge(1).is_none()) {
        return Err(Error::new("deserialization resource limit exceeded"));
    }
    Ok(())
}
