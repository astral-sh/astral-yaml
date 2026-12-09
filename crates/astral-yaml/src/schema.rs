//! [YAML 1.2 core schema](https://yaml.org/spec/1.2.2/#103-core-schema).

use crate::{Collection, ScalarStyle};

/// The core-schema type of a scalar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarType {
    /// A null spelling, including the empty plain scalar and `~`.
    Null,
    /// A core-schema spelling of `true` or `false`.
    Bool,
    /// A decimal, octal, or hexadecimal integer.
    Int,
    /// A floating-point spelling, including infinity and NaN.
    Float,
    /// Text that does not match another core-schema type.
    String,
}

impl ScalarType {
    #[inline]
    fn check_range(self, text: &str) -> Result<Self, ScalarError> {
        match self {
            // Even in hexadecimal, 32 digits fit in a u128. Negative integers
            // are decimal, so they also fit in an i128 at this length.
            Self::Int if text.len() > 32 && !integer_in_range(text) => {
                return Err(ScalarError::OutOfRange("integer out of range"));
            }
            Self::Float if float_may_overflow(text) => {
                float64(text).map_err(ScalarError::OutOfRange)?;
            }
            _ => {}
        }
        Ok(self)
    }
}

// Compare the digits directly so resolution doesn't have to build a wide
// integer that the caller may never need. The spelling is already known.
#[cold]
fn integer_in_range(text: &str) -> bool {
    const I128_MIN_MAGNITUDE: &str = "170141183460469231731687303715884105728";
    const U128_MAX: &str = "340282366920938463463374607431768211455";

    if let Some((digits, radix)) = radix_digits(text) {
        let digits = digits.trim_start_matches('0');
        if radix == 16 {
            return digits.len() <= 32;
        }
        // 42 octal digits take 126 bits, leaving two for the leading digit.
        return digits.len() < 43 || (digits.len() == 43 && digits.as_bytes()[0] <= b'3');
    }

    let (digits, limit) = if let Some(digits) = text.strip_prefix('-') {
        (digits, I128_MIN_MAGNITUDE)
    } else {
        (text.strip_prefix('+').unwrap_or(text), U128_MAX)
    };
    if digits.len() < limit.len() {
        return true;
    }

    // Only leading zeros can precede a full-width magnitude.
    let (padding, magnitude) = digits.split_at(digits.len() - limit.len());
    padding.bytes().all(|byte| byte == b'0') && magnitude <= limit
}

// Even 308 nines fit in an f64. Count each mantissa byte as a digit and
// allow a positive exponent to add that many more. Always use the real
// conversion for long inputs, even when the exponent is negative.
#[inline(never)]
fn float_may_overflow(text: &str) -> bool {
    const MAX_DIGITS: usize = f64::MAX_10_EXP as usize;
    if text.len() > MAX_DIGITS {
        return true;
    }
    let Some((mantissa, exponent)) = text.split_once(['e', 'E']) else {
        return false;
    };
    !exponent.starts_with('-')
        && exponent.parse::<usize>().unwrap_or(usize::MAX) > MAX_DIGITS - mantissa.len()
}

/// A core-schema integer represented as an `i128` or `u128`.
///
/// The sign of zero is preserved for conversion to floating point. Mapping
/// keys compare both representations of zero as equal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Integer {
    /// A signed integer. YAML uses this variant for a leading minus sign, including `-0`.
    Signed(i128),
    /// An unsigned integer. YAML uses this variant for integers without a minus sign.
    Unsigned(u128),
}

/// Convert a resolved core-schema integer to its native representation.
///
/// Call this after classifying the scalar as [`ScalarType::Int`].
///
/// # Errors
/// Returns an error if the integer cannot be represented as an `i128` or `u128`.
#[inline]
pub fn integer(value: &str) -> Result<Integer, &'static str> {
    let number = if value.starts_with('-') {
        value.parse().map(Integer::Signed)
    } else {
        let (digits, radix) = integer_parts(value);
        u128::from_str_radix(digits, radix).map(Integer::Unsigned)
    };
    number.map_err(|_| "integer out of range")
}

/// A node type defined by the YAML 1.2 core schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoreType {
    /// A scalar with a core-schema type.
    Scalar(ScalarType),
    /// An ordered sequence of nodes.
    Sequence,
    /// A mapping of keys to values.
    Mapping,
}

impl CoreType {
    /// Returns whether this explicit tag can be applied to a collection of this kind.
    #[must_use]
    pub fn matches_collection(self, kind: Collection) -> bool {
        matches!(
            (self, kind),
            (Self::Sequence, Collection::Sequence) | (Self::Mapping, Collection::Mapping)
        )
    }

