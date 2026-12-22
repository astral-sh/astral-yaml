use super::Value;
use crate::{Error, commented, de, spanned, tagged};
use astral_yaml::Budget;
use astral_yaml::schema::{Integer, ScalarType};
use serde::de::value::{
    BorrowedStrDeserializer, MapAccessDeserializer, MapDeserializer, SeqDeserializer,
};
use serde::de::{
    DeserializeSeed, EnumAccess, Error as _, Expected, IntoDeserializer, Unexpected, Visitor,
};
use serde::{Deserializer, forward_to_deserialize_any};
use std::iter;

impl<'de> IntoDeserializer<'de, Error> for &'de Value {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self::Deserializer {
        self
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ValueDeserializer<'budget, 'de> {
    value: &'de Value,
    budget: Option<&'budget Budget>,
    depth: usize,
    application_scalar: bool,
}

impl Value {
    #[cold]
    fn invalid_type(&self, expected: &dyn Expected) -> Error {
        let unexpected = match self {
            Self::Null => de::unexpected_scalar(ScalarType::Null),
            Self::Bool(_) => de::unexpected_scalar(ScalarType::Bool),
            Self::Integer(_) | Self::Unsigned(_) => de::unexpected_scalar(ScalarType::Int),
            Self::Float(_) => de::unexpected_scalar(ScalarType::Float),
            Self::String(_) => de::unexpected_scalar(ScalarType::String),
            Self::Sequence(_) => Unexpected::Seq,
            Self::Mapping(_) => Unexpected::Other("mapping"),
            Self::Tagged(_) => Unexpected::Other("tagged value"),
        };
        Error::invalid_type(unexpected, expected)
    }

    pub(crate) fn deserializer<'budget, 'de>(
        &'de self,
        budget: Option<&'budget Budget>,
    ) -> ValueDeserializer<'budget, 'de> {
        ValueDeserializer {
            value: self,
            budget,
            depth: 0,
            application_scalar: false,
        }
    }
}

impl<'de> IntoDeserializer<'de, Error> for ValueDeserializer<'_, 'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self::Deserializer {
        self
    }
}

// Check depth and charge any supplied budget once per Serde call.
macro_rules! deserialize {
    (
        $de:ident, $visitor:ident;
        any: $($any:ident)*;
        $($method:ident($($arg:ident: $ty:ty),*) => $body:expr),+ $(,)?
    ) => {
        impl<'de> Deserializer<'de> for &'de Value {
            type Error = Error;

            $(
                fn $method<V: Visitor<'de>>(self, $($arg: $ty,)* visitor: V) -> Result<V::Value, Error> {
                    self.deserializer(None).$method($($arg,)* visitor)
                }
            )+

            forward_to_deserialize_any! { $($any)* }
        }

        impl<'de> Deserializer<'de> for ValueDeserializer<'_, 'de> {
            type Error = Error;

            $(
                fn $method<V: Visitor<'de>>($de, $($arg: $ty,)* $visitor: V) -> Result<V::Value, Error> {
                    de::charge_visit($de.depth, $de.budget)?;
                    $body
                }
            )+

            forward_to_deserialize_any! { $($any)* }
        }
    };
}

