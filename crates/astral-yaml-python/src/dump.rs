//! Serialize Python built-ins to a YAML document.

use std::collections::{BTreeMap, HashMap};

use astral_yaml::emit::__private::{
    FlowWrite, Layout, LimitedWriter, Position, non_finite_float, separate,
};
use astral_yaml::emit::EmitOptions as Policy;
use astral_yaml::{Budget, Collection, CollectionStyle, ParseOptions};
use pyo3::exceptions::{PyOSError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};

use crate::YAMLError;
use crate::policy::SerializationPolicy;

/// Serialize a Python value as a YAML 1.2 document.
#[pyfunction(signature = (obj, *, policy=None))]
pub(super) fn dumps(
    obj: &Bound<'_, PyAny>,
    policy: Option<&SerializationPolicy>,
) -> PyResult<String> {
    Dumper::serialize(
        obj,
        ParseOptions::default(),
        policy.map(Policy::from).unwrap_or_default(),
    )
}

/// Serialize a Python value and write the document to a text stream.
#[pyfunction(signature = (obj, fp, *, policy=None))]
pub(super) fn dump(
    obj: &Bound<'_, PyAny>,
    fp: &Bound<'_, PyAny>,
    policy: Option<&SerializationPolicy>,
) -> PyResult<()> {
    let write = fp
        .getattr_opt(pyo3::intern!(fp.py(), "write"))?
        .ok_or_else(|| PyTypeError::new_err("expected a text stream with a write method"))?;
    // Release the Rust buffer before the stream allocates space for the text.
    let text = PyString::new(obj.py(), &dumps(obj, policy)?);
    let written = write.call1((&text,))?;
    if let Ok(count) = written.cast::<PyInt>()
        && count.lt(text.code_point_len()?)?
    {
        return Err(PyOSError::new_err(
            "short write while writing YAML document",
        ));
    }
    Ok(())
}

// Avoid building a PyO3 cast error while trying the other builtin types.
fn as_builtin<'a, 'py, T: pyo3::PyTypeInfo>(
    value: &'a Bound<'py, PyAny>,
) -> Option<&'a Bound<'py, T>> {
    if value.is_exact_instance_of::<T>() {
        value.cast_exact().ok()
    } else {
        None
    }
}

fn output_limit() -> PyErr {
    YAMLError::new_err("serialized YAML exceeds the output byte limit")
}

type Output = LimitedWriter<fn() -> PyErr>;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct AnchorSite {
    offset: usize,
    placement: Placement,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Placement {
    Inline,
    AfterKey,
    Block(usize),
}

// Hold a reference to each container so its identity stays valid.
type Visit<'py> = (Bound<'py, PyAny>, AnchorSite);

#[derive(Default)]
struct Visits<'py> {
    // Keep short documents allocation-free for identity tracking.
    inline: [Option<Visit<'py>>; 4],
    overflow: Option<HashMap<usize, Option<Visit<'py>>>>,
}

impl<'py> Visits<'py> {
    #[inline]
    fn slot(&mut self, value: &Bound<'py, PyAny>) -> &mut Option<Visit<'py>> {
        for slot in &mut self.inline {
            if slot.as_ref().is_none_or(|(seen, _)| seen.is(value)) {
                return slot;
            }
        }
        self.overflow
            .get_or_insert_with(|| HashMap::with_capacity(64))
            .entry(value.as_ptr() as usize)
            .or_default()
    }
}

type Entry<'py> = (Bound<'py, PyAny>, Bound<'py, PyAny>);

// Store snapshots in reverse order. Child mappings reuse the slots
// already popped by their parent.
#[derive(Default)]
struct Entries<'py> {
    inline: [Option<Entry<'py>>; 8],
    used: usize,
    extra: Vec<Entry<'py>>,
}

impl<'py> Entries<'py> {
    fn len(&self) -> usize {
        self.used + self.extra.len()
    }

    #[inline]
    fn snapshot(&mut self, entries: impl ExactSizeIterator<Item = Entry<'py>>) -> usize {
        let len = entries.len();
        if self.extra.is_empty() && len <= self.inline.len() - self.used {
            let start = self.used;
            self.used += len;
            for (slot, pair) in self.inline[start..self.used].iter_mut().rev().zip(entries) {
                *slot = Some(pair);
            }
        } else {
            let start = self.extra.len();
            // Avoid a final call into Python once we have all the entries.
            self.extra.extend(entries.take(len));
            self.extra[start..].reverse();
        }
        len
    }

