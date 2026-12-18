use crate::{Tagged, tagged::is_core_tag};
use serde::de::{EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::ser;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;
use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::mem::discriminant;
use std::sync::LazyLock;

mod de;

pub(crate) const NAME: &str = "$astral_yaml::Value";

/// An owned YAML value that can be read and written through Serde.
///
/// Pass `&Value` to [`Deserialize::deserialize`] to decode a Rust type from the
/// stored values, with borrowing supported. The tree lacks original scalar
/// spellings and source metadata. Ordinary enums use string names and
/// single-entry mappings. Mapping entries are passed to the destination in
/// order, including duplicates in manually built values.
///
/// Deserializing from `&Value` enforces the document deserializer's
/// [depth limit](crate::from_str) without imposing a work budget.
///
/// Explicit core tags resolve through the YAML 1.2 core schema. Application
/// tags retain their expanded name and decoded scalar text, so `!Port 080`
/// contains `"080"`. Deserializing [`Tagged<T>`] from either the source or
/// `&Value` interprets this text using the requested payload type.
///
/// Serde's `flatten` and untagged-enum buffers cannot capture application tags.
/// Alias expansion is bounded by the deserializer's depth and resource limits.
///
/// Mapping equality ignores entry order. Signed and unsigned integers compare
/// by value, and all NaNs compare equal.
///
/// ```
/// use astral_yaml_serde::{Value, from_str, to_string};
/// use serde::Deserialize;
///
/// let mut ports: Value = from_str("[80, 443]")?;
/// if let Some(items) = ports.as_sequence_mut() {
///     assert_eq!(u16::deserialize(&items[0])?, 80);
///     items.push(Value::Unsigned(8080));
/// }
/// assert_eq!(to_string(&ports)?, "- 80\n- 443\n- 8080\n");
/// assert_eq!(Vec::<u16>::deserialize(&ports)?, [80, 443, 8080]);
/// # Ok::<(), astral_yaml_serde::Error>(())
/// ```
#[derive(Clone, Debug, Default, Serialize)]
#[serde(untagged)]
pub enum Value {
    /// A YAML null.
    #[default]
    Null,
    /// A YAML boolean.
    Bool(bool),
    /// A signed YAML integer.
    Integer(i128),
    /// An unsigned YAML integer.
    Unsigned(u128),
    /// A YAML floating-point number, including infinities and NaN.
    Float(f64),
    /// A decoded YAML string.
    String(String),
    /// An ordered sequence of values.
    Sequence(Vec<Self>),
    /// Mapping entries in input order. Both keys and values can be any YAML value.
    ///
    /// YAML serialization rejects duplicate keys.
    Mapping(#[serde(serialize_with = "serialize_mapping")] Vec<(Self, Self)>),
    /// A value with an explicit application tag.
    ///
    /// The payload must be a string, sequence, or mapping. YAML serialization
    /// rejects an invalid tag or a payload of any other type.
    Tagged(#[serde(serialize_with = "serialize_tagged")] Box<Tagged<Self>>),
}

impl Value {
    /// Return the boolean value, if this is a boolean.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }

    /// Return the string contents, if this is a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    /// Return the integer if it fits in an `i128`.
    #[must_use]
    pub fn as_i128(&self) -> Option<i128> {
        match self {
            Self::Integer(value) => Some(*value),
            Self::Unsigned(value) => i128::try_from(*value).ok(),
            _ => None,
        }
    }

    /// Return the integer if it fits in a `u128`.
    #[must_use]
    pub fn as_u128(&self) -> Option<u128> {
        match self {
            Self::Integer(value) => u128::try_from(*value).ok(),
            Self::Unsigned(value) => Some(*value),
            _ => None,
        }
    }

    /// Return the floating-point value, if this is a float.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }

    /// Return the sequence items as a slice.
    #[must_use]
    pub fn as_sequence(&self) -> Option<&[Self]> {
        match self {
            Self::Sequence(items) => Some(items),
            _ => None,
        }
    }

    /// Return the sequence's item vector for modification.
    #[must_use]
    pub fn as_sequence_mut(&mut self) -> Option<&mut Vec<Self>> {
        match self {
            Self::Sequence(items) => Some(items),
            _ => None,
        }
    }

    /// Return the mapping's entries in order.
    #[must_use]
    pub fn as_mapping(&self) -> Option<&[(Self, Self)]> {
        match self {
            Self::Mapping(entries) => Some(entries),
            _ => None,
        }
    }

    /// Return the mapping's entry vector for modification.
    #[must_use]
    pub fn as_mapping_mut(&mut self) -> Option<&mut Vec<(Self, Self)>> {
        match self {
            Self::Mapping(entries) => Some(entries),
            _ => None,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Null, Self::Null) => true,
            (Self::Bool(left), Self::Bool(right)) => left == right,
            (Self::Integer(left), Self::Integer(right)) => left == right,
            (Self::Unsigned(left), Self::Unsigned(right)) => left == right,
            (Self::Integer(signed), Self::Unsigned(unsigned))
            | (Self::Unsigned(unsigned), Self::Integer(signed)) => {
                u128::try_from(*signed).ok() == Some(*unsigned)
            }
            (Self::Float(left), Self::Float(right)) => {
                left == right || (left.is_nan() && right.is_nan())
            }
            (Self::String(left), Self::String(right)) => left == right,
            (Self::Sequence(left), Self::Sequence(right)) => left == right,
            (Self::Mapping(left), Self::Mapping(right)) => mapping_eq(left, right),
            (Self::Tagged(left), Self::Tagged(right)) => left == right,
            _ => false,
        }
    }
}

fn mapping_eq(left: &[(Value, Value)], right: &[(Value, Value)]) -> bool {
    const SMALL: usize = 32;

    if left.len() != right.len() {
        return false;
    }

    // Track matches in small mappings without allocating or hashing entries.
    if left.len() <= SMALL {
        let mut indices: [usize; SMALL] = std::array::from_fn(|i| i);
        for (start, entry) in left.iter().enumerate() {
            let remaining = &mut indices[start..right.len()];
            let Some(index) = remaining.iter().position(|&i| entry == &right[i]) else {
                return false;
            };
            remaining.swap(0, index);
        }
        return true;
    }

    // Equal entries in the same order need no indexing.
    let Some(index) = left.iter().zip(right).position(|(a, b)| a != b) else {
        return true;
    };
    let left = &left[index..];
    let right = &right[index..];
    if left.len() == 1 {
        return false;
    }

    // Manually constructed mappings may repeat keys and even entire entries.
    let mut remaining = HashMap::with_capacity(right.len());
    for entry in right {
        *remaining.entry(entry).or_insert(0usize) += 1;
    }
    for entry in left {
        let Some(count) = remaining.get_mut(entry) else {
            return false;
        };
        if *count == 0 {
            return false;
        }
        *count -= 1;
    }
    true
}

impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Nonnegative signed integers compare equal to their unsigned counterparts.
        if let Self::Integer(value) = self
            && let Ok(unsigned) = u128::try_from(*value)
        {
            Self::Unsigned(unsigned).hash(state);
            return;
        }

        discriminant(self).hash(state);
        match self {
            Self::Null => {}
            Self::Bool(value) => value.hash(state),
            Self::Integer(value) => value.hash(state),
            Self::Unsigned(value) => value.hash(state),
            Self::Float(value) => {
                let bits = if value.is_nan() {
                    f64::NAN.to_bits()
                } else if *value == 0.0 {
                    0
                } else {
                    value.to_bits()
                };
                bits.hash(state);
            }
            Self::String(value) => value.hash(state),
            Self::Sequence(items) => items.hash(state),
            Self::Mapping(entries) => {
                // Hash each pair with the same seed across mappings. Addition makes
                // the result independent of the order in which entries are visited.
                static ENTRIES: LazyLock<RandomState> = LazyLock::new(RandomState::new);
                let mut sum = 0u64;
                for entry in entries {
                    sum = sum.wrapping_add(ENTRIES.hash_one(entry));
                }
                entries.len().hash(state);
                sum.hash(state);
            }
            Self::Tagged(tagged) => tagged.hash(state),
        }
    }
}