deserialize! {
    self, visitor;
    any: char str string seq tuple tuple_struct identifier;

    deserialize_any() => self.visit_any(visitor),
    deserialize_bool() => match self.application_scalar() {
        Some(scalar) => {
            let value = scalar.boolean(&visitor)?;
            visitor.visit_bool(value)
        }
        None => self.visit_any(visitor),
    },
    deserialize_unit() => self.visit_unit(visitor),
    deserialize_unit_struct(_name: &'static str) => self.visit_unit(visitor),
    deserialize_i8() => self.visit_integer(visitor, i8::from_str_radix, Visitor::visit_i8),
    deserialize_i16() => self.visit_integer(visitor, i16::from_str_radix, Visitor::visit_i16),
    deserialize_i32() => self.visit_integer(visitor, i32::from_str_radix, Visitor::visit_i32),
    deserialize_i64() => self.visit_integer(visitor, i64::from_str_radix, Visitor::visit_i64),
    deserialize_i128() => self.visit_integer(visitor, i128::from_str_radix, Visitor::visit_i128),
    deserialize_u8() => self.visit_integer(visitor, u8::from_str_radix, Visitor::visit_u8),
    deserialize_u16() => self.visit_integer(visitor, u16::from_str_radix, Visitor::visit_u16),
    deserialize_u32() => self.visit_integer(visitor, u32::from_str_radix, Visitor::visit_u32),
    deserialize_u64() => self.visit_integer(visitor, u64::from_str_radix, Visitor::visit_u64),
    deserialize_u128() => self.visit_integer(visitor, u128::from_str_radix, Visitor::visit_u128),
    deserialize_f32() => self.visit_f32(visitor),
    deserialize_f64() => self.visit_f64(visitor),
    deserialize_bytes() => self.visit_bytes(visitor),
    deserialize_byte_buf() => self.visit_bytes(visitor),
    deserialize_option() => self.visit_option(visitor),
    deserialize_newtype_struct(name: &'static str) => self.visit_newtype_struct(name, visitor),
    deserialize_map() => self.visit_map(visitor),
    deserialize_struct(_name: &'static str, _fields: &'static [&'static str]) =>
        self.visit_map(visitor),
    deserialize_enum(name: &'static str, variants: &'static [&'static str]) =>
        self.visit_enum(name, variants, visitor),
    deserialize_ignored_any() => visitor.visit_unit(),
}

impl<'de> ValueDeserializer<'_, 'de> {
    fn child(self, value: &'de Value) -> Self {
        Self {
            value,
            depth: self.depth + 1,
            ..self
        }
    }

    fn application_scalar(self) -> Option<de::ResolvedScalar<'de>> {
        match self.value {
            Value::String(text) if self.application_scalar => {
                Some(de::ResolvedScalar::application(text))
            }
            _ => None,
        }
    }

    fn visit_integer<T: TryFrom<i128> + TryFrom<u128>, V: Visitor<'de>>(
        self,
        visitor: V,
        parse: impl FnOnce(&str, u32) -> Result<T, std::num::ParseIntError>,
        visit: impl FnOnce(V, T) -> Result<V::Value, Error>,
    ) -> Result<V::Value, Error> {
        if let Some(scalar) = self.application_scalar() {
            let number = scalar.integer(parse, &visitor)?;
            return visit(visitor, number);
        }

        let converted = match self.value {
            Value::Integer(value) => T::try_from(*value).ok(),
            Value::Unsigned(value) => T::try_from(*value).ok(),
            _ => return Err(self.value.invalid_type(&visitor)),
        };
        let number =
            converted.ok_or_else(|| de::invalid_value("integer out of range", &visitor))?;
        visit(visitor, number)
    }

    fn visit_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if let Some(scalar) = self.application_scalar() {
            scalar.unit(&visitor)?;
            return visitor.visit_unit();
        }

        self.visit_any(visitor)
    }

    fn visit_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::Null => visitor.visit_unit(),
            Value::Bool(value) => visitor.visit_bool(*value),
            Value::Integer(value) => de::visit_integer(Integer::Signed(*value), visitor),
            Value::Unsigned(value) => de::visit_integer(Integer::Unsigned(*value), visitor),
            Value::Float(value) => visitor.visit_f64(*value),
            Value::String(value) => visitor.visit_borrowed_str(value),
            Value::Sequence(items) => {
                SeqDeserializer::new(items.iter().map(|item| self.child(item)))
                    .deserialize_any(visitor)
            }
            Value::Mapping(entries) => de::mapping::visit(self, entries, visitor),
            Value::Tagged(tagged) => {
                // A tag and its payload belong to the same YAML node. In a
                // manually built tree, each additional tag adds a level.
                let value = &tagged.value;
                let payload = if matches!(value, Value::Tagged(_)) {
                    self.child(value)
                } else {
                    Self {
                        value,
                        application_scalar: matches!(value, Value::String(_))
                            && !tagged::is_core_tag(&tagged.tag),
                        ..self
                    }
                };
                visitor.visit_enum(variant(&tagged.tag, payload))
            }
        }
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn visit_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if let Some(scalar) = self.application_scalar() {
            let number = scalar.float32(&visitor)?;
            return visitor.visit_f32(number);
        }

        let number = match self.value {
            Value::Integer(value) => *value as f32,
            Value::Unsigned(value) => *value as f32,
            Value::Float(value) => *value as f32,
            _ => return Err(self.value.invalid_type(&visitor)),
        };
        if number.is_infinite() {
            match self.value.as_f64() {
                Some(value) if value.is_infinite() => {}
                Some(_) => return Err(de::invalid_value("float out of range", &visitor)),
                None => return Err(de::invalid_value("integer out of range", &visitor)),
            }
        }
        visitor.visit_f32(number)
    }

    #[allow(clippy::cast_precision_loss)]
    fn visit_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if let Some(scalar) = self.application_scalar() {
            let number = scalar.float64(&visitor)?;
            return visitor.visit_f64(number);
        }

        let number = match self.value {
            Value::Integer(value) => *value as f64,
            Value::Unsigned(value) => *value as f64,
            Value::Float(value) => *value,
            _ => return Err(self.value.invalid_type(&visitor)),
        };
        visitor.visit_f64(number)
    }

    fn visit_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.value {
            Value::String(value) => visitor.visit_borrowed_bytes(value.as_bytes()),
            _ => self.visit_any(visitor),
        }
    }

    fn visit_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if matches!(self.value, Value::Null)
            || self
                .application_scalar()
                .is_some_and(de::ResolvedScalar::is_null)
        {
            visitor.visit_none()
        } else {
            visitor.visit_some(self.child(self.value))
        }
    }

    fn visit_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        match name {
            super::NAME => self.visit_any(visitor),
            tagged::NAME if matches!(self.value, Value::Tagged(_)) => self.visit_any(visitor),
            tagged::NAME => Err(Error::new("expected an explicit YAML tag")),
            spanned::NAME | commented::NAME => {
                Err(Error::new("a YAML value has no source metadata"))
            }
            _ => visitor.visit_newtype_struct(self.child(self.value)),
        }
    }

    fn visit_map<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        if !matches!(self.value, Value::Mapping(_)) {
            return Err(self.value.invalid_type(&visitor));
        }
        self.visit_any(visitor)
    }

    fn visit_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        if let Value::String(tag) = self.value {
            return BorrowedStrDeserializer::new(tag).deserialize_enum(name, variants, visitor);
        }

        let Some(entries) = self.value.as_mapping() else {
            return Err(self.value.invalid_type(&de::EnumExpected(&visitor)));
        };
        let [(key, value)] = entries else {
            return Err(Error::invalid_length(
                entries.len(),
                &de::EnumExpected(&visitor),
            ));
        };
        let Value::String(tag) = key else {
            return Err(key.invalid_type(&"a variant name"));
        };

        visitor.visit_enum(variant(tag, self.child(value)))
    }
}