    /// Whether a scalar with this tag can represent the given text.
    #[must_use]
    pub fn matches_scalar(self, value: &str) -> bool {
        self.resolve_scalar(value).is_ok()
    }

    /// Resolve decoded text under an explicit core tag.
    ///
    /// # Errors
    /// Rejects collection tags, mismatched spellings, and numeric overflow.
    pub fn resolve_scalar(self, value: &str) -> Result<ScalarType, ScalarError> {
        let Self::Scalar(kind) = self else {
            return Err(ScalarError::WrongKind);
        };
        let matches = match kind {
            ScalarType::String => true,
            ScalarType::Float => {
                matches!(classify(value), ScalarType::Float | ScalarType::Int)
                    && radix_digits(value).is_none()
            }
            _ => classify(value) == kind,
        };
        if !matches {
            return Err(ScalarError::WrongSpelling);
        }
        kind.check_range(value)
    }

    /// Looks up an expanded core tag, such as `tag:yaml.org,2002:str`.
    #[must_use]
    pub fn from_tag(tag: &str) -> Option<Self> {
        match tag {
            "tag:yaml.org,2002:str" => Some(Self::Scalar(ScalarType::String)),
            "tag:yaml.org,2002:null" => Some(Self::Scalar(ScalarType::Null)),
            "tag:yaml.org,2002:bool" => Some(Self::Scalar(ScalarType::Bool)),
            "tag:yaml.org,2002:int" => Some(Self::Scalar(ScalarType::Int)),
            "tag:yaml.org,2002:float" => Some(Self::Scalar(ScalarType::Float)),
            "tag:yaml.org,2002:seq" => Some(Self::Sequence),
            "tag:yaml.org,2002:map" => Some(Self::Mapping),
            _ => None,
        }
    }
}

/// Returns whether an expanded tag is a core tag or the non-specific `!` tag.
#[must_use]
pub fn is_core_tag(tag: &str) -> bool {
    tag == "!" || CoreType::from_tag(tag).is_some()
}

/// Resolve decoded scalar text using its presentation and optional expanded tag.
///
/// Only untagged plain scalars have an implicit type determined by their text.
/// The non-specific `!` tag and application tags preserve the text as a string.
///
/// # Errors
/// Returns an error if an explicit core tag expects a collection or the scalar
/// text does not match the declared type or exceeds its numeric range.
pub fn resolve_scalar(
    value: &str,
    style: ScalarStyle,
    tag: Option<&str>,
) -> Result<ScalarType, &'static str> {
    resolve(value, style, tag).map_err(ScalarError::message)
}

#[inline]
pub(crate) fn resolve(
    value: &str,
    style: ScalarStyle,
    tag: Option<&str>,
) -> Result<ScalarType, ScalarError> {
    match tag {
        Some(tag) => match CoreType::from_tag(tag) {
            Some(core) => core.resolve_scalar(value),
            None => Ok(ScalarType::String),
        },
        None if style == ScalarStyle::Plain => classify(value).check_range(value),
        None => Ok(ScalarType::String),
    }
}

pub(crate) const TAG_KIND_MISMATCH: &str = "tag does not match node kind";

#[doc(hidden)]
pub const DUPLICATE_TAG: &str = "a YAML node cannot have multiple tags";

/// Why an explicit core tag cannot be applied to a scalar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScalarError {
    /// The tag requires a sequence or mapping.
    WrongKind,
    /// The text does not match the declared type.
    WrongSpelling,
    /// The spelling is valid but the number is outside the supported range.
    OutOfRange(&'static str),
}

impl ScalarError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::WrongKind => TAG_KIND_MISMATCH,
            Self::WrongSpelling => "scalar does not match its tag",
            Self::OutOfRange(message) => message,
        }
    }
}

/// Classifies a plain, untagged scalar without imposing machine numeric limits.
#[must_use]
#[inline]
pub fn classify(value: &str) -> ScalarType {
    match value.as_bytes().first() {
        None => ScalarType::Null,
        Some(b'~' | b'n' | b'N') if matches!(value, "~" | "null" | "Null" | "NULL") => {
            ScalarType::Null
        }
        Some(b't' | b'T' | b'f' | b'F')
            if matches!(
                value,
                "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
            ) =>
        {
            ScalarType::Bool
        }
        Some(b'+' | b'-' | b'.' | b'0'..=b'9') => classify_number(value),
        _ => ScalarType::String,
    }
}

