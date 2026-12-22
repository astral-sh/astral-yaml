use super::draft::{Draft, ReplacementStyle};
use super::layout::Layout;
use super::plan::{Changes, Plan};
use super::{DocumentSyntax, Node, NodeKind};
use crate::ser;
use astral_yaml::comments::CommentPlacement;
use astral_yaml::schema::{self, ScalarType};
use astral_yaml::{CollectionStyle, Error, NodeId, ScalarStyle, Span};
use serde::Serialize;

#[cfg(test)]
mod tests;

/// A read-only view of a selected value, including pending edits.
///
/// Start at [`Self::root`] and follow node IDs in the syntax, including alias
/// targets outside the selected subtree. Source spans refer to the original
/// document and are absent on newly inserted nodes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ValueRef<'draft> {
    draft: &'draft Draft,
    root: NodeId,
}

impl<'draft> ValueRef<'draft> {
    /// Return the ID of the selected node.
    #[must_use]
    pub(crate) fn root(self) -> NodeId {
        self.root
    }

    /// Read a node by its ID in this transaction.
    ///
    /// # Errors
    /// Returns an error if the node was removed or the work limit is exceeded.
    pub(crate) fn node(self, id: NodeId) -> Result<&'draft Node<Option<Span>>, Error> {
        self.draft.charge(1)?;
        if !self.draft.contains(id) {
            return Err(self.draft.error("node is no longer in the document"));
        }
        Ok(self.draft.node(id))
    }
}

#[derive(Debug)]
pub(crate) struct Editor<'doc> {
    original: &'doc DocumentSyntax,
    draft: Draft,
}

impl<'doc> Editor<'doc> {
    pub(crate) fn new(original: &'doc DocumentSyntax) -> Self {
        Self {
            original,
            draft: Draft::from(original),
        }
    }

    pub(crate) fn root(&self) -> NodeId {
        self.draft.root()
    }

