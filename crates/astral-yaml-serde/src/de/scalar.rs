use crate::Error;
use astral_yaml::Span;
use astral_yaml::schema::{self, Integer, ScalarType};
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

    pub(crate) fn unit(self) -> Result<()> {
        if !self.is_null() {
            return Err(Error::at("expected null", self.span));
        }
        Ok(())
    }

    pub(crate) fn boolean(self) -> Result<bool> {
        if self.kind != ScalarType::Bool {
            return Err(Error::at("expected a boolean", self.span));
        }
        Ok(matches!(self.text, "true" | "True" | "TRUE"))
    }

    #[inline]
    fn integer_text(self) -> Result<&'a str> {
        if self.kind != ScalarType::Int {
            return Err(Error::at("expected an integer", self.span));
        }
        Ok(self.text)
    }

    #[inline]
    pub(super) fn parsed_integer(self) -> Result<Integer> {
        schema::integer(self.integer_text()?).map_err(|message| Error::at(message, self.span))
    }

    pub(crate) fn integer<T>(
        self,
        parse: impl FnOnce(&str, u32) -> std::result::Result<T, ParseIntError>,
    ) -> Result<T> {
        let text = self.integer_text()?;
        let (digits, radix) = schema::radix_digits(text).unwrap_or((text, 10));
        // Unsigned targets accept YAML negative zero.
        let digits = digits
            .strip_prefix('-')
            .filter(|n| n.bytes().all(|b| b == b'0'))
            .unwrap_or(digits);
        parse(digits, radix).map_err(|_| Error::at("integer out of range", self.span))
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
                schema::float64(self.text).map_err(|message| Error::at(message, self.span))
            }
            _ => Err(Error::at("expected a number", self.span)),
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
            _ => return Err(Error::at("expected a number", self.span)),
        };
        if !value.is_finite() {
            return Err(Error::at("float out of range", self.span));
        }

        Ok(value)
    }
}
