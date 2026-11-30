//! Serialize and deserialize YAML 1.2 with Serde.
//! Enable `editable` for YAML editing.
//! Enable `preserve_order` to retain insertion order in [`Mapping`].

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

pub use commented::Commented;
pub use comments::{AttachedComment, CommentPlacement};
pub use de::{
    DeserializationPolicy, from_document, from_document_with_policy, from_str,
    from_str_with_policy, from_stream,
};
#[cfg(feature = "editable")]
pub use editable::{Editable, EditableYaml};
pub use error::Error;
pub use ser::to_string;
pub use spanned::Spanned;
pub use tagged::Tagged;
pub use value::{Mapping, Value, mapping};
