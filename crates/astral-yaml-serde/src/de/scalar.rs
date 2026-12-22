use astral_yaml::schema::{self, Integer, ScalarType};
use std::num::ParseIntError;

type Result<T> = std::result::Result<T, ScalarError>;

pub(crate) enum ScalarError {
    Type(ScalarType),
    Value(&'static str),
}

/// Scalar conversions shared by the document and owned-value deserializers.
#[derive(Clone, Copy)]
pub(crate) struct ResolvedScalar<'a> {
    text: &'a str,
    kind: ScalarType,
}

impl<'a> ResolvedScalar<'a> {
    pub(super) fn new(text: &'a str, kind: ScalarType) -> Self {
        Self { text, kind }
    }

    pub(crate) fn application(text: &'a str) -> Self {
        Self::new(text, schema::classify(text))
    }

    pub(crate) fn is_null(self) -> bool {
        self.kind == ScalarType::Null
    }

    pub(crate) fn unit(self) -> Result<()> {
        if !self.is_null() {
            return Err(ScalarError::Type(self.kind));
        }
        Ok(())
    }

    pub(crate) fn boolean(self) -> Result<bool> {
        if self.kind != ScalarType::Bool {
            return Err(ScalarError::Type(self.kind));
        }
        Ok(matches!(self.text, "true" | "True" | "TRUE"))
    }

    #[inline]
    fn integer_text(self) -> Result<&'a str> {
        if self.kind != ScalarType::Int {
            return Err(ScalarError::Type(self.kind));
        }
        Ok(self.text)
    }

    #[inline]
    pub(super) fn parsed_integer(self) -> Result<Integer> {
        schema::integer(self.integer_text()?).map_err(ScalarError::Value)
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
        parse(digits, radix).map_err(|_| ScalarError::Value("integer out of range"))
    }

    #[allow(clippy::cast_precision_loss)]
    pub(crate) fn float64(self) -> Result<f64> {
        match self.kind {
            ScalarType::Int => Ok(match self.parsed_integer()? {
                // Apply the sign after conversion to preserve negative zero.
                Integer::Signed(value) => -(value.unsigned_abs() as f64),
                Integer::Unsigned(value) => value as f64,
            }),
            ScalarType::Float => schema::float64(self.text).map_err(ScalarError::Value),
            _ => Err(ScalarError::Type(self.kind)),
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
            _ => return Err(ScalarError::Type(self.kind)),
        };
        finite_f32(value, self.kind)
    }
}

// Both deserializers handle explicit infinities and NaNs before narrowing finite numbers.
pub(crate) fn finite_f32(value: f32, kind: ScalarType) -> Result<f32> {
    if value.is_finite() {
        return Ok(value);
    }
    let reason = if kind == ScalarType::Int {
        "integer out of range"
    } else {
        "float out of range"
    };
    Err(ScalarError::Value(reason))
}
