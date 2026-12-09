//! Construct Python values directly from the parser's node arena.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use astral_yaml::schema::{self, ScalarType};
use astral_yaml::{
    Budget, Entry, Location, NodeId, NodeKind, ParseOptions, Scalar, Source, Span, Stream,
};
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyByteArray, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString};

use crate::{YAMLError, unicode_text};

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

fn load_error(
    message: impl fmt::Display,
    mut location: Location,
    encoded: Option<&Source<'_>>,
) -> PyErr {
    if let Some(span) = encoded.and_then(|source| source.original_span(location.span)) {
        location.span = span;
    }
    YAMLError::new_err(format!("{message} at {location}"))
}

fn documents<'py>(
    py: Python<'py>,
    text: &str,
    encoded: Option<&Source<'_>>,
    mode: DocumentMode,
) -> PyResult<Bound<'py, PyAny>> {
    let stream = astral_yaml::parse(text)
        .map_err(|error| load_error(error.message, error.location, encoded))?;
    let mut loader = Loader {
        py,
        stream: &stream,
        encoded,
        anchors: HashMap::new(),
        key_work: Budget::new(ParseOptions::default().max_input_bytes),
    };
    match mode {
        DocumentMode::Single => match stream.documents() {
            [] => Ok(py.None().into_bound(py)),
            [doc] => loader.value(doc.root),
            [_, second, ..] => Err(loader.error("expected one YAML document", second.span)),
        },
        DocumentMode::All => Ok(loader.all()?.into_any()),
    }
}

struct Loader<'py, 'a> {
    py: Python<'py>,
    stream: &'a Stream<'a>,
    encoded: Option<&'a Source<'a>>,
    anchors: HashMap<NodeId, Bound<'py, PyAny>>,
    key_work: Budget,
}

impl<'py> Loader<'py, '_> {
    fn all(mut self) -> PyResult<Bound<'py, PyList>> {
        let list = PyList::empty(self.py);
        for doc in self.stream.documents() {
            list.append(self.value(doc.root)?)?;
            self.anchors = HashMap::new();
        }
        Ok(list)
    }

    fn error(&self, message: impl fmt::Display, span: Span) -> PyErr {
        let location = Location::from(span).with_source(self.stream.source());
        load_error(message, location, self.encoded)
    }

    fn value(&mut self, id: NodeId) -> PyResult<Bound<'py, PyAny>> {
        let node = &self.stream.nodes()[id.index()];
        if let Some(tag) = &node.tag
            && !schema::is_core_tag(&tag.value)
        {
            return Err(self.error(
                format_args!("unsupported YAML tag {}", tag.value),
                node.span,
            ));
        }

        match &node.kind {
            NodeKind::Alias { target, .. } => {
                // YAML aliases refer to preceding anchors. Collections enter this cache
                // before their children, including aliases back to the collection itself.
                Ok(self.anchors[target].clone())
            }
            NodeKind::Scalar(scalar) => {
                let object = self.scalar(scalar)?;
                self.remember(id, &object);
                Ok(object)
            }
            NodeKind::Sequence { items, .. } => {
                let list = PyList::empty(self.py);
                self.remember(id, list.as_any());
                for &item in items {
                    list.append(self.value(item)?)?;
                }
                Ok(list.into_any())
            }
            NodeKind::Mapping { entries, .. } => self.mapping(id, entries),
        }
    }

    fn mapping(&mut self, id: NodeId, entries: &[Entry]) -> PyResult<Bound<'py, PyAny>> {
        let dict = PyDict::new(self.py);
        self.remember(id, dict.as_any());
        let mut numeric_keys = 0;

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

            let key = self.value(entry.key)?;
            let is_numeric = matches!(
                scalar.resolved_type,
                ScalarType::Bool | ScalarType::Int | ScalarType::Float
            );
            let work = if is_numeric {
                // Numeric keys have bounded size, but a lookup can probe every
                // preceding key even when their hashes differ.
                numeric_keys += 1;
                dict.len() + 1
            } else {
                // String and None lookups can also probe preceding numeric keys.
                numeric_keys
            };
            self.key_work
                .try_charge(work)
                .ok_or_else(|| self.error("numeric mapping key work limit exceeded", span))?;

            // Only numbers can collide after conversion to Python, e.g. True and 1.
            if is_numeric && dict.contains(&key)? {
                return Err(self.error("duplicate mapping key", span));
            }
            dict.set_item(key, self.value(entry.value)?)?;
        }
        Ok(dict.into_any())
    }

    fn remember(&mut self, id: NodeId, value: &Bound<'py, PyAny>) {
        if self.stream.nodes()[id.index()].anchor.is_some() {
            self.anchors.insert(id, value.clone());
        }
    }

    fn integer(&self, text: &str) -> PyResult<Bound<'py, PyAny>> {
        let (digits, radix) = schema::radix_digits(text).unwrap_or((text, 10));
        if digits.len() <= 19
            && let Ok(small) = i64::from_str_radix(digits, radix)
        {
            return Ok(PyInt::new(self.py, small).into_any());
        }

        // Let Python construct larger integers directly from the validated text.
        let int = self.py.get_type::<PyInt>();
        if radix != 10 {
            return int.call1((digits, radix));
        }

        // Leading zeros count toward Python's decimal digit limit, even when
        // the value fits in the YAML integer range.
        let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
        if !unsigned.starts_with('0') {
            return int.call1((text,));
        }
        let significant = unsigned.trim_start_matches('0');
        if significant.is_empty() {
            return Ok(PyInt::new(self.py, 0).into_any());
        }
        let magnitude = int.call1((significant,))?;
        if text.starts_with('-') {
            magnitude.neg()
        } else {
            Ok(magnitude)
        }
    }

    fn scalar(&self, scalar: &Scalar<'_>) -> PyResult<Bound<'py, PyAny>> {
        let text = scalar.value.as_ref();
        Ok(match scalar.resolved_type {
            ScalarType::Null => self.py.None().into_bound(self.py),
            ScalarType::Bool => PyBool::new(self.py, text.eq_ignore_ascii_case("true"))
                .to_owned()
                .into_any(),
            ScalarType::String => PyString::new(self.py, text).into_any(),
            ScalarType::Int => self.integer(text)?,
            ScalarType::Float => {
                let value = schema::float64(text).expect("parser checked float range");
                PyFloat::new(self.py, value).into_any()
            }
        })
    }
}

#[cfg(test)]
mod tests;