/// Return the digits and base for conversion with `from_str_radix`.
/// Decimal integers retain their sign and any leading zeros.
#[must_use]
#[inline]
pub fn integer_parts(value: &str) -> (&str, u32) {
    radix_digits(value).unwrap_or((value, 10))
}

/// Split the digits and base of an integer with a YAML radix prefix.
#[must_use]
pub fn radix_digits(value: &str) -> Option<(&str, u32)> {
    if let Some(digits) = value.strip_prefix("0x") {
        Some((digits, 16))
    } else {
        value.strip_prefix("0o").map(|digits| (digits, 8))
    }
}

/// Resolve the core schema's non-finite floating-point spellings.
#[must_use]
pub fn special_float(value: &str) -> Option<f64> {
    match value {
        ".nan" | ".NaN" | ".NAN" => Some(f64::NAN),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => Some(f64::INFINITY),
        "-.inf" | "-.Inf" | "-.INF" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// Convert a resolved decimal integer or float to `f64`.
///
/// Call this after resolving the scalar type. Only the YAML spellings of
/// infinity and NaN are accepted as non-finite values.
///
/// # Errors
/// Returns an error for invalid decimal text or a finite number that overflows `f64`.
pub fn float64(value: &str) -> Result<f64, &'static str> {
    if let Some(number) = special_float(value) {
        return Ok(number);
    }
    let number: f64 = value.parse().map_err(|_| "invalid float")?;
    if !number.is_finite() {
        return Err("float out of range");
    }
    Ok(number)
}

fn classify_number(value: &str) -> ScalarType {
    if let Some((digits, radix)) = radix_digits(value) {
        return if !digits.is_empty() && digits.bytes().all(|byte| char::from(byte).is_digit(radix))
        {
            ScalarType::Int
        } else {
            ScalarType::String
        };
    }

    // Scan each run of decimal digits once. A dot or exponent after the
    // integer part can still make this a float.
    let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value).as_bytes();
    let whole = decimal_digits(unsigned);
    let mut rest = &unsigned[whole..];
    if rest.is_empty() {
        return if whole == 0 {
            ScalarType::String
        } else {
            ScalarType::Int
        };
    }

    if let Some(fraction) = rest.strip_prefix(b".") {
        let digits = decimal_digits(fraction);
        if whole == 0 && digits == 0 {
            return if special_float(value).is_some() {
                ScalarType::Float
            } else {
                ScalarType::String
            };
        }
        rest = &fraction[digits..];
    } else if whole == 0 {
        return ScalarType::String;
    }

    match rest {
        [] => ScalarType::Float,
        [b'e' | b'E', exponent @ ..] => {
            let digits = match exponent {
                [b'+' | b'-', digits @ ..] => digits,
                _ => exponent,
            };
            if !digits.is_empty() && digits.iter().all(u8::is_ascii_digit) {
                ScalarType::Float
            } else {
                ScalarType::String
            }
        }
        _ => ScalarType::String,
    }
}

fn decimal_digits(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count()
}

#[cfg(test)]
mod tests {
    use super::{ScalarType, classify};

    // https://yaml.org/spec/1.2.2/#1032-tag-resolution
    #[test]
    fn core_schema() {
        for (kind, values) in [
            (ScalarType::Null, &["", "~", "null", "Null", "NULL"][..]),
            (
                ScalarType::Bool,
                &["true", "True", "TRUE", "false", "False", "FALSE"],
            ),
            (
                ScalarType::Int,
                &[
                    "0",
                    "-12",
                    "+1",
                    "012",
                    "0xFF",
                    "0x1e2",
                    "0o77",
                    "99999999999999999999999",
                ],
            ),
            (
                ScalarType::Float,
                &[
                    "1.2", "1.", ".5", "-.5", "1e2", "1.E-2", "+.INF", "-.inf", ".NaN",
                ],
            ),
            (
                ScalarType::String,
                &[
                    "+",
                    "-",
                    "+true",
                    "-null",
                    "yes",
                    "on",
                    "No",
                    "2001-01-01",
                    "1:20",
                    "0b11",
                    "1_000",
                    "+0x1",
                    "0o8",
                    "0x",
                    ".",
                    "+e1",
                    ".e1",
                    "1e",
                    "1e+",
                    "1e1e2",
                    "1.2.3",
                    "-.nan",
                    "１２",
                    "Truee",
                    "NULLl",
                ],
            ),
        ] {
            for value in values {
                assert_eq!(classify(value), kind, "{value:?}");
            }
        }
    }
}
