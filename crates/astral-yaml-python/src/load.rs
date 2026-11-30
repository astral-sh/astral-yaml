//! Construct Python values directly from the parser's node arena.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

use astral_yaml::schema::{self, CoreType, ScalarType};
use astral_yaml::{
    Budget, Entry, NodeId, NodeKind, ParseOptions, Scalar, ScalarStyle, Source, Span, Stream,
};
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString};

use crate::{YAMLError, unicode_text};

const KEY_SLOTS: usize = 64;
const MAX_KEY_BYTES: usize = 64;

/// Deserialize a YAML document from text or encoded bytes.
#[pyfunction]
pub(super) fn loads<'py>(data: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let limit = ParseOptions::default().max_input_bytes;
    Input::extract(data, limit)?.deserialize(data.py(), DocumentMode::Single)
}

/// Deserialize a YAML document from an open text or binary file.
#[pyfunction]
pub(super) fn load<'py>(fp: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let limit = ParseOptions::default().max_input_bytes;
    read_input(fp, limit)?.deserialize(fp.py(), DocumentMode::Single)
}

/// Deserialize all YAML documents from text or encoded bytes into a list.
#[pyfunction]
pub(super) fn loads_all<'py>(data: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let limit = ParseOptions::default().max_input_bytes;
    Input::extract(data, limit)?.deserialize(data.py(), DocumentMode::All)
}

/// Deserialize all YAML documents from an open text or binary file into a list.
#[pyfunction]
pub(super) fn load_all<'py>(fp: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let limit = ParseOptions::default().max_input_bytes;
    read_input(fp, limit)?.deserialize(fp.py(), DocumentMode::All)
}

#[derive(Clone, Copy)]
enum DocumentMode {
    Single,
    All,
}

enum Input<'a> {
    Text(Cow<'a, str>),
    Bytes(Cow<'a, [u8]>),
}

impl<'a> Input<'a> {
    fn extract(obj: &'a Bound<'_, PyAny>, limit: usize) -> PyResult<Self> {
        let input = if let Ok(text) = obj.cast::<PyString>() {
            // Encoding a Python string can allocate a UTF-8 cache.
            check_size(text.code_point_len()?, limit)?;
            Self::Text(Cow::Borrowed(unicode_text(text)?))
        } else if let Ok(bytes) = obj.cast::<PyBytes>() {
            Self::Bytes(Cow::Borrowed(bytes.as_bytes()))
        } else if let Ok(array) = obj.cast::<PyByteArray>() {
            let bytes = pyo3::sync::critical_section::with_critical_section(array, || {
                check_size(array.len(), limit)?;
                Ok::<_, PyErr>(array.to_vec())
            })?;
            return Ok(Self::Bytes(Cow::Owned(bytes)));
        } else {
            return Err(PyTypeError::new_err("expected str, bytes, or bytearray"));
        };

        check_size(input.as_bytes().len(), limit)?;
        Ok(input)
    }

    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Text(text) => text.as_bytes(),
            Self::Bytes(bytes) => bytes,
        }
    }

    fn deserialize<'py>(&self, py: Python<'py>, mode: DocumentMode) -> PyResult<Bound<'py, PyAny>> {
        match self {
            Self::Text(text) => documents(py, text, None, mode),
            Self::Bytes(bytes) => {
                let source =
                    Source::from_bytes(bytes).map_err(|err| YAMLError::new_err(err.to_string()))?;
                documents(py, source.text(), Some(&source), mode)
            }
        }
    }
}

fn check_size(size: usize, limit: usize) -> PyResult<()> {
    if size > limit {
        return Err(YAMLError::new_err("input byte limit exceeded"));
    }
    Ok(())
}

