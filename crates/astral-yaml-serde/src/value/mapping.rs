use super::Value;
use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::ops::{Deref, DerefMut};
use std::sync::LazyLock;
use std::{fmt, slice, vec};

/// An owned YAML mapping whose keys and values can be any [`Value`].
///
/// Entries are stored and serialized in input order. Use the underlying
/// vector to edit entries by position. Equality ignores entry order and
/// counts repeated entries individually. YAML serialization rejects duplicate keys.
///
/// For key-based lookup, deserialize into a map such as
/// [`HashMap<Value, Value>`](std::collections::HashMap).
///
/// ```
/// use astral_yaml_serde::{Mapping, from_str};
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
/// let (key, value) = &config.options[0];
/// assert_eq!(key.as_str(), Some("port"));
/// assert_eq!(value.as_u128(), Some(8080));
/// # Ok::<(), astral_yaml_serde::Error>(())
/// ```
#[derive(Clone, Debug, Default, Eq)]
pub struct Mapping(Vec<(Value, Value)>);

impl Deref for Mapping {
    type Target = Vec<(Value, Value)>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Mapping {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl From<Vec<(Value, Value)>> for Mapping {
    fn from(entries: Vec<(Value, Value)>) -> Self {
        Self(entries)
    }
}

impl FromIterator<(Value, Value)> for Mapping {
    fn from_iter<T: IntoIterator<Item = (Value, Value)>>(entries: T) -> Self {
        Self(entries.into_iter().collect())
    }
}

impl IntoIterator for Mapping {
    type Item = (Value, Value);
    type IntoIter = vec::IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a Mapping {
    type Item = &'a (Value, Value);
    type IntoIter = slice::Iter<'a, (Value, Value)>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut Mapping {
    type Item = &'a mut (Value, Value);
    type IntoIter = slice::IterMut<'a, (Value, Value)>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl PartialEq for Mapping {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }

        let mut remaining: Vec<_> = other.iter().collect();

        // Consume one matching entry per iteration. Searching in reverse
        // lets swap_remove pop entries when the mappings share their order.
        for entry in self.iter().rev() {
            let Some(index) = remaining.iter().rposition(|candidate| *candidate == entry) else {
                return false;
            };
            remaining.swap_remove(index);
        }

        true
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
        serializer.collect_map(self.into_iter().map(|(key, value)| (key, value)))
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
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry()? {
            entries.push(entry);
        }
        Ok(Mapping(entries))
    }
}
