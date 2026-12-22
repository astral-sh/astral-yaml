use crate::Error;
use astral_yaml::Span;
use astral_yaml::schema::{self, Integer, ScalarType};
use serde::de::{Error as _, Expected};
use std::num::ParseIntError;

type Result<T> = std::result::Result<T, Error>;

/// Scalar conversions shared by the document and owned-value deserializers.
#[derive(Clone, Copy)]
pub(crate) struct ResolvedScalar<'input, 'visitor> {
    text: &'input str,
    kind: ScalarType,
    span: Option<Span>,
    expected: &'visitor dyn Expected,
}

impl<'input, 'visitor> ResolvedScalar<'input, 'visitor> {
    pub(super) fn new(
        text: &'input str,
        kind: ScalarType,
        span: Option<Span>,
        expected: &'visitor dyn Expected,
    ) -> Self {
        Self {
            text,
            kind,
            span,
            expected,
        }
    }

    pub(crate) fn application(text: &'input str, expected: &'visitor dyn Expected) -> Self {
        Self::new(text, schema::classify(text), None, expected)
    }

    pub(crate) fn is_null(self) -> bool {
        self.kind == ScalarType::Null
    }

    #[cold]
    fn invalid_type(self) -> Error {
        Error::invalid_type(super::unexpected_scalar(self.kind), self.expected).located(self.span)
    }

    #[cold]
    fn invalid_value(self, reason: &'static str) -> Error {
        super::invalid_value(reason, self.expected).located(self.span)
    }

    pub(crate) fn unit(self) -> Result<()> {
        if !self.is_null() {
            return Err(self.invalid_type());
        }
        Ok(())
    }

    pub(crate) fn boolean(self) -> Result<bool> {
        if self.kind != ScalarType::Bool {
            return Err(self.invalid_type());
        }
        Ok(matches!(self.text, "true" | "True" | "TRUE"))
    }

    pub(super) fn character(self) -> Result<char> {
        let mut chars = self.text.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) => Ok(c),
            (None, _) => Err(self.invalid_value("empty string")),
            (Some(_), Some(_)) => Err(self.invalid_value("string with multiple characters")),
        }
    }

    #[inline]
    fn integer_text(self) -> Result<&'input str> {
        if self.kind != ScalarType::Int {
            return Err(self.invalid_type());
        }
        Ok(self.text)
    }

    #[inline]
    pub(super) fn parsed_integer(self) -> Result<Integer> {
        schema::integer(self.integer_text()?).map_err(|message| self.invalid_value(message))
    }

    pub(crate) fn integer<T>(
        self,
        parse: impl FnOnce(&str, u32) -> std::result::Result<T, ParseIntError>,
    ) -> Result<T> {
        let text = self.integer_text()?;
        let (digits, radix) = schema::integer_parts(text);
        // Unsigned targets accept YAML negative zero.
        let digits = digits
            .strip_prefix('-')
            .filter(|n| n.bytes().all(|b| b == b'0'))
            .unwrap_or(digits);
        parse(digits, radix).map_err(|_| self.invalid_value("integer out of range"))
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn float64(self) -> Result<f64> {
        match self.kind {
            ScalarType::Int => Ok(match self.parsed_integer()? {
                // Apply the sign after conversion to preserve negative zero.
                Integer::Signed(value) => -(value.unsigned_abs() as f64),
                Integer::Unsigned(value) => value as f64,
            }),
            ScalarType::Float => {
                schema::float64(self.text).map_err(|message| self.invalid_value(message))
            }
            _ => Err(self.invalid_type()),
        }
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub(crate) fn float32(self) -> Result<f32> {
        // Convert directly to f32 to avoid double rounding through f64.
        let value = match self.kind {
            ScalarType::Int => match self.parsed_integer()? {
                Integer::Signed(value) => -(value.unsigned_abs() as f32),
                Integer::Unsigned(value) => value as f32,
            },
            ScalarType::Float => {
                if let Some(number) = schema::special_float(self.text) {
                    return Ok(number as f32);
                }
                self.text
                    .parse::<f32>()
                    .expect("a resolved decimal float has a valid spelling")
            }
            _ => return Err(self.invalid_type()),
        };
        finite_f32(value, self.kind, self.expected).map_err(|error| error.located(self.span))
    }
}

// Both deserializers handle explicit infinities and NaNs before narrowing finite numbers.
pub(crate) fn finite_f32(value: f32, kind: ScalarType, expected: &dyn Expected) -> Result<f32> {
    if value.is_finite() {
        return Ok(value);
    }
    let reason = if kind == ScalarType::Int {
        "integer out of range"
    } else {
        "float out of range"
    };
    Err(super::invalid_value(reason, expected))
}
