use std::borrow::Cow;
use std::fmt::Write;

use crate::{Budget, Error, Span, schema};

/// Numeric identities for scalars already classified by the core schema.
#[derive(Debug, Eq, Hash, PartialEq)]
pub(super) enum Number<'a> {
    Integer {
        negative: bool,
        magnitude: Cow<'a, str>,
    },
    Float {
        negative: bool,
        digits: Vec<u8>,
    },
    Infinity {
        negative: bool,
    },
    Nan,
}

impl<'a> Number<'a> {
    pub(super) fn integer(text: &'a str, work: &Budget, span: Span) -> Result<Self, Error> {
        let (digits, radix) =
            schema::radix_digits(text).unwrap_or_else(|| (text.trim_start_matches(['+', '-']), 10));
        let digits = digits.trim_start_matches('0');

        let magnitude = if radix == 10 || digits.is_empty() {
            Cow::Borrowed(digits)
        } else if let Ok(value) = u128::from_str_radix(digits, radix) {
            Cow::Owned(value.to_string())
        } else {
            Cow::Owned(decimal_digits(digits, radix, work, span)?)
        };

        Ok(Self::Integer {
            negative: !digits.is_empty() && text.starts_with('-'),
            magnitude,
        })
    }

    pub(super) fn float(text: &'a str) -> Self {
        let negative = text.starts_with('-');
        if let Some(value) = schema::special_float(text) {
            return if value.is_nan() {
                Self::Nan
            } else {
                Self::Infinity { negative }
            };
        }

        // Strip insignificant zeros and adjust the exponent without rounding
        // the coefficient or expanding a potentially enormous power of ten.
        let unsigned = text.trim_start_matches(['+', '-']);
        let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, ""));
        let mut digits: Vec<_> = mantissa
            .bytes()
            .filter(|&byte| byte != b'.')
            .skip_while(|&byte| byte == b'0')
            .collect();
        if digits.is_empty() {
            return Self::Float {
                negative: false,
                digits,
            };
        }

        let fraction = mantissa.split_once('.').map_or(0, |(_, tail)| tail.len());
        let mut shift = -(fraction as i128);
        while digits.last() == Some(&b'0') {
            digits.pop();
            shift += 1;
        }
        digits.push(b'e');
        append_exponent(&mut digits, exponent, shift);
        Self::Float { negative, digits }
    }
}

/// Convert large octal and hexadecimal magnitudes to decimal in blocks of
/// 18 digits. Multiplying a block by 16 and adding the carry fits in a u64.
fn decimal_digits(digits: &str, radix: u32, work: &Budget, span: Span) -> Result<String, Error> {
    const BASE: u64 = 1_000_000_000_000_000_000;
    let mut blocks = Vec::<u64>::new();
    for digit in digits.chars() {
        work.charge_at(blocks.len(), span, super::WORK_LIMIT)?;
        let mut carry = u64::from(digit.to_digit(radix).expect("classified integer digit"));
        for block in &mut blocks {
            let value = *block * u64::from(radix) + carry;
            *block = value % BASE;
            carry = value / BASE;
        }
        if carry != 0 {
            blocks.push(carry);
        }
    }

    let mut result = blocks.pop().expect("nonzero magnitude").to_string();
    for block in blocks.iter().rev() {
        write!(result, "{block:018}").expect("writing to a string");
    }
    Ok(result)
}

/// Add the decimal point adjustment to an exponent of any length. Store
/// digits least significant first, with one sign extension digit. For example,
/// -2 has a units digit of 8 and all higher digits are 9 (ten's complement).
fn append_exponent(output: &mut Vec<u8>, exponent: &str, mut carry: i128) {
    let sign = if exponent.starts_with('-') { -1 } else { 1 };
    let mut digits = exponent.trim_start_matches(['+', '-']).bytes().rev();
    while digits.len() != 0 || !matches!(carry, 0 | -1) {
        if let Some(digit) = digits.next() {
            carry += sign * i128::from(digit - b'0');
        }
        let digit = u8::try_from(carry.rem_euclid(10)).expect("single decimal digit");
        output.push(b'0' + digit);
        carry = carry.div_euclid(10);
    }

    let extension = if carry == 0 { b'0' } else { b'9' };
    while output.last() == Some(&extension) {
        output.pop();
    }
    output.push(extension);
}

#[cfg(test)]
mod tests {
    use super::Number;
    use crate::{Budget, Span};
    use test_case::test_case;

    // https://yaml.org/spec/1.2.2/#3213-node-comparison
    #[test_case("-000", "0x0")]
    #[test_case("+0011", "0o13")]
    #[test_case("-0011", "-11")]
    #[test_case("0xB", "11")]
    #[test_case(
        "0x100000000000000000000000000000000",
        "340282366920938463463374607431768211456"
    )]
    #[test_case(
        "0o4000000000000000000000000000000000000000000",
        "340282366920938463463374607431768211456"
    )]
    fn equivalent_integers(left: &str, right: &str) {
        let work = Budget::new(1024);
        assert_eq!(
            Number::integer(left, &work, Span::default()).unwrap(),
            Number::integer(right, &work, Span::default()).unwrap(),
        );
    }

    #[test_case("-1", "1")]
    #[test_case("9007199254740992", "9007199254740993")]
    #[test_case(
        "0x100000000000000000000000000000001",
        "340282366920938463463374607431768211456"
    )]
    fn distinct_integers(left: &str, right: &str) {
        let work = Budget::new(1024);
        assert_ne!(
            Number::integer(left, &work, Span::default()).unwrap(),
            Number::integer(right, &work, Span::default()).unwrap(),
        );
    }

    #[test]
    fn large_radix_conversion_is_bounded() {
        let span = Span::new(2, 37).unwrap();
        let error = Number::integer("0x100000000000000000000000000000000", &Budget::new(0), span)
            .unwrap_err();
        insta::assert_snapshot!(error, @"mapping key work limit exceeded at bytes 2..37");
    }

    #[test_case("-0.0", "0e99")]
    #[test_case("1", "+01.000E-000")]
    #[test_case("-.00123", "-1230e-6")]
    #[test_case(".NaN", ".nan")]
    #[test_case(".inf", "+.INF")]
    #[test_case("0.01e+2", "1.")]
    #[test_case("100000000000.", "1e11")]
    #[test_case(
        "1e10000000000000000000000000000000000000000",
        "10e9999999999999999999999999999999999999999"
    )]
    #[test_case(
        "1e-10000000000000000000000000000000000000000",
        ".1e-9999999999999999999999999999999999999999"
    )]
    fn equivalent_floats(left: &str, right: &str) {
        assert_eq!(Number::float(left), Number::float(right));
    }

    #[test_case("1.00000000000000001", "1.0")]
    #[test_case("1e-9999", "0.0")]
    #[test_case("1e9999", ".inf")]
    #[test_case("-.Inf", ".INF")]
    #[test_case("-1.", "1.")]
    #[test_case("1e-1", "1e9")]
    fn distinct_floats(left: &str, right: &str) {
        assert_ne!(Number::float(left), Number::float(right));
    }
}
