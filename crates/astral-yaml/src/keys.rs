//! Mapping key equality under the [YAML core schema](https://yaml.org/spec/1.2.2/#3213-node-comparison).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::schema::{self, Integer, ScalarType};
use crate::{
    Budget, Collection, Error, Node, NodeId, NodeKind, ParseOptions, Property, Scalar, Span,
};

pub(crate) const DUPLICATE: &str = "duplicate mapping key";
const WORK_LIMIT: &str = "mapping key work limit exceeded";

pub(crate) fn check_deferred(
    nodes: &[Node<'_>],
    mappings: &[NodeId],
    options: ParseOptions,
) -> Result<ParseOptions, Error> {
    let mut keys = Keys::<&str>::new(options);
    for id in mappings {
        let entries = nodes[id.index()]
            .kind
            .mapping_entries()
            .expect("only mappings have deferred keys");
        keys.check_mapping(&nodes, entries.iter().map(|entry| entry.key))
            .map_err(|(_, error)| error)?;
    }
    // Node identities are document-local, but the work limit spans the stream.
    Ok(ParseOptions {
        max_nodes: keys.limits.visits.remaining(),
        max_input_bytes: keys.limits.tag_bytes.remaining(),
        ..options
    })
}

/// Return false if a key needs general node comparison. Most mappings have
/// just a few string keys and need no allocation.
pub(crate) fn check_immediate(
    nodes: &[Node<'_>],
    ids: impl ExactSizeIterator<Item = NodeId> + Clone,
) -> Result<bool, Error> {
    check_keys(ids.map(|id| {
        let node = &nodes[id.index()];
        match &node.kind {
            NodeKind::Scalar(scalar) => Some((scalar, node.tag(), node.span)),
            _ => None,
        }
    }))
}

type KeyRef<'a> = (&'a Scalar<'a>, Option<&'a Property<'a>>, Span);

#[inline]
pub(crate) fn check_keys<'a>(
    keys: impl ExactSizeIterator<Item = Option<KeyRef<'a>>> + Clone,
) -> Result<bool, Error> {
    let len = keys.len();
    if len < 2 {
        return Ok(true);
    }

    let mut small = [""; 16];
    let mut large = None;

    for (index, key) in keys.clone().enumerate() {
        let Some((scalar, tag, span)) = key else {
            return Ok(false);
        };
        if scalar.resolved_type != ScalarType::String || tag.is_some() {
            drop(large);
            return check_scalars(keys);
        }

        let text = scalar.value.as_ref();
        let duplicate = if len <= small.len() {
            small[index] = text;
            small[..index].contains(&text)
        } else {
            let seen = large.get_or_insert_with(|| HashSet::with_capacity(len));
            !seen.insert(text)
        };
        if duplicate {
            return Err(Error::new(DUPLICATE, span));
        }
    }
    Ok(true)
}

// Scalar keys need no traversal or document-wide identity table.
#[cold]
fn check_scalars<'a>(
    keys: impl ExactSizeIterator<Item = Option<KeyRef<'a>>>,
) -> Result<bool, Error> {
    let mut seen = HashSet::with_capacity(keys.len());
    for key in keys {
        let Some((scalar, tag, span)) = key else {
            return Ok(false);
        };
        let key = ScalarKey { scalar, tag };
        if !seen.insert(key) {
            return Err(Error::new(DUPLICATE, span));
        }
    }
    Ok(true)
}

// Keep references in the set. Only hashing and collision checks need
// the full key, which also has room for collections and large integers.
struct ScalarKey<'a> {
    scalar: &'a Scalar<'a>,
    tag: Option<&'a Property<'a>>,
}

impl ScalarKey<'_> {
    fn identity(&self) -> Key<&str> {
        Key::scalar(
            self.scalar.resolved_type,
            &self.scalar.value,
            self.tag.map(|tag| tag.value.as_ref()),
        )
    }
}

impl Hash for ScalarKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.identity().hash(state);
    }
}

impl PartialEq for ScalarKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.identity() == other.identity()
    }
}

impl Eq for ScalarKey<'_> {}

// Drafts borrow the same view of a node as the parser. The caller owns
// resource accounting and source locations, including for newly inserted nodes.
#[derive(Clone, Copy, Debug)]
pub enum Kind<'input, S, E> {
    Scalar(S),
    Sequence { items: &'input [NodeId] },
    Mapping { entries: &'input [E] },
    Alias { target: NodeId },
}

pub trait Entry {
    fn ids(&self) -> (NodeId, NodeId);
}

impl Entry for crate::Entry {
    fn ids(&self) -> (NodeId, NodeId) {
        (self.key, self.value)
    }
}

impl Entry for (NodeId, NodeId) {
    fn ids(&self) -> (NodeId, NodeId) {
        *self
    }
}

#[derive(Debug)]
pub struct View<'a, E> {
    pub tag: Option<&'a str>,
    pub kind: Kind<'a, (&'a str, ScalarType), E>,
}