    pub(crate) fn source(&self) -> &'doc str {
        self.original.source()
    }

    pub(crate) fn value(&self, root: NodeId) -> ValueRef<'_> {
        ValueRef {
            draft: &self.draft,
            root,
        }
    }

    pub(crate) fn node(&self, id: NodeId) -> Result<&Node<Option<Span>>, Error> {
        self.value(id).node(id)
    }

    pub(crate) fn error(&self, message: &'static str) -> Error {
        self.draft.error(message)
    }

    fn mutate<R>(
        &mut self,
        id: NodeId,
        operation: impl FnOnce(&mut Draft, NodeId) -> Result<R, Error>,
    ) -> Result<R, Error> {
        self.node(id)?;
        operation(&mut self.draft, id)
    }

    // A collection cursor has already checked the node and cannot replace it.
    // Reading its length needs no further work charge.
    pub(crate) fn collection_len(&self, id: NodeId) -> usize {
        let (len, _) = self
            .draft
            .node(id)
            .kind()
            .collection_len_and_style()
            .expect("a collection cursor selects a sequence or mapping");
        len
    }

    pub(crate) fn item_ids(&self, id: NodeId) -> Result<&[NodeId], Error> {
        match self.node(id)?.kind() {
            NodeKind::Sequence { items, .. } => Ok(items),
            _ => Err(self.error("expected a sequence")),
        }
    }

    pub(crate) fn entry_ids(&self, id: NodeId) -> Result<&[(NodeId, NodeId)], Error> {
        match self.node(id)?.kind() {
            NodeKind::Mapping { entries, .. } => Ok(entries),
            _ => Err(self.error("expected a mapping")),
        }
    }

    pub(crate) fn string_field(
        &self,
        mapping: NodeId,
        name: &str,
    ) -> Result<Option<(usize, NodeId)>, Error> {
        let entries = self.entry_ids(mapping)?;
        self.draft.charge(entries.len())?;
        let mut found = None;
        for (index, &(key, value)) in entries.iter().enumerate() {
            let key = self.draft.node(key);
            let key = if let NodeKind::Alias { target } = *key.kind() {
                self.draft.charge(1)?;
                // An alias may be removed after its target in the same transaction.
                if !self.draft.contains(target) {
                    continue;
                }
                self.draft.node(target)
            } else {
                key
            };

            if string_key_matches(key, name) {
                if found.is_some() {
                    return Err(self.error("ambiguous mapping key"));
                }
                found = Some((index, value));
            }
        }
        Ok(found)
    }

    pub(crate) fn serialize(
        &self,
        value: &(impl Serialize + ?Sized),
    ) -> Result<ser::Fragment<'static>, crate::Error> {
        let (remaining, span) = self.draft.byte_budget();
        ser::serialize_fragment(value, remaining, span)
    }

    pub(crate) fn append_string_entry(
        &mut self,
        id: NodeId,
        name: &str,
        serialize: impl FnOnce(usize, Span) -> Result<ser::Fragment<'static>, crate::Error>,
    ) -> Result<NodeId, crate::Error> {
        let (remaining, span) = self.draft.byte_budget();
        let key = ser::quote_with_limit(name, remaining, span)?;
        let fragment = serialize(remaining - key.len(), span)?;
        let (_, value) = self.insert_entry(id, self.collection_len(id), &key, fragment)?;
        Ok(value)
    }

    pub(crate) fn replace_value(
        &mut self,
        id: NodeId,
        value: &(impl Serialize + ?Sized),
    ) -> Result<(), crate::Error> {
        let fragment = self.serialize(value)?;
        Ok(self.replace_preserving_style(id, fragment)?)
    }

    #[cfg(test)]
    pub(crate) fn replace(&mut self, id: NodeId, yaml: &str) -> Result<(), Error> {
        self.mutate(id, |draft, id| {
            draft.replace(id, yaml, ReplacementStyle::FromValue)
        })
    }

    pub(crate) fn replace_preserving_style<'a>(
        &mut self,
        id: NodeId,
        yaml: impl Into<ser::Fragment<'a>>,
    ) -> Result<(), Error> {
        self.mutate(id, |draft, id| {
            draft.replace(id, yaml, ReplacementStyle::Preserve)
        })
    }

    pub(crate) fn insert_item<'a>(
        &mut self,
        id: NodeId,
        index: usize,
        yaml: impl Into<ser::Fragment<'a>>,
    ) -> Result<NodeId, Error> {
        self.mutate(id, |draft, id| draft.insert_item(id, index, yaml))
    }

    pub(crate) fn remove_item(&mut self, id: NodeId, index: usize) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.remove_item(id, index))
    }

    pub(crate) fn insert_entry<'a>(
        &mut self,
        id: NodeId,
        index: usize,
        key: &str,
        value: impl Into<ser::Fragment<'a>>,
    ) -> Result<(NodeId, NodeId), Error> {
        self.mutate(id, |draft, id| draft.insert_entry(id, index, key, value))
    }

    pub(crate) fn remove_entry(&mut self, id: NodeId, index: usize) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.remove_entry(id, index))
    }

    pub(crate) fn set_scalar_style(&mut self, id: NodeId, style: ScalarStyle) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.set_scalar_style(id, style))
    }

    pub(crate) fn set_collection_style(
        &mut self,
        id: NodeId,
        style: CollectionStyle,
    ) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.set_collection_style(id, style))
    }

    pub(crate) fn insert_comment(
        &mut self,
        id: NodeId,
        index: usize,
        text: &str,
        placement: CommentPlacement,
    ) -> Result<(), Error> {
        self.mutate(id, |draft, id| {
            draft.insert_comment(id, index, text, placement)
        })
    }

    pub(crate) fn replace_comment(
        &mut self,
        id: NodeId,
        index: usize,
        text: &str,
    ) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.replace_comment(id, index, text))
    }

    pub(crate) fn remove_comment(&mut self, id: NodeId, index: usize) -> Result<(), Error> {
        self.mutate(id, |draft, id| draft.remove_comment(id, index))
    }

    /// Return a replacement only when the final syntax differs from the original.
    pub(crate) fn finish<T>(
        self,
        rewrites: impl IntoIterator<Item = NodeId>,
        read: super::ReadEdit<T>,
    ) -> Result<Option<(DocumentSyntax, T)>, crate::Error> {
        let original = &self.original.source;
        let locate = |error: crate::Error| error.with_source(&original.text);
        let mut candidate = self.draft.freeze().map_err(|error| locate(error.into()))?;
        let mut syntax = Layout::new(&candidate);
        let mut changes = Changes::between(original, &candidate, &syntax);
        changes.roots.extend(rewrites);
        if changes.is_empty() {
            // A replacement and a style request can reproduce the original
            // text while changing the replacement's implicit type.
            if candidate.needs_variant_check() {
                candidate.commit(&original.text, read).map_err(locate)?;
            }
            return Ok(None);
        }

        syntax.preserve_items(original, (&candidate).into());
        candidate.restore_comment_spans(&original.nodes);
        let framed = super::framing::prepare(original, (&candidate).into(), &syntax);
        let (source, planned) = framed.as_ref().map_or_else(
            || (original, (&candidate).into()),
            |framed| (&framed.source, framed.syntax()),
        );
        let output = Plan {
            original: source,
            candidate: planned,
            parents: candidate.parents(),
            changes,
            work: candidate.work(),
        }
        .render(&syntax)
        .map_err(|error| error.with_source(&source.text))?;
        candidate.commit(&output, read).map(Some).map_err(locate)
    }
}

fn string_key_matches<Location>(node: &Node<Location>, name: &str) -> bool {
    let NodeKind::Scalar { value, style } = node.kind() else {
        return false;
    };

    let tag = node.tag();
    value == name
        && tag.is_none_or(schema::is_core_tag)
        && schema::resolve_scalar(value, *style, tag) == Ok(ScalarType::String)
}
