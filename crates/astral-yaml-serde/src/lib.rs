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
    CollectionStyle,
    emit::{ListIndentation, QuotingStyle, SerializationPolicy},
};
pub use commented::Commented;
pub use comments::{AttachedComment, CommentPlacement};
pub use de::{
    DeserializationPolicy, MappingKeyError, MappingKeyReport, from_document,
    from_document_with_policy, from_str, from_str_with_policy, from_stream, mapping_key_errors,
};
#[cfg(feature = "editable")]
pub use editable::{Editable, EditableYaml};
pub use error::{Error, ErrorKind};
pub use ser::{to_string, to_string_with_policy};
pub use spanned::Spanned;
pub use tagged::Tagged;
pub use value::Value;
