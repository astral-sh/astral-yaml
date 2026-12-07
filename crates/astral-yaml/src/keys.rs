//! Mapping key equality under the [YAML core schema](https://yaml.org/spec/1.2.2/#3213-node-comparison).

use std::collections::{HashMap, HashSet};

use crate::schema::{self, CoreType, ScalarType};
use crate::{Budget, Entry, Error, Node, NodeId, NodeKind, ParseOptions, Scalar, ScalarStyle};

const DUPLICATE: &str = "duplicate mapping key";
const WORK_LIMIT: &str = "mapping key work limit exceeded";

pub(crate) fn check_deferred(
    nodes: &[Node<'_>],
    mappings: &[NodeId],
    options: ParseOptions,
) -> Result<(), Error> {
    let mut keys = Keys {
        nodes,
        identities: HashMap::new(),
        visited: HashMap::new(),
        pending: Vec::new(),
        children: Vec::new(),
        visits: Budget::new(options.max_nodes),
        work: Budget::new(options.max_input_bytes),
    };
    for id in mappings {
        let entries = nodes[id.index()]
            .kind
            .mapping_entries()
            .expect("only mappings have deferred keys");
        keys.check_mapping(entries)?;
    }
    Ok(())
}

/// Return false if a key needs general node comparison. Most mappings have
/// just a few string keys and need no allocation.
pub(crate) fn check_strings(nodes: &[Node<'_>], entries: &[Entry]) -> Result<bool, Error> {
    let mut small = [""; 16];
    let mut large = (entries.len() > small.len()).then(|| HashSet::with_capacity(entries.len()));

    for (index, entry) in entries.iter().enumerate() {
        let node = &nodes[entry.key.index()];
        let NodeKind::Scalar(scalar) = &node.kind else {
            return Ok(false);
        };
        if node.tag.is_some()
            || (scalar.style == ScalarStyle::Plain
                && schema::classify(&scalar.value) != ScalarType::String)
        {
            return Ok(false);
        }

        let text = scalar.value.as_ref();
        let duplicate = if let Some(seen) = &mut large {
            !seen.insert(text)
        } else {
            small[index] = text;
            small[..index].contains(&text)
        };
        if duplicate {
            return Err(Error::new(DUPLICATE, node.span));
        }
    }
    Ok(true)
}

// Collections store interned child identities. An alias to a large subtree
// takes one slot, regardless of how often the subtree is referenced.
#[derive(Eq, Hash, PartialEq)]
enum Key<'a> {
    Null,
    Bool(bool),
    String(&'a str),
    Integer(bool, u128),
    Float(u64),
    Tagged(&'a str, &'a str),
    Sequence(Option<&'a str>, Vec<usize>),
    Mapping(Option<&'a str>, Vec<[usize; 2]>),
    Reference(NodeId),
}

struct Keys<'a> {
    nodes: &'a [Node<'a>],
    identities: HashMap<Key<'a>, usize>,
    visited: HashMap<NodeId, Visit>,
    pending: Vec<Step>,
    children: Vec<usize>,
    visits: Budget,
    work: Budget,
}

#[derive(Clone, Copy)]
enum Visit {
    Active,
    Complete(usize),
}

enum Step {
    Enter(NodeId),
    Finish {
        id: NodeId,
        kind: Collection,
        start: usize,
        back_edges: usize,
        reentered: bool,
    },
}

#[derive(Clone, Copy)]
enum Collection {
    Sequence,
    Mapping,
}

impl<'a> Keys<'a> {
    fn check_mapping(&mut self, entries: &[Entry]) -> Result<(), Error> {
        let mut seen = HashSet::with_capacity(entries.len());
        for entry in entries {
            if !seen.insert(self.identity(entry.key)?) {
                return Err(Error::new(DUPLICATE, self.nodes[entry.key.index()].span));
            }
        }
        Ok(())
    }

    fn intern(&mut self, key: Key<'a>) -> usize {
        let next = self.identities.len();
        *self.identities.entry(key).or_insert(next)
    }

    // The parser's depth limit counts an alias as a leaf. Following a chain
    // of aliases can therefore require a much deeper stack.
    fn identity(&mut self, root: NodeId) -> Result<usize, Error> {
        self.pending.push(Step::Enter(root));
        let mut back_edges = 0;
        while let Some(step) = self.pending.pop() {
            match step {
                Step::Enter(id) => self.enter(id, &mut back_edges)?,
                Step::Finish {
                    id,
                    kind,
                    start,
                    back_edges: before,
                    reentered,
                } => {
                    let key = self.collection(id, kind, start);
                    let identity = self.intern(key);
                    // A back edge depends on which ancestors were active.
                    // Only cache comparisons independent of that context.
                    if back_edges == before {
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

    fn enter(&mut self, id: NodeId, back_edges: &mut usize) -> Result<(), Error> {
        if let Some(Visit::Complete(identity)) = self.visited.get(&id) {
            self.children.push(*identity);
            return Ok(());
        }

        let node = &self.nodes[id.index()];
        match &node.kind {
            NodeKind::Alias { target, .. } => {
                // Only an alias can close a cycle. In `&a {[*a]: x, [*a]: y}`,
                // following either alias visits both keys as children of the
                // mapping. Their nested aliases must both compare by target.
                if matches!(self.visited.get(target), Some(Visit::Active)) {
                    *back_edges += 1;
                    let identity = self.intern(Key::Reference(*target));
                    self.children.push(identity);
                } else {
                    self.pending.push(Step::Enter(*target));
                }
            }
            NodeKind::Scalar(scalar) => {
                let key = Self::scalar(node, scalar)?;
                let identity = self.intern(key);
                self.visited.insert(id, Visit::Complete(identity));
                self.children.push(identity);
            }
            NodeKind::Sequence { items, .. } => {
                self.start(id, Collection::Sequence, items.len(), *back_edges)?;
                self.pending
                    .extend(items.iter().rev().copied().map(Step::Enter));
            }
            NodeKind::Mapping { entries, .. } => {
                self.start(id, Collection::Mapping, entries.len() * 2, *back_edges)?;
                for entry in entries.iter().rev() {
                    self.pending.push(Step::Enter(entry.value));
                    self.pending.push(Step::Enter(entry.key));
                }
            }
        }
        Ok(())
    }

    fn start(
        &mut self,
        id: NodeId,
        kind: Collection,
        count: usize,
        back_edges: usize,
    ) -> Result<(), Error> {
        let node = &self.nodes[id.index()];
        self.visits.charge_at(count, node.span, WORK_LIMIT)?;
        if let Some(tag) = &node.tag {
            self.work
                .charge_at(tag.value.len(), node.span, WORK_LIMIT)?;
        }
        let reentered = self.visited.insert(id, Visit::Active).is_some();
        self.pending.push(Step::Finish {
            id,
            kind,
            start: self.children.len(),
            back_edges,
            reentered,
        });
        Ok(())
    }

    fn collection(&mut self, id: NodeId, kind: Collection, start: usize) -> Key<'a> {
        let node = &self.nodes[id.index()];
        let tag = node.tag.as_ref().map(|tag| tag.value.as_ref());
        match kind {
            Collection::Sequence => {
                let tag =
                    tag.filter(|&t| t != "!" && CoreType::from_tag(t) != Some(CoreType::Sequence));
                Key::Sequence(tag, self.children.split_off(start))
            }
            Collection::Mapping => {
                let tag =
                    tag.filter(|&t| t != "!" && CoreType::from_tag(t) != Some(CoreType::Mapping));
                let (entries, remainder) = self.children[start..].as_chunks::<2>();
                debug_assert_eq!(remainder, []);
                let mut pairs = entries.to_vec();
                self.children.truncate(start);
                pairs.sort_unstable();
                Key::Mapping(tag, pairs)
            }
        }
    }

    fn scalar(node: &'a Node<'_>, scalar: &'a Scalar<'_>) -> Result<Key<'a>, Error> {
        let text = scalar.value.as_ref();
        let kind = match node.tag.as_ref().map(|tag| tag.value.as_ref()) {
            None if scalar.style == ScalarStyle::Plain => schema::classify(text),
            None | Some("!") => ScalarType::String,
            Some(tag) => match CoreType::from_tag(tag) {
                Some(core @ CoreType::Scalar(kind)) if core.matches_scalar(text) => kind,
                // Preserve unknown or mismatched tags for the application.
                _ => return Ok(Key::Tagged(tag, text)),
            },
        };
        Ok(match kind {
            ScalarType::Null => Key::Null,
            ScalarType::Bool => Key::Bool(text.eq_ignore_ascii_case("true")),
            ScalarType::String => Key::String(text),
            ScalarType::Int => {
                let (digits, radix) = schema::radix_digits(text).unwrap_or((text, 10));
                let magnitude = u128::from_str_radix(digits.trim_start_matches(['+', '-']), radix)
                    .map_err(|_| Error::new("integer key out of range", scalar.span))?;
                Key::Integer(text.starts_with('-') && magnitude != 0, magnitude)
            }
            ScalarType::Float => {
                // special_float gives all NaN spellings the same bit pattern.
                let value = if let Some(value) = schema::special_float(text) {
                    value
                } else {
                    let value: f64 = text.parse().expect("classified decimal float");
                    if !value.is_finite() {
                        return Err(Error::new("float out of range", scalar.span));
                    }
                    value
                };
                Key::Float(if value == 0.0 { 0 } else { value.to_bits() })
            }
        })
    }
}
