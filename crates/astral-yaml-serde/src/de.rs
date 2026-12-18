mod deserializer;
mod input;
pub(crate) mod mapping;
mod scalar;

use crate::Error;
use astral_yaml::Budget;
use astral_yaml::schema::Integer;
use serde::de::Visitor;

pub use deserializer::{
    documents, documents_with_options, from_document, from_document_with_work_budget, from_str,
    from_str_with_options, from_stream, from_stream_with_work_budget,
};

#[cfg(feature = "editable")]
pub(crate) use deserializer::{BufferedVariants, read_edit};
pub(crate) use scalar::ResolvedScalar;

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

#[inline]
pub(crate) fn charge_visit(depth: usize, budget: Option<&Budget>) -> Result<(), Error> {
    if depth >= 64 || budget.is_some_and(|budget| budget.try_charge(1).is_none()) {
        return Err(Error::new("deserialization resource limit exceeded"));
    }
    Ok(())
}