#[derive(Clone, Copy, Debug)]
pub enum Failure {
    Duplicate,
    WorkLimit,
}

impl Failure {
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            Self::Duplicate => DUPLICATE,
            Self::WorkLimit => WORK_LIMIT,
        }
    }
}

pub trait Input<'a, E: Entry + 'a> {
    type Error;

    fn node(&self, id: NodeId, depth: usize) -> Result<View<'a, E>, Self::Error>;
    fn span(&self, id: NodeId) -> Result<Option<Span>, Self::Error>;
    fn error(&self, id: NodeId, failure: Failure) -> Self::Error;
}

impl<'a> Input<'a, crate::Entry> for &'a [Node<'a>] {
    type Error = Error;

    fn node(&self, id: NodeId, _: usize) -> Result<View<'a, crate::Entry>, Error> {
        let node = &self[id.index()];
        let kind = match &node.kind {
            NodeKind::Alias { target, .. } => Kind::Alias { target: *target },
            NodeKind::Scalar(scalar) => Kind::Scalar((scalar.value.as_ref(), scalar.resolved_type)),
            NodeKind::Sequence { items, .. } => Kind::Sequence { items },
            NodeKind::Mapping { entries, .. } => Kind::Mapping { entries },
        };
        Ok(View {
            tag: node.tag().map(|tag| tag.value.as_ref()),
            kind,
        })
    }

    fn span(&self, id: NodeId) -> Result<Option<Span>, Error> {
        Ok(Some(self[id.index()].span))
    }

    fn error(&self, id: NodeId, failure: Failure) -> Error {
        Error::new(failure.message(), self[id.index()].span)
    }
}

/// Pending edits can introduce duplicates in a mapping or in a mapping used as a key.
/// Return the outer entry index so the caller can report the path through the draft.
pub fn check_draft<'a, E: Entry + 'a, I: Input<'a, E>>(
    input: &I,
    entries: &[E],
) -> Result<(), (usize, I::Error)> {
    let mut keys = Keys::<&str> {
        check_nested: true,
        ..Keys::new(ParseOptions::default())
    };
    keys.check_mapping(input, entries.iter().map(|entry| entry.ids().0))
}

// Keys that need parsing get separate syntax trees. Intern their text so the
// identities outlive those trees and can be compared across the mapping.
pub(crate) fn check_emitted<'a>(
    entries: impl ExactSizeIterator<Item = (bool, &'a str)>,
    options: ParseOptions,
) -> Result<(), &'static str> {
    let mut keys = Keys::<Box<str>>::new(options);
    keys.identities.reserve(entries.len());
    let mut seen = HashSet::with_capacity(entries.len());
    for (string, source) in entries {
        let kind = if string {
            ScalarType::String
        } else {
            schema::resolve_scalar(source, crate::ScalarStyle::Plain, None)?
        };
        let identity = if string && !source.starts_with('"') {
            // A plain string such as `---` can be a document marker in isolation.
            keys.intern(Key::String(source.into()))
        } else if kind != ScalarType::String && !source.is_empty() {
            // Untagged numbers, booleans and null need no syntax tree.
            keys.intern(Key::scalar(kind, source, None))
        } else {
            let stream =
                crate::parse_with_options(source, options).map_err(|error| error.message)?;
            let [document] = stream.documents() else {
                return Err("expected a single mapping key");
            };
            keys = Keys {
                identities: keys.identities,
                ..Keys::new(options)
            };
            keys.identity(&stream.nodes(), document.root)
                .map_err(|error| error.message)?
        };
        if !seen.insert(identity) {
            return Err(DUPLICATE);
        }
    }
    Ok(())
}

#[derive(Eq, Hash, PartialEq)]
enum Key<T> {
    Null,
    Bool(bool),
    String(T),
    Integer(Integer),
    Float(u64),
    Tagged(T, T),
    Sequence(Option<T>, Vec<usize>),
    Mapping(Option<T>, Vec<[usize; 2]>),
    Reference(NodeId),
}

fn application_tag(tag: Option<&str>) -> Option<&str> {
    tag.filter(|tag| !schema::is_core_tag(tag))
}

