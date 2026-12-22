use crate::Error;
use astral_yaml::Span;
use astral_yaml::schema::{self, Integer, ScalarType};
use serde::de::{Error as _, Expected};
use std::num::ParseIntError;

type Result<T> = std::result::Result<T, Error>;

/// Scalar conversions shared by the document and owned-value deserializers.
#[derive(Clone, Copy)]
pub(crate) struct ResolvedScalar<'a> {
    text: &'a str,
    kind: ScalarType,
    span: Option<Span>,
}

impl<'a> ResolvedScalar<'a> {
    pub(super) fn new(text: &'a str, kind: ScalarType, span: Option<Span>) -> Self {
        Self { text, kind, span }
    }

    pub(crate) fn application(text: &'a str) -> Self {
        Self::new(text, schema::classify(text), None)
    }

    pub(crate) fn is_null(self) -> bool {
        self.kind == ScalarType::Null
    }

    #[cold]
    fn invalid_type(self, expected: &dyn Expected) -> Error {
        Error::invalid_type(super::unexpected_scalar(self.kind), expected).located(self.span)
    }

    #[cold]
    fn invalid_value(self, reason: &'static str, expected: &dyn Expected) -> Error {
        super::invalid_value(reason, expected).located(self.span)
    }

    pub(crate) fn unit(self, expected: &dyn Expected) -> Result<()> {
        if !self.is_null() {
            return Err(self.invalid_type(expected));
        }
        Ok(())
    }

    pub(crate) fn boolean(self, expected: &dyn Expected) -> Result<bool> {
        if self.kind != ScalarType::Bool {
            return Err(self.invalid_type(expected));
        }
        Ok(matches!(self.text, "true" | "True" | "TRUE"))
    }

    #[inline]
    fn integer_text(self, expected: &dyn Expected) -> Result<&'a str> {
        if self.kind != ScalarType::Int {
            return Err(self.invalid_type(expected));
        }
        Ok(self.text)
    }

    #[inline]
    pub(super) fn parsed_integer(self, expected: &dyn Expected) -> Result<Integer> {
        schema::integer(self.integer_text(expected)?)
            .map_err(|message| self.invalid_value(message, expected))
    }

    pub(crate) fn integer<T>(
        self,
        parse: impl FnOnce(&str, u32) -> std::result::Result<T, ParseIntError>,
        expected: &dyn Expected,
    ) -> Result<T> {
        let text = self.integer_text(expected)?;
        let (digits, radix) = schema::integer_parts(text);
        // Unsigned targets accept YAML negative zero.
        let digits = digits
            .strip_prefix('-')
            .filter(|n| n.bytes().all(|b| b == b'0'))
            .unwrap_or(digits);
        parse(digits, radix).map_err(|_| self.invalid_value("integer out of range", expected))
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn float64(self, expected: &dyn Expected) -> Result<f64> {
        match self.kind {
            ScalarType::Int => Ok(match self.parsed_integer(expected)? {
                // Apply the sign after conversion to preserve negative zero.
                Integer::Signed(value) => -(value.unsigned_abs() as f64),
                Integer::Unsigned(value) => value as f64,
            }),
            ScalarType::Float => {
                schema::float64(self.text).map_err(|message| self.invalid_value(message, expected))
            }
            _ => Err(self.invalid_type(expected)),
        }
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    pub(crate) fn float32(self, expected: &dyn Expected) -> Result<f32> {
        // Convert directly to f32 to avoid double rounding through f64.
        let value = match self.kind {
            ScalarType::Int => match self.parsed_integer(expected)? {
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
            _ => return Err(self.invalid_type(expected)),
        };
        if !value.is_finite() {
            let reason = if self.kind == ScalarType::Int {
                "integer out of range"
            } else {
                "float out of range"
            };
            return Err(self.invalid_value(reason, expected));
        }

        Ok(value)
    }
}