fn read_input(fp: &Bound<'_, PyAny>, limit: usize) -> PyResult<Input<'static>> {
    let read = fp
        .getattr_opt(pyo3::intern!(fp.py(), "read"))?
        .ok_or_else(|| {
            PyTypeError::new_err("expected a text or binary file with a read() method")
        })?;
    let mut buffer = Vec::new();
    let mut text = None;

    loop {
        // Text streams count characters and may return more UTF-8 bytes than requested.
        // At the limit, read one more unit to distinguish EOF from oversized input.
        let remaining = limit - buffer.len();
        let chunk = read.call1(((remaining + 1).min(64 * 1024),))?;
        let input = Input::extract(&chunk, remaining)?;
        let is_text = matches!(input, Input::Text(_));
        if *text.get_or_insert(is_text) != is_text {
            return Err(PyTypeError::new_err("read() mixed text and binary data"));
        }

        let bytes = input.as_bytes();
        if bytes.is_empty() {
            return Ok(if is_text {
                let text = String::from_utf8(buffer).expect("buffer contains only UTF-8 text");
                Input::Text(Cow::Owned(text))
            } else {
                Input::Bytes(Cow::Owned(buffer))
            });
        }
        buffer.extend_from_slice(bytes);
    }
}

fn located(message: impl fmt::Display, span: Span, source: Option<&Source<'_>>) -> PyErr {
    let span = source
        .and_then(|source| source.original_span(span))
        .unwrap_or(span);
    YAMLError::new_err(format!(
        "{message} at bytes {}..{}",
        span.start(),
        span.end()
    ))
}

fn documents<'py>(
    py: Python<'py>,
    text: &str,
    encoded: Option<&Source<'_>>,
    mode: DocumentMode,
) -> PyResult<Bound<'py, PyAny>> {
    let stream = astral_yaml::parse(text).map_err(|err| located(err.message, err.span, encoded))?;
    let mut loader = Loader {
        py,
        stream: &stream,
        encoded,
        anchors: HashMap::new(),
        keys: None,
        key_work: Budget::new(ParseOptions::default().max_input_bytes),
    };
    match mode {
        DocumentMode::Single => match stream.documents() {
            [] => Ok(py.None().into_bound(py)),
            [doc] => loader.value(doc.root, Position::Root),
            [_, second, ..] => Err(located("expected one YAML document", second.span, encoded)),
        },
        DocumentMode::All => Ok(loader.all()?.into_any()),
    }
}

#[derive(Clone, Copy)]
enum Position {
    Root,
    Child,
    NestedKey,
}

type KeyCache<'py, 'a> = [Option<(&'a str, Bound<'py, PyString>)>; KEY_SLOTS];

struct Loader<'py, 'a> {
    py: Python<'py>,
    stream: &'a Stream<'a>,
    encoded: Option<&'a Source<'a>>,
    anchors: HashMap<NodeId, Bound<'py, PyAny>>,
    keys: Option<KeyCache<'py, 'a>>,
    key_work: Budget,
}