impl<T> Key<T> {
    /// Normalize a scalar whose type and range were resolved during parsing.
    fn scalar<'a>(kind: ScalarType, text: &'a str, tag: Option<&'a str>) -> Self
    where
        T: From<&'a str>,
    {
        if let Some(tag) = application_tag(tag) {
            return Key::Tagged(tag.into(), text.into());
        }
        match kind {
            ScalarType::Null => Key::Null,
            ScalarType::Bool => Key::Bool(text.eq_ignore_ascii_case("true")),
            ScalarType::String => Key::String(text.into()),
            ScalarType::Int => {
                let value = schema::integer(text).expect("resolved integer is in range");
                Key::Integer(match value {
                    Integer::Signed(0) => Integer::Unsigned(0),
                    other => other,
                })
            }
            ScalarType::Float => {
                // The schema gives all NaN spellings the same bit pattern.
                let value = schema::float64(text).expect("resolved float is in range");
                Key::Float(if value == 0.0 { 0 } else { value.to_bits() })
            }
        }
    }
}

// Charge before scheduling children. In particular, repeated visits through
// aliases must not grow the pending stack beyond the node budget.
struct Limits {
    visits: Budget,
    tag_bytes: Budget,
}

impl Limits {
    fn new(options: ParseOptions) -> Self {
        Self {
            visits: Budget::new(options.max_nodes),
            tag_bytes: Budget::new(options.max_input_bytes),
        }
    }

    fn charge(&self, count: usize, tag: Option<&str>) -> Option<()> {
        self.visits.try_charge(count)?;
        self.tag_bytes.try_charge(tag.map_or(0, str::len))
    }
}

struct Keys<T> {
    limits: Limits,
    identities: HashMap<Key<T>, usize>,
    visited: HashMap<NodeId, Visit>,
    back_edges: usize,
    pending: Vec<Step<T>>,
    children: Vec<usize>,
    check_nested: bool,
}

#[derive(Clone, Copy)]
enum Visit {
    Active,
    Complete(usize),
}

enum Step<T> {
    Enter(NodeId, usize),
    Finish {
        id: NodeId,
        tag: Option<T>,
        kind: Collection,
        start: usize,
        back_edges: usize,
        reentered: bool,
    },
}

impl<T: Eq + Hash> Keys<T> {
    fn new(options: ParseOptions) -> Self {
        Self {
            limits: Limits::new(options),
            identities: HashMap::new(),
            visited: HashMap::new(),
            back_edges: 0,
            pending: Vec::new(),
            children: Vec::new(),
            check_nested: false,
        }
    }