    #[inline]
    fn pop(&mut self) -> Entry<'py> {
        self.extra.pop().unwrap_or_else(|| {
            self.used -= 1;
            self.inline[self.used].take().expect("pending entry")
        })
    }
}

// Select the collection style once for the entire traversal.
struct Dumper<'py, const FLOW: bool = false> {
    entries: Entries<'py>,
    output: Output,
    nodes: Budget,
    max_depth: usize,
    policy: Policy,
    seen: Visits<'py>,
    // First occurrences need an anchor only when we encounter an alias later.
    // Source order lets us insert all anchors with one linear copy.
    anchors: BTreeMap<AnchorSite, usize>,
}

impl<'py> Dumper<'py> {
    fn serialize(
        value: &Bound<'py, PyAny>,
        options: ParseOptions,
        policy: Policy,
    ) -> PyResult<String> {
        if policy.collection_style == CollectionStyle::Flow {
            Dumper::<true>::document(value, options, policy)
        } else {
            Self::document(value, options, policy)
        }
    }
}

impl<'py, const FLOW: bool> Dumper<'py, FLOW> {
    #[inline]
    fn policy(&self) -> Policy {
        Policy {
            collection_style: if FLOW {
                CollectionStyle::Flow
            } else {
                CollectionStyle::Block
            },
            ..self.policy
        }
    }

    fn document(
        value: &Bound<'py, PyAny>,
        options: ParseOptions,
        policy: Policy,
    ) -> PyResult<String> {
        let mut dumper = Self {
            entries: Entries::default(),
            output: LimitedWriter::new(options.max_input_bytes, output_limit),
            nodes: Budget::new(options.max_nodes),
            max_depth: options.max_depth,
            policy,
            seen: Visits::default(),
            anchors: BTreeMap::new(),
        };
        dumper.node(value, Position::Inline(0), 1)?;
        dumper.output.push_str("\n")?;
        if !dumper.anchors.is_empty() {
            // The traversal is complete. Release its storage before copying the output.
            drop(dumper.seen);
            drop(dumper.entries);

            let mut anchored = Output::new(options.max_input_bytes, output_limit);
            let labels = dumper.anchors.len().saturating_mul(16);
            anchored.reserve(dumper.output.as_ref().len().saturating_add(labels));
            let mut start = 0;
            for (site, label) in dumper.anchors {
                anchored.push_str(&dumper.output.as_ref()[start..site.offset])?;
                if site.placement == Placement::AfterKey {
                    anchored.display(format_args!(" &id{label}"))?;
                } else {
                    anchored.display(format_args!("&id{label}"))?;
                    let indent = match site.placement {
                        Placement::Block(indent) => Some(indent),
                        _ => None,
                    };
                    separate(&mut anchored, indent)?;
                }
                start = site.offset;
            }
            anchored.push_str(&dumper.output.as_ref()[start..])?;
            dumper.output = anchored;
        }
        // A plain scalar can start the stream with a non-ASCII character.
        // Check after inserting anchors, which can supply an ASCII prefix.
        if !dumper.output.as_ref().as_bytes()[0].is_ascii() {
            dumper.nodes.try_charge(1).ok_or_else(node_limit)?;
            dumper.output.check('\u{feff}'.len_utf8())?;
            let mut text = dumper.output.finish()?;
            text.insert(0, '\u{feff}');
            return Ok(text);
        }
        dumper.output.finish()
    }

    fn enter(&self, depth: usize) -> PyResult<()> {
        if depth > self.max_depth {
            return Err(YAMLError::new_err("serialization nesting limit exceeded"));
        }
        self.nodes.try_charge(1).ok_or_else(node_limit)
    }

    fn node(
        &mut self,
        value: &Bound<'py, PyAny>,
        position: Position,
        depth: usize,
    ) -> PyResult<()> {
        self.enter(depth)?;
        if let Some(text) = as_builtin::<PyString>(value) {
            position.start(&mut self.output, None)?;
            self.string(text, false)
        } else if let Some(list) = as_builtin::<PyList>(value) {
            self.sequence(value, list.iter(), position, depth)
        } else if let Some(tuple) = as_builtin::<PyTuple>(value) {
            self.sequence(value, tuple.iter_borrowed(), position, depth)
        } else if let Some(dict) = as_builtin::<PyDict>(value) {
            self.mapping(dict, position, depth)
        } else {
            position.start(&mut self.output, None)?;
            if self.scalar(value)? {
                return Ok(());
            }
            Err(PyTypeError::new_err(format!(
                "cannot serialize an object of type '{}'",
                value.get_type().name()?
            )))
        }
    }