impl<'py, 'a> Loader<'py, 'a> {
    fn all(mut self) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(self.py);
        for doc in self.stream.documents() {
            list.append(self.value(doc.root, Position::Root)?)?;
            self.anchors = HashMap::new();
            self.keys = None;
        }
        Ok(list)
    }

    fn error(&self, message: impl fmt::Display, span: Span) -> PyErr {
        located(message, span, self.encoded)
    }

    fn value(&mut self, id: NodeId, position: Position) -> PyResult<Bound<'py, PyAny>> {
        let node = &self.stream.nodes()[id.index()];
        if let NodeKind::Alias { target, .. } = &node.kind {
            // YAML aliases refer to preceding anchors. Collections enter this cache
            // before their children, including aliases back to the collection itself.
            return Ok(self.anchors[target].clone());
        }

        let tag = match node.tag.as_ref().map(|tag| tag.value.as_ref()) {
            Some("!") if matches!(node.kind, NodeKind::Scalar(_)) => {
                Some(CoreType::Scalar(ScalarType::String))
            }
            None | Some("!") => None,
            Some(tag) => Some(CoreType::from_tag(tag).ok_or_else(|| {
                self.error(format_args!("unsupported YAML tag {tag}"), node.span)
            })?),
        };

        match (&node.kind, tag) {
            (NodeKind::Scalar(scalar), None | Some(CoreType::Scalar(_))) => {
                let kind = if let Some(CoreType::Scalar(kind)) = tag {
                    if !CoreType::Scalar(kind).matches_scalar(&scalar.value) {
                        return Err(self.error("scalar does not match its tag", scalar.span));
                    }
                    kind
                } else if scalar.style == ScalarStyle::Plain {
                    schema::classify(&scalar.value)
                } else {
                    ScalarType::String
                };

                let object = match (position, kind) {
                    (Position::NestedKey, ScalarType::String) => {
                        self.string_key(&scalar.value).into_any()
                    }
                    _ => self.scalar(scalar, kind)?,
                };
                self.remember(id, &object);
                Ok(object)
            }
            (NodeKind::Sequence { items, .. }, None | Some(CoreType::Sequence)) => {
                let list = PyList::empty(self.py);
                self.remember(id, list.as_any());
                for &item in items {
                    list.append(self.value(item, Position::Child)?)?;
                }
                Ok(list.into_any())
            }
            (NodeKind::Mapping { entries, .. }, None | Some(CoreType::Mapping)) => {
                self.mapping(id, entries, position)
            }
            _ => Err(self.error("tag does not match node kind", node.span)),
        }
    }

    fn mapping(
        &mut self,
        id: NodeId,
        entries: &[Entry],
        position: Position,
    ) -> PyResult<Bound<'py, PyAny>> {
        let dict = PyDict::new(self.py);
        self.remember(id, dict.as_any());
        let mut seen_nan = false;
        let mut hashes = BTreeMap::new();
        let mut numeric_keys = 0;

        // Root keys must be unique. Skip them so flat mappings never initialize
        // the cache. Nested mappings often repeat the same field names.
        let key_position = match position {
            Position::Root => Position::Child,
            _ => Position::NestedKey,
        };
        for entry in entries {
            let key_node = &self.stream.nodes()[entry.key.index()];
            let span = key_node.span;
            let target = match &key_node.kind {
                NodeKind::Alias { target, .. } => &self.stream.nodes()[target.index()],
                _ => key_node,
            };
            let NodeKind::Scalar(scalar) = &target.kind else {
                return Err(self.error("collection keys cannot be used in a Python dict", span));
            };

            let key = self.value(entry.key, key_position)?;
            // Scalar keys other than strings and None are numbers (including bool).
            let is_numeric = !key.is_exact_instance_of::<PyString>() && !key.is_none();
            let work = if is_numeric {
                // Distinct numeric hashes can follow overlapping probe sequences.
                // Charge for probing every preceding key, plus scanning integer
                // digits when hashing this key or comparing equal hashes.
                let matches = hashes.entry(key.hash()?).or_insert(0);
                let probes = dict.len() - *matches;
                *matches += 1;
                numeric_keys += 1;
                probes.saturating_add(scalar.value.len().saturating_mul(*matches))
            } else {
                // String and None lookups can also probe preceding numeric keys.
                numeric_keys
            };
            self.key_work
                .try_charge(work)
                .ok_or_else(|| self.error("numeric mapping key work limit exceeded", span))?;

            // Python considers distinct NaN objects unequal. YAML has one NaN key.
            let duplicate_nan = key.cast::<PyFloat>().is_ok_and(|n| n.value().is_nan())
                && std::mem::replace(&mut seen_nan, true);
            if duplicate_nan || dict.contains(&key)? {
                return Err(self.error("duplicate mapping key", span));
            }
            dict.set_item(key, self.value(entry.value, Position::Child)?)?;
        }
        Ok(dict.into_any())
    }

    fn remember(&mut self, id: NodeId, value: &Bound<'py, PyAny>) {
        if self.stream.nodes()[id.index()].anchor.is_some() {
            self.anchors.insert(id, value.clone());
        }
    }

    fn string_key(&mut self, text: &'a str) -> Bound<'py, PyString> {
        // CPython already shares empty and single-byte strings.
        if !(2..=MAX_KEY_BYTES).contains(&text.len()) {
            return PyString::new(self.py, text);
        }

        // Use the length and end bytes to pick one slot. Compare the full
        // decoded key on a hit and let newer field names replace older ones.
        let bytes = text.as_bytes();
        let first = usize::from(bytes[0]);
        let last = usize::from(bytes[bytes.len() - 1]);
        let index = (bytes.len() * 11 + first * 3 + last) % KEY_SLOTS;
        let keys = self
            .keys
            .get_or_insert_with(|| std::array::from_fn(|_| None));
        let slot = &mut keys[index];
        if let Some((previous, value)) = slot
            && *previous == text
        {
            return value.clone();
        }

        let value = PyString::new(self.py, text);
        *slot = Some((text, value.clone()));
        value
    }

    fn scalar(&self, scalar: &Scalar<'_>, kind: ScalarType) -> PyResult<Bound<'py, PyAny>> {
        let text = scalar.value.as_ref();
        Ok(match kind {
            ScalarType::Null => self.py.None().into_bound(self.py),
            ScalarType::Bool => PyBool::new(self.py, text.eq_ignore_ascii_case("true"))
                .to_owned()
                .into_any(),
            ScalarType::String => PyString::new(self.py, text).into_any(),
            ScalarType::Int => {
                // Base zero would reject YAML decimal integers with leading zeros.
                let (digits, base) = schema::radix_digits(text).unwrap_or((text, 10));
                // Short integers can be converted without constructing a Python string.
                // Longer decimals go through int() to preserve Python's digit limit.
                if digits.len() <= 19
                    && let Ok(value) = i64::from_str_radix(digits, base)
                {
                    return Ok(value.into_pyobject(self.py)?.into_any());
                }
                self.py
                    .get_type::<PyInt>()
                    .call1((digits, base))
                    .map_err(|err| self.error(err, scalar.span))?
            }
            ScalarType::Float => {
                let value = if let Some(number) = schema::special_float(text) {
                    number
                } else {
                    let value: f64 = text.parse().expect("classified decimal float");
                    if !value.is_finite() {
                        return Err(self.error("float out of range", scalar.span));
                    }
                    value
                };
                PyFloat::new(self.py, value).into_any()
            }
        })
    }
}

#[cfg(test)]
mod tests;
