//! YAML output options and scalar quoting.

mod flow;
#[doc(hidden)]
mod keys;
mod layout;
mod policy;
mod scalar;
mod tag;

pub use policy::{EmitOptions, ListIndentation, QuotingStyle};
pub use scalar::write_quoted;

/// Emitter internals shared with the Serde and Python adapters.
#[doc(hidden)]
pub mod __private {
    pub use super::flow::{FlowWrite, LimitedWriter};
    pub use super::keys::{Keys, Scope};
    pub use super::layout::{Layout, Position, separate};
    pub use super::policy::{plain as plain_string, write_string};
    pub use super::scalar::{non_finite_float, plain_block_string_key, requires_double_quotes};
    pub use super::tag::TagStyle;
    pub use crate::parser::{exceeds_implicit_key_limit, non_printable};
}