    fn check_mapping<'a, E: Entry + 'a, I: Input<'a, E>>(
        &mut self,
        input: &I,
        ids: impl ExactSizeIterator<Item = NodeId>,
    ) -> Result<(), (usize, I::Error)>
    where
        T: From<&'a str>,
    {
        let mut seen = HashSet::with_capacity(ids.len());
        for (index, id) in ids.enumerate() {
            let identity = self.identity(input, id).map_err(|error| (index, error))?;
            if !seen.insert(identity) {
                return Err((index, input.error(id, Failure::Duplicate)));
            }
        }
        Ok(())
    }

    fn intern(&mut self, key: Key<T>) -> usize {
        let next = self.identities.len();
        *self.identities.entry(key).or_insert(next)
    }

    // The parser's depth limit counts an alias as a leaf. Following a chain
    // of aliases can therefore require a much deeper stack.
    fn identity<'a, E: Entry + 'a, I: Input<'a, E>>(
        &mut self,
        input: &I,
        root: NodeId,
    ) -> Result<usize, I::Error>
    where
        T: From<&'a str>,
    {
        self.pending.push(Step::Enter(root, 0));
        while let Some(step) = self.pending.pop() {
            match step {
                Step::Enter(id, depth) => self.enter(input, id, depth)?,
                Step::Finish {
                    id,
                    tag,
                    kind,
                    start,
                    back_edges,
                    reentered,
                } => {
                    let key = if kind == Collection::Mapping {
                        let (entries, remainder) = self.children[start..].as_chunks::<2>();
                        debug_assert_eq!(remainder, []);
                        let mut pairs = entries.to_vec();
                        self.children.truncate(start);
                        pairs.sort_unstable();
                        if self.check_nested
                            && pairs.windows(2).any(|pair| pair[0][0] == pair[1][0])
                        {
                            return Err(input.error(id, Failure::Duplicate));
                        }
                        Key::Mapping(tag, pairs)
                    } else {
                        Key::Sequence(tag, self.children.split_off(start))
                    };
                    let identity = self.intern(key);
                    // A back edge depends on which ancestors were active.
                    // Only cache comparisons independent of that context.
                    if self.back_edges == back_edges {
                        self.visited.insert(id, Visit::Complete(identity));
                    } else if !reentered {
                        self.visited.remove(&id);
                    }
                    self.children.push(identity);
                }
            }
        }
        Ok(self.children.pop().expect("completed key"))
    }

    fn enter<'a, E: Entry + 'a, I: Input<'a, E>>(
        &mut self,
        input: &I,
        id: NodeId,
        depth: usize,
    ) -> Result<(), I::Error>
    where
        T: From<&'a str>,
    {
        if let Some(Visit::Complete(identity)) = self.visited.get(&id) {
            self.children.push(*identity);
            return Ok(());
        }

        let node = input.node(id, depth)?;
        match node.kind {
            Kind::Alias { target } => {
                // Following an alias to an enclosing collection can bring us
                // back to a key via a sibling. In `&a [&b [*a], *b]`, only
                // `*a` closes a cycle, even when comparison starts at `&b`.
                if matches!(self.visited.get(&target), Some(Visit::Active))
                    && input
                        .span(target)?
                        .zip(input.span(id)?)
                        .is_none_or(|(target, alias)| target.contains(alias))
                {
                    self.back_edges += 1;
                    let identity = self.intern(Key::Reference(target));
                    self.children.push(identity);
                } else {
                    self.pending.push(Step::Enter(target, depth + 1));
                }
            }
            Kind::Scalar((text, kind)) => {
                let key = Key::scalar(kind, text, node.tag);
                let identity = self.intern(key);
                self.visited.insert(id, Visit::Complete(identity));
                self.children.push(identity);
            }
            Kind::Sequence { items } => {
                self.limits
                    .charge(items.len(), node.tag)
                    .ok_or_else(|| input.error(id, Failure::WorkLimit))?;
                self.start(
                    id,
                    application_tag(node.tag).map(T::from),
                    Collection::Sequence,
                );
                self.pending
                    .extend(items.iter().rev().map(|&item| Step::Enter(item, depth + 1)));
            }
            Kind::Mapping { entries } => {
                self.limits
                    .charge(entries.len() * 2, node.tag)
                    .ok_or_else(|| input.error(id, Failure::WorkLimit))?;
                self.start(
                    id,
                    application_tag(node.tag).map(T::from),
                    Collection::Mapping,
                );
                for entry in entries.iter().rev() {
                    let (key, value) = entry.ids();
                    self.pending.push(Step::Enter(value, depth + 1));
                    self.pending.push(Step::Enter(key, depth + 1));
                }
            }
        }
        Ok(())
    }

    fn start(&mut self, id: NodeId, tag: Option<T>, kind: Collection) {
        let reentered = self.visited.insert(id, Visit::Active).is_some();
        self.pending.push(Step::Finish {
            id,
            tag,
            kind,
            start: self.children.len(),
            back_edges: self.back_edges,
            reentered,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::check_emitted;
    use crate::ParseOptions;

    // Anchor names are serialization details. Compare a back edge by its target.
    // https://yaml.org/spec/1.2.2/#3222-anchors-and-aliases
    #[test]
    fn recursive_keys_ignore_anchor_names_and_scalar_spelling() {
        let source = "&a [null, true, false, 1, -2, 1.5, !tag {child: *a}]";
        let equivalent = "&b [~, TRUE, FALSE, 01, -02, 1.50, !tag {'child': *b}]";
        let distinct = source.replace("*a", "'*a'");
        assert_eq!(
            check_emitted(
                [(false, source), (false, equivalent)].into_iter(),
                ParseOptions::default()
            ),
            Err("duplicate mapping key")
        );
        check_emitted(
            [(false, source), (false, &distinct)].into_iter(),
            ParseOptions::default(),
        )
        .unwrap();
    }

    #[test]
    fn recursive_emitted_key_respects_the_work_limit() {
        // Each visit to &b follows all of its aliases back to the root.
        let source = "&a [&b [*a, *a], *b, *b, *b]";
        let options = ParseOptions {
            max_nodes: 10,
            ..ParseOptions::default()
        };
        let error = check_emitted([(false, source)].into_iter(), options).unwrap_err();
        assert_eq!(error, "mapping key work limit exceeded");
    }

    #[test_case::test_case("1e9999", "float out of range"; "numeric limit on a scalar key")]
    #[test_case::test_case("{port: 1e9999}", "float out of range"; "numeric limit on a value in a key")]
    #[test_case::test_case("a\n--- b", "expected a single mapping key"; "multiple documents")]
    fn invalid_emitted_key(source: &str, message: &str) {
        assert_eq!(
            check_emitted([(false, source)].into_iter(), ParseOptions::default()),
            Err(message)
        );
    }
}
