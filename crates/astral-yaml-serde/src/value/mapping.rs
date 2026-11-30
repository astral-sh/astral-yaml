//! YAML mappings and their iterators.

use super::Value;
#[cfg(feature = "preserve_order")]
use indexmap::{IndexMap as Map, map};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
#[cfg(not(feature = "preserve_order"))]
use std::collections::{HashMap as Map, hash_map as map};
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::LazyLock;

/// An owned YAML mapping whose keys and values can be any [`Value`].
///
/// Iteration and serialization order is unspecified by default. Enable
/// `preserve_order` to retain insertion order. Equality always ignores order.
///
/// Deserialization rejects duplicate keys. Inserting or collecting an existing
/// key replaces its value and keeps its original position with `preserve_order`.
///
/// ```
/// use astral_yaml_serde::{Mapping, Value, from_str};
/// use serde::Deserialize;
///
/// #[derive(Deserialize)]
/// struct Config {
///     name: String,
///     options: Mapping,
/// }
///
/// let config: Config = from_str("name: web\noptions: {port: 8080}")?;
/// assert_eq!(config.name, "web");
/// assert_eq!(config.options.get("port").and_then(Value::as_u128), Some(8080));
/// # Ok::<(), astral_yaml_serde::Error>(())
/// ```
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Mapping(Map<Value, Value>);

/// A lookup key supplied as a borrowed [`Value`] or a string slice.
///
/// A string slice is copied into a temporary [`Value::String`].
#[derive(Debug)]
pub struct Key<'a>(Cow<'a, Value>);

impl<'a> From<&'a Value> for Key<'a> {
    fn from(key: &'a Value) -> Self {
        Self(Cow::Borrowed(key))
    }
}

impl From<&str> for Key<'_> {
    fn from(key: &str) -> Self {
        Self(Cow::Owned(Value::String(key.to_owned())))
    }
}

impl Mapping {
    /// Create an empty mapping.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Return the number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Return whether the mapping is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Look up a value by YAML key or string slice.
    #[must_use]
    pub fn get<'a>(&self, key: impl Into<Key<'a>>) -> Option<&Value> {
        self.0.get(key.into().0.as_ref())
    }

    /// Borrow a value mutably by YAML key or string slice.
    pub fn get_mut<'a>(&mut self, key: impl Into<Key<'a>>) -> Option<&mut Value> {
        self.0.get_mut(key.into().0.as_ref())
    }

    /// Insert an entry, returning the previous value if the key already exists.
    pub fn insert(&mut self, key: Value, value: Value) -> Option<Value> {
        self.0.insert(key, value)
    }

    /// Remove an entry, preserving the remaining order with `preserve_order`.
    pub fn remove<'a>(&mut self, key: impl Into<Key<'a>>) -> Option<Value> {
        #[cfg(feature = "preserve_order")]
        return self.0.shift_remove(key.into().0.as_ref());
        #[cfg(not(feature = "preserve_order"))]
        self.0.remove(key.into().0.as_ref())
    }

    /// Iterate over keys and values.
    #[must_use]
    pub fn iter(&self) -> Iter<'_> {
        Iter(self.0.iter())
    }

    /// Iterate over keys and mutable values.
    pub fn iter_mut(&mut self) -> IterMut<'_> {
        IterMut(self.0.iter_mut())
    }
}

impl From<Vec<(Value, Value)>> for Mapping {
    fn from(entries: Vec<(Value, Value)>) -> Self {
        entries.into_iter().collect()
    }
}

impl FromIterator<(Value, Value)> for Mapping {
    fn from_iter<T: IntoIterator<Item = (Value, Value)>>(entries: T) -> Self {
        Self(entries.into_iter().collect())
    }
}

/// An iterator over the entries of a mapping.
#[derive(Debug)]
pub struct Iter<'a>(map::Iter<'a, Value, Value>);

/// An iterator over keys and mutable values of a mapping.
#[derive(Debug)]
pub struct IterMut<'a>(map::IterMut<'a, Value, Value>);

/// An iterator that consumes a mapping.
#[derive(Debug)]
pub struct IntoIter(map::IntoIter<Value, Value>);

macro_rules! impl_iterator {
    ($name:ident $(<$lt:lifetime>)?, $item:ty) => {
        impl $(<$lt>)? Iterator for $name $(<$lt>)? {
            type Item = $item;

            fn next(&mut self) -> Option<Self::Item> {
                self.0.next()
            }

            fn size_hint(&self) -> (usize, Option<usize>) {
                self.0.size_hint()
            }
        }

        impl $(<$lt>)? ExactSizeIterator for $name $(<$lt>)? {}
    };
}

impl_iterator!(Iter<'a>, (&'a Value, &'a Value));
impl_iterator!(IterMut<'a>, (&'a Value, &'a mut Value));
impl_iterator!(IntoIter, (Value, Value));

impl IntoIterator for Mapping {
    type Item = (Value, Value);
    type IntoIter = IntoIter;

    fn into_iter(self) -> Self::IntoIter {
        IntoIter(self.0.into_iter())
    }
}

impl<'a> IntoIterator for &'a Mapping {
    type Item = (&'a Value, &'a Value);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Mapping {
    type Item = (&'a Value, &'a mut Value);
    type IntoIter = IterMut<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl Hash for Mapping {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Hash each pair with the same seed across mappings. Addition makes
        // the result independent of the order in which entries are visited.
        static ENTRIES: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        let mut sum = 0u64;
        for entry in self {
            sum = sum.wrapping_add(ENTRIES.hash_one(entry));
        }
        self.len().hash(state);
        sum.hash(state);
    }
}

impl Serialize for Mapping {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self)
    }
}

impl<'de> Deserialize<'de> for Mapping {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(MappingVisitor)
    }
}

pub(super) struct MappingVisitor;

impl<'de> Visitor<'de> for MappingVisitor {
    type Value = Mapping;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a YAML mapping")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Mapping, A::Error> {
        let mut mapping = Mapping::new();
        while let Some((key, value)) = map.next_entry()? {
            if mapping.insert(key, value).is_some() {
                return Err(A::Error::custom("duplicate mapping key"));
            }
        }
        Ok(mapping)
    }
}