impl<'de> de::mapping::DeserializeEntry<'de, &'de (Value, Value)> for ValueDeserializer<'_, 'de> {
    fn key<S: DeserializeSeed<'de>>(
        self,
        entry: &'de (Value, Value),
        _: usize,
        seed: S,
    ) -> Result<S::Value, Error> {
        seed.deserialize(self.child(&entry.0))
    }

    fn value<S: DeserializeSeed<'de>>(
        self,
        entry: &'de (Value, Value),
        _: usize,
        seed: S,
    ) -> Result<S::Value, Error> {
        seed.deserialize(self.child(&entry.1))
    }
}

fn variant<'de>(
    name: &'de str,
    payload: ValueDeserializer<'_, 'de>,
) -> impl EnumAccess<'de, Error = Error> {
    let name = BorrowedStrDeserializer::new(name);
    MapAccessDeserializer::new(MapDeserializer::new(iter::once((name, payload))))
}

#[cfg(test)]
mod tests {
    use crate::{Value, from_str};
    use astral_yaml::Budget;
    use serde::Deserialize;

    #[test]
    fn each_value_in_a_tagged_mapping_costs_one_visit() {
        let value = from_str::<Value>("{key: !Tag [one, two]}").unwrap();
        let budget = Budget::new(6);
        Value::deserialize(value.deserializer(Some(&budget))).unwrap();
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn enum_payloads_share_the_budget() {
        #[derive(Debug, Deserialize)]
        enum Choice {
            Unit(()),
        }

        let value = from_str::<Value>("{Unit: null}").unwrap();
        let budget = Budget::new(1);
        let error = Choice::deserialize(value.deserializer(Some(&budget))).unwrap_err();
        insta::assert_snapshot!(error, @"deserialization resource limit exceeded");
    }
}
