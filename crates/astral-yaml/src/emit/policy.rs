use super::flow::FlowWrite;
use super::scalar::{needs_scan, requires_double_quotes};
use crate::CollectionStyle;
use crate::schema::{ScalarType, classify};

/// Presentation of serialized YAML documents.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmitOptions {
    /// Style of nonempty collections.
    pub collection_style: CollectionStyle,
    /// When to double-quote string keys and values.
    pub quoting_style: QuotingStyle,
    /// Indentation of block sequences used as mapping values.
    pub list_indentation: ListIndentation,
}

impl Default for EmitOptions {
    fn default() -> Self {
        Self {
            collection_style: CollectionStyle::Block,
            quoting_style: QuotingStyle::Default,
            list_indentation: ListIndentation::Default,
        }
    }
}

/// Quoting of string keys and values.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum QuotingStyle {
    /// Leave safe single-line strings plain.
    #[default]
    Default,
    /// Double-quote all strings.
    Always,
}

/// Indentation of a block sequence beneath a mapping key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ListIndentation {
    /// Indent the dashes two spaces.
    #[default]
    Default,
    /// Align the dashes with the key.
    MatchParent,
}

impl EmitOptions {
    /// Write a string in the current collection context.
    ///
    /// # Errors
    /// Propagates writer errors.
    #[doc(hidden)]
    #[inline]
    pub fn write_string<E>(
        self,
        output: &mut impl FlowWrite<E>,
        value: &str,
        key: bool,
    ) -> Result<(), E> {
        if self.quoting_style == QuotingStyle::Default && plain(value, self.collection_style, key) {
            output.push_str(value)
        } else {
            output.quote(value)
        }
    }
}

// Bits 1 through 5 correspond to the lengths of potentially typed words
// beginning with this byte. The other bits select syntax checks.
const INITIAL: u8 = 1;
const FLOW: u8 = 1 << 6;
const SPECIAL: u8 = 1 << 7;
const CLASSES: [u8; 256] = {
    let mut classes = [SPECIAL; 256];
    let mut byte = b' ';
    while byte <= b'~' {
        classes[byte as usize] = match byte {
            b'n' | b'N' => (1 << 1) | (1 << 2) | (1 << 4), // n, no, null
            b'o' | b'O' => (1 << 2) | (1 << 3),            // on, off
            b'y' | b'Y' => (1 << 1) | (1 << 3),            // y, yes
            b'f' | b'F' => 1 << 5,                         // false
            b't' | b'T' => 1 << 4,                         // true
            b'a'..=b'z' | b'A'..=b'Z' | b'/' | b'_' | b'$' => 0,
            b',' | b'[' | b']' | b'{' | b'}' | b'?' => FLOW,
            b':' => FLOW | SPECIAL,
            b'#' => SPECIAL,
            _ => INITIAL,
        };
        byte += 1;
    }
    classes
};

/// Whether the default quoting policy emits this string in plain style.
#[inline]
#[must_use]
pub fn plain(value: &str, style: CollectionStyle, key: bool) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    let class = CLASSES[usize::from(first)];
    // Wrapping the length can only select an extra check for a long word.
    let mask = (1 << (bytes.len() % 8)) | INITIAL | FLOW | SPECIAL;
    if class & mask != 0 && !plain_initial(value, style, key) {
        return false;
    }
    if bytes.last().is_some_and(|b| *b <= b' ' || *b == b':') {
        return false;
    }
    if style == CollectionStyle::Block && !needs_scan::<b':', b'#'>(value) {
        return true;
    }
    plain_tail(value, style)
}

#[inline(never)]
fn plain_initial(value: &str, style: CollectionStyle, key: bool) -> bool {
    let bytes = value.as_bytes();
    let first = bytes[0];
    if first.is_ascii_alphabetic() {
        return match value.len() {
            1 => !matches!(first, b'y' | b'Y' | b'n' | b'N'),
            2 => !value.eq_ignore_ascii_case("on") && !value.eq_ignore_ascii_case("no"),
            3 => !value.eq_ignore_ascii_case("yes") && !value.eq_ignore_ascii_case("off"),
            _ => classify(value) == ScalarType::String,
        };
    }
    if first >= 128 {
        return printable(value);
    }
    if first <= b' '
        || first == 127
        || first == b'#'
        || !crate::parser::plain_start(first, bytes.get(1) == Some(&b' '))
    {
        return false;
    }
    if style == CollectionStyle::Flow && CLASSES[usize::from(first)] & FLOW != 0 {
        return false;
    }
    if matches!(value, "-" | "?" | "~" | "=" | "<<")
        || (!key && matches!(value, "---" | "..."))
        || value.starts_with("--- ")
        || value.starts_with("... ")
    {
        return false;
    }
    if matches!(first, b'0'..=b'9' | b'+' | b'-' | b'.') {
        let last = bytes[bytes.len() - 1];
        // A unit suffix rules out numbers. Dates may end in a timezone.
        if first.is_ascii_digit()
            && last.is_ascii_alphabetic()
            && !last.is_ascii_hexdigit()
            && bytes.get(4) != Some(&b'-')
        {
            return true;
        }
        if first == b'.' && bytes.get(1) == Some(&b'/') {
            return true;
        }
        return classify(value) == ScalarType::String && !legacy_scalar(value);
    }
    true
}

