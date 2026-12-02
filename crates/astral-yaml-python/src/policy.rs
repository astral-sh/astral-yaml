//! Python options for the shared YAML serialization policy.

use std::convert::Infallible;

use astral_yaml::CollectionStyle;
use astral_yaml::emit::{ListIndentation, QuotingStyle, SerializationPolicy as Policy};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyString;

// Wrap the core enums so we can implement PyO3's conversion traits locally.
#[derive(Clone, Copy, Debug)]
struct Style<T>(T);

macro_rules! style {
    ($field:ident, $ty:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        impl<'a, 'py> FromPyObject<'a, 'py> for Style<$ty> {
            type Error = PyErr;

            fn extract(obj: Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
                match obj.extract::<&str>()? {
                    $($name => Ok(Self($ty::$variant)),)+
                    _ => Err(PyValueError::new_err(format!(
                        "{} must be {}",
                        stringify!($field),
                        [$(concat!("'", $name, "'")),+].join(" or "),
                    ))),
                }
            }
        }

        impl<'py> IntoPyObject<'py> for Style<$ty> {
            type Target = PyString;
            type Output = Bound<'py, PyString>;
            type Error = Infallible;

            fn into_pyobject(self, py: Python<'py>) -> Result<Self::Output, Self::Error> {
                let name = match self.0 {
                    $($ty::$variant => $name,)+
                };
                name.into_pyobject(py)
            }
        }
    };
}

style!(collection_style, CollectionStyle { Block => "block", Flow => "flow" });
style!(quoting_style, QuotingStyle { Default => "default", Always => "always" });
style!(list_indentation, ListIndentation { Default => "default", MatchParent => "match_parent" });

/// Presentation of YAML documents written by dump and dumps.
#[pyclass(frozen, get_all, module = "astral_yaml")]
#[derive(Debug)]
pub(super) struct SerializationPolicy {
    collection_style: Style<CollectionStyle>,
    quoting_style: Style<QuotingStyle>,
    list_indentation: Style<ListIndentation>,
}

#[pymethods]
impl SerializationPolicy {
    #[new]
    #[pyo3(
        signature = (*,
            collection_style = Style(Policy::default().collection_style),
            quoting_style = Style(Policy::default().quoting_style),
            list_indentation = Style(Policy::default().list_indentation),
        ),
        text_signature = "(*, collection_style='block', quoting_style='default', list_indentation='default')"
    )]
    fn new(
        collection_style: Style<CollectionStyle>,
        quoting_style: Style<QuotingStyle>,
        list_indentation: Style<ListIndentation>,
    ) -> Self {
        Self {
            collection_style,
            quoting_style,
            list_indentation,
        }
    }
}

impl From<&SerializationPolicy> for Policy {
    fn from(policy: &SerializationPolicy) -> Self {
        Self {
            collection_style: policy.collection_style.0,
            quoting_style: policy.quoting_style.0,
            list_indentation: policy.list_indentation.0,
        }
    }
}