    #[inline]
    fn string(&mut self, text: &Bound<'_, PyString>, key: bool) -> PyResult<()> {
        // CPython may allocate a UTF-8 copy on the first conversion.
        if text.code_point_len()? > self.output.remaining() {
            return Err(output_limit());
        }
        let text = crate::unicode_text(text)?;
        self.policy().write_string(&mut self.output, text, key)
    }

    #[inline(never)]
    fn scalar(&mut self, value: &Bound<'_, PyAny>) -> PyResult<bool> {
        if value.is_none() {
            self.output.push_str("null")?;
        } else if let Some(boolean) = as_builtin::<PyBool>(value) {
            self.output
                .push_str(if boolean.is_true() { "true" } else { "false" })?;
        } else if let Some(integer) = as_builtin::<PyInt>(value) {
            self.integer(integer)?;
        } else if let Some(float) = as_builtin::<PyFloat>(value) {
            write_float(&mut self.output, float.value())?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    #[inline]
    fn integer(&mut self, integer: &Bound<'_, PyInt>) -> PyResult<()> {
        if let Ok(small) = integer.extract::<i64>() {
            return write_decimal(&mut self.output, small, 0);
        }

        // Bound the cost of decimal formatting before asking Python for the text.
        let bit_length = pyo3::intern!(integer.py(), "bit_length");
        let bits: u64 = integer.call_method0(bit_length)?.extract()?;
        if bits > u64::from(u128::BITS) {
            return Err(YAMLError::new_err("integer out of range"));
        }

        // Only negative integers with a 128-bit magnitude can still be out of range.
        let decimal = integer.str()?;
        let text = decimal.to_str()?;
        if bits == u64::from(u128::BITS) && text.starts_with('-') {
            astral_yaml::schema::integer(text).map_err(YAMLError::new_err)?;
        }
        self.output.push_str(text)
    }

    /// Prepare entries only on the first visit. Record the anchor site before
    /// writing any entry, so a child can refer back to this collection.
    fn collection<I: Iterator>(
        &mut self,
        value: &Bound<'py, PyAny>,
        position: Position,
        kind: Collection,
        prepare: impl FnOnce(&Budget, &mut Output, &mut Entries<'py>) -> PyResult<I>,
        mut write_entry: impl FnMut(&mut Self, Layout, Position, I::Item) -> PyResult<()>,
    ) -> PyResult<()> {
        let policy = self.policy();
        let slot = self.seen.slot(value);
        if let Some((_, site)) = slot {
            let site = *site;
            return self.alias(site, position);
        }

        let mut entries = prepare(&self.nodes, &mut self.output, &mut self.entries)?.peekable();
        let layout = Layout::new(kind, position, policy, entries.peek().is_none());
        let block_indent = layout.indent();
        // Keep the anchor on the key's line even when the dashes are unindented.
        let before = self.output.as_ref().len();
        position.start(&mut self.output, block_indent)?;
        let site = match (position, block_indent) {
            (Position::AfterKey(_), Some(_)) => AnchorSite {
                offset: before + 1, // Immediately after the colon.
                placement: Placement::AfterKey,
            },
            _ => AnchorSite {
                offset: self.output.as_ref().len(),
                placement: block_indent.map_or(Placement::Inline, Placement::Block),
            },
        };
        *slot = Some((value.clone(), site));

        layout.open(&mut self.output)?;
        for (index, entry) in entries.enumerate() {
            let child = layout.entry(&mut self.output, index == 0)?;
            write_entry(self, layout, child, entry)?;
        }
        layout.close(&mut self.output)
    }

    #[cold]
    fn alias(&mut self, site: AnchorSite, position: Position) -> PyResult<()> {
        let next = self.anchors.len() + 1;
        let label = self.anchors.entry(site).or_insert(next);
        position.start(&mut self.output, None)?;
        self.output.display(format_args!("*id{label}"))
    }

    fn sequence(
        &mut self,
        value: &Bound<'py, PyAny>,
        items: impl ExactSizeIterator<Item = impl AsRef<Py<PyAny>>>,
        position: Position,
        depth: usize,
    ) -> PyResult<()> {
        self.collection(
            value,
            position,
            Collection::Sequence,
            |_, output, _| {
                output.reserve(items.len().saturating_mul(8).min(4096));
                Ok(items)
            },
            |dumper, _, child, item| dumper.node(item.as_ref().bind(value.py()), child, depth + 1),
        )
    }

    fn mapping(
        &mut self,
        dict: &Bound<'py, PyDict>,
        position: Position,
        depth: usize,
    ) -> PyResult<()> {
        let prepare = |nodes: &Budget, output: &mut Output, entries: &mut Entries<'py>| {
            // Take strong references under the dictionary lock before recursing.
            // Serializing a child can run Python finalizers that mutate the original dictionary.
            let len = pyo3::sync::critical_section::with_critical_section(dict, || {
                let pairs = dict.iter();
                // Each pending pair in this dictionary or an ancestor still
                // needs a key node and a value node, even for aliases.
                if pairs.len().saturating_add(entries.len()) > nodes.remaining() / 2 {
                    return Err(node_limit());
                }
                Ok(entries.snapshot(pairs))
            })?;

            // Grow early when several entries remain, including the parent's.
            if output.as_ref().len() < 256 && entries.len() > 4 {
                output.reserve(8192 - output.as_ref().len());
            } else {
                output.reserve(len.saturating_mul(32).min(4096));
            }
            Ok(0..len)
        };

        let mut has_nan = false;
        self.collection(
            dict.as_any(),
            position,
            Collection::Mapping,
            prepare,
            |dumper, layout, child, _| {
                let (key, value) = dumper.entries.pop();
                dumper.key(&key, layout, depth + 1, &mut has_nan)?;
                if let Some(text) = as_builtin::<PyString>(&value) {
                    // The key already passed the depth check for this entry.
                    dumper.nodes.try_charge(1).ok_or_else(node_limit)?;
                    child.start(&mut dumper.output, None)?;
                    return dumper.string(text, false);
                }
                dumper.node(&value, child, depth + 1)
            },
        )
    }

    #[inline]
    fn key(
        &mut self,
        key: &Bound<'py, PyAny>,
        layout: Layout,
        depth: usize,
        has_nan: &mut bool,
    ) -> PyResult<()> {
        self.enter(depth)?;
        let start = self.output.as_ref().len();
        if let Some(text) = as_builtin::<PyString>(key) {
            self.string(text, true)?;
        } else {
            if !self.scalar(key)? {
                return Err(PyTypeError::new_err(
                    "mapping keys must be built-in strings, numbers, booleans, or None",
                ));
            }
            if as_builtin::<PyFloat>(key).is_some_and(|n| n.value().is_nan())
                && std::mem::replace(has_nan, true)
            {
                return Err(YAMLError::new_err("duplicate mapping key .nan"));
            }
        }
        layout.mark_key(&mut self.output, start)?;
        Ok(())
    }
}

fn write_float(output: &mut Output, number: f64) -> PyResult<()> {
    if let Some(spelling) = non_finite_float(number) {
        return output.push_str(spelling);
    }

    // In this range Debug uses fixed notation and each float's rounding
    // interval contains at most one millionth. If that millionth rounds
    // back to the input, its shortest spelling ends at the last nonzero
    // fractional digit (or .0 for an integer).
    let scaled = (number * 1e6).round();
    if !(1e-4..1e9).contains(&number.abs()) || (scaled / 1e6).to_bits() != number.to_bits() {
        return output.display(format_args!("{number:?}"));
    }

    #[allow(clippy::cast_possible_truncation)] // Rounded and bounded by 1e15.
    let mut value = scaled as i64;
    let mut places = 6;
    while places > 1 && value % 10 == 0 {
        value /= 10;
        places -= 1;
    }
    write_decimal(output, value, places)
}

/// Write a signed coefficient with `places` fractional digits.
#[expect(
    clippy::inline_always,
    reason = "Eliminate the fractional digit loop when writing integers"
)]
#[inline(always)]
fn write_decimal(output: &mut Output, value: i64, places: usize) -> PyResult<()> {
    let mut digits = value.unsigned_abs();
    let mut buffer = [0; 21]; // 19 digits, a sign, and a decimal point.
    let mut start = buffer.len();
    let mut prepend = |byte| {
        start -= 1;
        buffer[start] = byte;
    };

    for _ in 0..places {
        prepend(b'0' + (digits % 10) as u8);
        digits /= 10;
    }
    if places > 0 {
        prepend(b'.');
    }

    loop {
        prepend(b'0' + (digits % 10) as u8);
        digits /= 10;
        if digits == 0 {
            break;
        }
    }
    if value < 0 {
        prepend(b'-');
    }
    output.push_str(std::str::from_utf8(&buffer[start..]).expect("ASCII decimal"))
}

fn node_limit() -> PyErr {
    YAMLError::new_err("serialization node limit exceeded")
}

#[cfg(test)]
mod tests;
