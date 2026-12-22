//! A YAML 1.2 parser that retains source spans and comments.
//!
//! Parsed streams use an arena so aliases do not expand or create recursively
//! owned values. The parser resolves scalar types and compares mapping keys
//! using the core schema. It retains each scalar's decoded text and style.
//! Use `astral-yaml-serde` for source-preserving editing.
//!
//! The node span in this example includes the scalar's
//! [tag property](https://yaml.org/spec/1.2.2/#691-node-tags).
//!
//! ```
//! use astral_yaml::{NodeKind, Position, schema::ScalarType};
//!
//! let source = "!!str '042' # port\n";
//! let stream = astral_yaml::parse(source)?;
//! let root = stream.node(stream.documents()[0].root).expect("document root");
//! let NodeKind::Scalar(scalar) = &root.kind else {
//!     panic!("expected a scalar");
//! };
//! assert_eq!(scalar.value, "042");
//! assert_eq!(scalar.resolved_type, ScalarType::String);
//! assert_eq!(root.scalar_span().unwrap().slice(source), Some("'042'"));
//! let range = stream.source_map().range(root.span).expect("source range");
//! assert_eq!(range.text(), "!!str '042'");
//! assert_eq!(
//!     range.positions(),
//!     (Position { line: 1, column: 1 }, Position { line: 1, column: 12 })
//! );
//! # Ok::<(), astral_yaml::Error>(())
//! ```

#![warn(missing_docs)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod budget;
pub mod comments;
pub mod emit;
mod error;
#[doc(hidden)]
pub mod keys;
mod location;
mod model;
mod parser;
pub mod schema;
mod source;
mod source_map;
mod warnings;

pub use budget::Budget;
pub use error::Error;
pub use location::{Location, Position};
pub use model::{
    Anchor, Collection, CollectionStyle, Comment, Directive, Document, Entry, Node, NodeId,
    NodeKind, Property, Scalar, ScalarStyle, Span, Stream,
};
pub use parser::{ParseOptions, parse, parse_with_options};

pub use source::{Encoding, Source};
pub use source_map::{SourceMap, SourceRange};
pub use warnings::{Warning, WarningKind};

/// Syntax shared with the Serde adapter.
#[doc(hidden)]
pub mod __private {
    pub use crate::model::{Syntax, SyntaxNode};
}
