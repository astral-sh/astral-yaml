use super::source::{self, Source};
use super::splice::{self, OuterComments};
use super::{Comment, CommentPosition, Node, emit};
use astral_yaml::comments::CommentIndex;
use astral_yaml::{Error, NodeId, ParseOptions, SourceMap, Stream};
use std::borrow::Cow;

/// An owned YAML document, including its source and comments.
///
/// Inspect this document through [`Editable::syntax`](crate::Editable::syntax).
/// Node IDs and spans belong to the document state that produced them.
///
/// Serialized values and new comment text share the transaction’s
/// [`ParseOptions::max_input_bytes`] limit.
#[derive(Clone, Debug)]
pub struct DocumentSyntax {
    pub(super) source: Source,
}

impl DocumentSyntax {
    #[cfg(test)]
    pub(crate) fn parse(source: &str) -> Result<Self, Error> {
        Self::parse_with_options(source, ParseOptions::default())
    }

    /// Retain the normalized input for diagnostics when loading an editable document.
    pub(crate) fn load<T>(
        source: &str,
        options: ParseOptions,
        read: impl FnOnce(&Stream<'_>) -> Result<T, crate::Error>,
    ) -> Result<(Self, T), crate::Error> {
        Self::parse_with(source, options, read).map_err(|error| {
            if source.len() > options.max_input_bytes {
                error
            } else {
                error.retain_source(normalized_source(source).into_owned())
            }
        })
    }

    /// Parse one document with LF line endings. Spans refer to the normalized source.
    pub(crate) fn parse_with_options(source: &str, options: ParseOptions) -> Result<Self, Error> {
        Self::parse_with(source, options, |_| Ok(())).map(|(syntax, ())| syntax)
    }

    fn parse_with<T, E: From<Error>>(
        source: &str,
        options: ParseOptions,
        read: impl FnOnce(&Stream<'_>) -> Result<T, E>,
    ) -> Result<(Self, T), E> {
        // Let the parser reject oversized input before allocating a normalized copy.
        let source = if source.len() > options.max_input_bytes {
            Cow::Borrowed(source)
        } else {
            normalized_source(source)
        };
        let stream = astral_yaml::parse_with_options(&source, options)?;
        let document = super::single_document(&stream)?;
        let contents = source::contents(&source, stream.nodes(), document.root);
        let comments = CommentIndex::new(&stream, 0)?;
        let root = document.root;
        let start_marker = document.start_marker;
        let byte_order_marks = stream.byte_order_marks().to_vec();
        let ends = stream.document_end_markers();
        let (before, after) =
            ends.split_at(ends.partition_point(|marker| marker.end() <= document.span.start()));
        let preceding_end_marker = before.last().copied();
        let mut after = after.iter().copied();
        let end_marker = after.next();
        let extra_end_markers = after.collect();
        // Deserialize before moving the parsed nodes into the owned syntax tree.
        let value = read(&stream)?;
        let mut nodes: Vec<_> = stream
            .into_nodes()
            .into_iter()
            .map(Node::from_parsed)
            .collect();
        for (owner, attached) in comments.direct() {
            let position = CommentPosition::for_comment(
                &nodes,
                owner,
                attached,
                contents[owner.index()].start(),
            );
            nodes[owner.index()].comments.push(Comment {
                text: attached.comment.text.to_owned(),
                placement: attached.placement,
                position,
                span: attached.comment.span,
            });
        }
        let syntax = Self {
            source: Source {
                nodes,
                contents,
                root,
                options,
                byte_order_marks,
                preceding_end_marker,
                start_marker,
                end_marker,
                extra_end_markers,
                text: source.into_owned(),
            },
        };
        Ok((syntax, value))
    }

    /// JSON-compatible quoted input can contain characters that a YAML writer
    /// must escape. Rewrite just those scalars before retaining the source.
    pub(crate) fn escape_non_printable<T>(
        &self,
        read: impl FnOnce(&Stream<'_>) -> Result<T, crate::Error>,
    ) -> Result<(Self, T), crate::Error> {
        let scalars = self
            .source
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| {
                let span = self.source.contents[i];
                (matches!(node.kind, super::NodeKind::Scalar { .. })
                    && self.source.text[span.start()..span.end()]
                        .contains(crate::ser::non_printable))
                .then(|| NodeId::from_index(i))
            });
        super::Editor::new(self)
            .finish(scalars, read)?
            .ok_or(Error::new(
                "non-printable character outside a scalar",
                self.source.nodes[self.root().index()].span,
            ))
            .map_err(crate::Error::from)
    }

    /// Return a copy of the YAML source.
    #[must_use]
    pub(crate) fn to_yaml(&self) -> String {
        self.source.text.clone()
    }

    /// Consume the document and return its YAML source without copying it.
    #[must_use]
    pub(crate) fn into_yaml(self) -> String {
        self.source.text
    }

    /// Render the document with normalized whitespace, without modifying it.
    ///
    /// Comments and compatible styles are preserved. Root comments can be
    /// reindented to keep them attached to the same node. Byte order marks within
    /// the rewrite region stay on prefix or suffix lines outside the document content.
    ///
    /// # Errors
    /// Returns an error if rendering exceeds a resource limit or changes scalar
    /// content, alias targets, or comment ownership, placement, or order.
    pub fn normalized_yaml(&self) -> Result<String, Error> {
        let region = splice::region(&self.source, self.source.root, OuterComments::Exclude);
        let locate = |error: Error| error.with_source(self.source());
        let output = splice::normalize(self, region).map_err(locate)?;
        let parsed = Self::parse_with_options(&output, self.source.options).map_err(locate)?;
        emit::check_rendered(self.into(), parsed, region, &[])
            .map(Self::into_yaml)
            .map_err(locate)
    }

    /// Return the YAML source, with LF line endings.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source.text
    }

    /// Build a reusable map for spans from this document.
    #[must_use]
    pub fn source_map(&self) -> SourceMap<'_> {
        SourceMap::new(self.source())
    }

    /// Return the root node's ID.
    #[must_use]
    pub fn root(&self) -> NodeId {
        self.source.root
    }

    /// Return the node with the given ID, or `None` if the ID is out of bounds.
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.source.nodes.get(id.index())
    }

    /// Return the parser options used to load this document and check its edits.
    #[must_use]
    pub fn options(&self) -> ParseOptions {
        self.source.options
    }
}

/// Normalize physical line breaks and mark UTF-8 when its first character requires it.
fn normalized_source(source: &str) -> Cow<'_, str> {
    let prefix = if source.starts_with(|c: char| !c.is_ascii() && c != '\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let mut segments = source.split('\r');
    let first = segments
        .next()
        .expect("split always yields a first segment");
    if prefix.is_empty() && first.len() == source.len() {
        return Cow::Borrowed(source);
    }

    let mut normalized = String::with_capacity(source.len() + prefix.len());
    normalized.push_str(prefix);
    normalized.push_str(first);
    for segment in segments {
        normalized.push('\n');
        normalized.push_str(segment.strip_prefix('\n').unwrap_or(segment));
    }
    Cow::Owned(normalized)
}