// Keep the recursive mapping frame out of scalar serialization.
#[inline(never)]
fn serialize_mapping<S: Serializer>(
    entries: &[(Value, Value)],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    // String entries can bypass the recursive Value dispatch.
    struct Item<'a>(&'a Value);

    impl Serialize for Item<'_> {
        #[expect(clippy::inline_always, reason = "Keep strings in the mapping loop")]
        #[inline(always)]
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            if let Value::String(text) = self.0 {
                serializer.serialize_str(text)
            } else {
                self.0.serialize(serializer)
            }
        }
    }

    serializer.collect_map(entries.iter().map(|(key, value)| (Item(key), Item(value))))
}

fn serialize_tagged<S: Serializer>(
    tagged: &Tagged<Value>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if is_core_tag(&tagged.tag) {
        return Err(ser::Error::custom("expected an application YAML tag"));
    }
    if !matches!(
        tagged.value,
        Value::String(_) | Value::Sequence(_) | Value::Mapping(_)
    ) {
        return Err(ser::Error::custom(
            "a tagged YAML value requires a string, sequence, or mapping payload",
        ));
    }
    tagged.serialize(serializer)
}

impl<'de> Deserialize<'de> for Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct(NAME, ValueVisitor)
    }
}

fn collection<T, E>(
    size_hint: Option<usize>,
    mut next: impl FnMut() -> Result<Option<T>, E>,
) -> Result<Vec<T>, E> {
    let mut values = if let Some(len) = size_hint {
        // Bound preallocation when an external deserializer supplies an untrusted hint.
        const MAX_BYTES: usize = 1024 * 1024;
        Vec::with_capacity(len.min(MAX_BYTES / size_of::<T>()))
    } else {
        // A streaming collection has no length yet. Keep the first few
        // items on the stack so short collections allocate exactly once.
        let Some(first) = next()? else {
            return Ok(Vec::new());
        };
        let Some(second) = next()? else {
            return Ok(vec![first]);
        };
        let Some(third) = next()? else {
            return Ok(vec![first, second]);
        };
        let Some(fourth) = next()? else {
            return Ok(vec![first, second, third]);
        };
        vec![first, second, third, fourth]
    };
    while let Some(value) = next()? {
        values.push(value);
    }
    Ok(values)
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a YAML value")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Integer(value.into()))
    }

    fn visit_i128<E>(self, value: i128) -> Result<Value, E> {
        Ok(Value::Integer(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Unsigned(value.into()))
    }

    fn visit_u128<E>(self, value: u128) -> Result<Value, E> {
        Ok(Value::Unsigned(value))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Value::Float(value))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Value, E> {
        Ok(Value::String(value))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Value, A::Error> {
        collection(sequence.size_hint(), || sequence.next_element()).map(Value::Sequence)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        collection(map.size_hint(), || map.next_entry()).map(Value::Mapping)
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<Value, A::Error> {
        let (tag, payload) = data.variant::<String>()?;
        let value = payload.newtype_variant()?;
        Ok(Value::Tagged(Box::new(Tagged { tag, value })))
    }
}