fn plain_tail(value: &str, style: CollectionStyle) -> bool {
    let bytes = value.as_bytes();
    let rest = &bytes[1..];
    let mask = if style == CollectionStyle::Block {
        SPECIAL
    } else {
        SPECIAL | FLOW
    };
    for (i, &byte) in rest.iter().enumerate() {
        let class = CLASSES[usize::from(byte)] & mask;
        if class == 0 {
            continue;
        }
        if class & FLOW != 0 {
            return false;
        }
        match byte {
            b':' if bytes.get(i + 2).is_some_and(|b| *b != b' ') => {}
            b'#' if bytes[i] != b' ' => {}
            // Only these UTF-8 leading bytes can introduce a non-ASCII
            // control, line break, noncharacter, or byte-order mark.
            0xc2 | 0xe2 | 0xef if !printable(&value[i + 1..]) => return false,
            128.. => {}
            _ => return false,
        }
    }
    true
}

fn printable(value: &str) -> bool {
    let c = value.chars().next().expect("UTF-8 leading byte");
    !requires_double_quotes(c) && !matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}')
}

// Protect strings from implicit resolution by YAML 1.1 readers. These
// spellings have no bearing on the parser's YAML 1.2 core schema.
fn legacy_scalar(value: &str) -> bool {
    let number = value.strip_prefix(['+', '-']).unwrap_or(value);
    let bytes = number.as_bytes();
    if !bytes
        .first()
        .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
    {
        return false;
    }
    if let Some(digits) = number.strip_prefix("0b") {
        return !digits.is_empty() && digits.bytes().all(|b| matches!(b, b'0' | b'1' | b'_'));
    }
    if let Some(digits) = number.strip_prefix("0x") {
        return !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_');
    }
    if bytes.get(4) == Some(&b'-') && bytes[..4].iter().all(u8::is_ascii_digit) {
        let date = number.split(['T', 't', ' ']).next().unwrap_or(number);
        if let Some((month, day)) = date[5..].split_once('-') {
            return [month, day].iter().all(|part| {
                (1..=2).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit())
            });
        }
    }
    number.contains(['_', ':'])
        && bytes
            .iter()
            .all(|b| b.is_ascii_digit() || b"_:.eE+-".contains(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Collection;
    use crate::emit::layout::{Layout, Position};
    use test_case::test_case;

    /// [Plain style](https://yaml.org/spec/1.2.2/#733-plain-style)
    #[test_case("", false)]
    #[test_case(" lead", false)]
    #[test_case("trail ", false)]
    #[test_case("-", false)]
    #[test_case("?", false)]
    #[test_case(":", false)]
    #[test_case("---", false)]
    #[test_case("...", false)]
    #[test_case("--- x", false)]
    #[test_case("... x", false)]
    #[test_case("a:", false)]
    #[test_case("a\u{85}b", false)]
    #[test_case("\u{feff}abc", false)]
    #[test_case("abc\u{2028}", false)]
    #[test_case("é", true)]
    #[test_case("café", true)]
    #[test_case("a:b", true)]
    #[test_case("a#b", true)]
    #[test_case("on", false)]
    #[test_case("N", false)]
    #[test_case("yes", false)]
    #[test_case("False", false)]
    #[test_case("null", false)]
    #[test_case("0x10", false)]
    #[test_case("1e2", false)]
    #[test_case("2001-12-15", false)]
    #[test_case("2001-1-1T00:00:00Z", false)]
    #[test_case("+0xFF", false)]
    #[test_case("0b10", false)]
    #[test_case("1_000", false)]
    #[test_case("10:20", false)]
    #[test_case("2020-plan", true)]
    #[test_case("100Mi", true)]
    #[test_case("./config", true)]
    fn plain_block_scalar(value: &str, expected: bool) {
        assert_eq!(plain(value, CollectionStyle::Block, false), expected);
    }

    #[test]
    fn ascii_indicators_at_word_boundaries() {
        for length in 1..=24 {
            for index in 0..length {
                for indicator in [": ", " #", "\t", "\n"] {
                    let mut value = "a".repeat(length);
                    value.insert_str(index, indicator);
                    assert!(!plain(&value, CollectionStyle::Block, false));
                }
            }
        }
    }

    #[test_case(CollectionStyle::Block, "---", "---")]
    #[test_case(CollectionStyle::Block, "<<", r#""<<""#)]
    #[test_case(CollectionStyle::Block, "a,b", "a,b")]
    #[test_case(CollectionStyle::Flow, "a,b", r#""a,b""#)]
    #[test_case(CollectionStyle::Flow, "?key", r#""?key""#)]
    fn key_spelling(collection_style: CollectionStyle, key: &str, expected: &str) {
        let options = EmitOptions {
            collection_style,
            ..Default::default()
        };
        let mut output = String::new();
        options
            .write_string::<std::fmt::Error>(&mut output, key, true)
            .unwrap();
        assert_eq!(output, expected);
    }

    #[test]
    fn indentless_sequence() {
        let options = EmitOptions {
            list_indentation: ListIndentation::MatchParent,
            ..EmitOptions::default()
        };
        let layout = Layout::new(Collection::Sequence, Position::AfterKey(2), options, false);
        assert_eq!(layout.indent(), Some(2));
    }
}
