//! Serialize and deserialize YAML 1.2 with Serde.
//! Enable `editable` for YAML editing.

#![warn(missing_docs)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod commented;
mod comments;
mod de;
#[cfg(feature = "editable")]
mod editable;
mod error;
mod ser;
mod spanned;
#[cfg(feature = "editable")]
mod syntax;
mod tagged;
mod value;

#[cfg(feature = "editable")]
pub mod edit;
pub mod with;

pub use astral_yaml::{
    Budget, CollectionStyle, ParseOptions,
    emit::{EmitOptions, ListIndentation, QuotingStyle},
};
pub use commented::Commented;
pub use comments::{AttachedComment, CommentPlacement};
pub use de::{
    documents, documents_with_options, from_document, from_document_with_work_budget, from_str,
    from_str_with_options, from_stream, from_stream_with_work_budget,
};
#[cfg(feature = "editable")]
pub use editable::{Editable, EditableYaml};
pub use error::{Error, ErrorKind};
pub use ser::{to_string, to_string_with_options};
pub use spanned::Spanned;
pub use tagged::Tagged;
pub use value::Value;
