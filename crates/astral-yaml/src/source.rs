use crate::{Error, Location, ParseOptions, Position, SourceMap, Span, Stream};
use std::borrow::Cow;

/// YAML text with LF line endings.
#[derive(Debug)]
pub struct Normalized<'a> {
    /// Borrowed when the source already uses LF.
    pub text: Cow<'a, str>,
    /// The first replaced break, at its byte offset in both versions.
    pub first_cr: Option<usize>,
}

/// Normalize YAML physical line breaks to LF. LF-only text is borrowed.
///
/// Parse the returned text to obtain spans relative to the normalized input.
#[must_use]
pub fn normalize_line_endings(source: &str) -> Normalized<'_> {
    let Some((first, rest)) = source.split_once('\r') else {
        return Normalized {
            text: Cow::Borrowed(source),
            first_cr: None,
        };
    };
    let mut normalized = String::with_capacity(source.len());
    normalized.push_str(first);
    for segment in rest.split('\r') {
        normalized.push('\n');
        normalized.push_str(segment.strip_prefix('\n').unwrap_or(segment));
    }
    Normalized {
        text: Cow::Owned(normalized),
        first_cr: Some(first.len()),
    }
}

/// An encoding recognized by YAML 1.2's byte-pattern detection rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Encoding {
    /// UTF-8, also the default for empty input.
    Utf8,
    /// UTF-16 with the high byte of each code unit first.
    Utf16Be,
    /// UTF-16 with the low byte of each code unit first.
    Utf16Le,
    /// UTF-32 with the most significant byte first.
    Utf32Be,
    /// UTF-32 with the least significant byte first.
    Utf32Le,
}

impl Encoding {
    /// Encode the supplied text, borrowing its bytes for UTF-8.
    ///
    /// To include a byte order mark, start the text with U+FEFF.
    #[must_use]
    pub fn encode(self, text: &str) -> Cow<'_, [u8]> {
        let utf16 = text.encode_utf16();
        let utf32 = text.chars().map(u32::from);
        let bytes = match self {
            Self::Utf8 => return Cow::Borrowed(text.as_bytes()),
            Self::Utf16Be => utf16.flat_map(u16::to_be_bytes).collect(),
            Self::Utf16Le => utf16.flat_map(u16::to_le_bytes).collect(),
            Self::Utf32Be => utf32.flat_map(u32::to_be_bytes).collect(),
            Self::Utf32Le => utf32.flat_map(u32::to_le_bytes).collect(),
        };
        Cow::Owned(bytes)
    }

    fn detect(bytes: &[u8]) -> Self {
        match bytes {
            [0, 0, 0xfe, 0xff, ..] | [0, 0, 0, _, ..] => Self::Utf32Be,
            [0xff, 0xfe, 0, 0, ..] | [_, 0, 0, 0, ..] => Self::Utf32Le,
            [0xfe, 0xff, ..] | [0, _, ..] => Self::Utf16Be,
            [0xff, 0xfe, ..] | [_, 0, ..] => Self::Utf16Le,
            _ => Self::Utf8,
        }
    }

    fn encoded_len(self, text: &str) -> usize {
        match self {
            Self::Utf8 => text.len(),
            Self::Utf16Be | Self::Utf16Le => text.encode_utf16().count() * 2,
            Self::Utf32Be | Self::Utf32Le => text.chars().count() * 4,
        }
    }

    pub(crate) fn original_span(self, before: &str, text: &str) -> Span {
        let start = self.encoded_len(before);
        Span {
            start,
            end: start + self.encoded_len(text),
        }
    }
}

/// YAML input decoded to UTF-8.
///
/// UTF-8 input is borrowed. UTF-16 and UTF-32 input is decoded into an owned
/// string, which parsed scalars can borrow. Parser spans refer to [`Self::text`].
/// Use [`Self::original_span`] to map them back to the encoded input.
#[derive(Clone, Debug)]
pub struct Source<'bytes> {
    bytes: &'bytes [u8],
    text: Cow<'bytes, str>,
    encoding: Encoding,
}

/// Decodes the input with the same byte limit as [`Source::from_bytes`].
impl<'input> TryFrom<&'input [u8]> for Source<'input> {
    type Error = Error;

    fn try_from(bytes: &'input [u8]) -> Result<Self, Self::Error> {
        Self::from_bytes(bytes)
    }
}

impl<'bytes> Source<'bytes> {
    /// Decode UTF-8, UTF-16, or UTF-32 input, with or without a byte order mark.
    /// Without a byte order mark, the first character must be ASCII.
    ///
    /// # Errors
    /// Returns an error if the input is malformed or exceeds the default size limit.
    /// Decoding errors use offsets in the original bytes and positions in the
    /// decoded text.
    pub fn from_bytes(bytes: &'bytes [u8]) -> Result<Self, Error> {
        Self::with_limit(bytes, ParseOptions::default().max_input_bytes)
    }

    /// Decode `bytes`, limiting both the encoded and decoded lengths to `max_bytes`.
    ///
    /// # Errors
    /// Returns an error if the input is malformed or either length exceeds `max_bytes`.
    /// Decoding errors use offsets in the original bytes and positions in the
    /// decoded text.
    pub fn with_limit(bytes: &'bytes [u8], max_bytes: usize) -> Result<Self, Error> {
        enum CodeUnit {
            Utf16,
            Utf32,
        }

        if bytes.len() > max_bytes {
            return Err(decoding_error(0, 0, "input byte limit exceeded", ""));
        }

        let encoding = Encoding::detect(bytes);
        let unit = match encoding {
            Encoding::Utf16Be | Encoding::Utf16Le => CodeUnit::Utf16,
            Encoding::Utf32Be | Encoding::Utf32Le => CodeUnit::Utf32,
            Encoding::Utf8 => {
                let text = std::str::from_utf8(bytes).map_err(|error| utf8_error(bytes, error))?;

                if let Some(first) = text.chars().next() {
                    check_initial_character(first, first.len_utf8())?;
                }

                return Ok(Self {
                    bytes,
                    text: Cow::Borrowed(text),
                    encoding,
                });
            }
        };

        let mut text = String::with_capacity(bytes.len());
        let mut offset = 0;

        while offset < bytes.len() {
            let start = offset;
            let error = |start, end, message| decoding_error(start, end, message, &text);
            let c = match unit {
                CodeUnit::Utf16 => {
                    let first = utf16_word(bytes, offset, encoding, &text)?;
                    offset += 2;
                    let value = if (0xd800..=0xdbff).contains(&first) {
                        let low = utf16_word(bytes, offset, encoding, &text)?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return Err(error(start, offset + 2, "invalid UTF-16 surrogate pair"));
                        }
                        offset += 2;
                        0x10000 + (u32::from(first - 0xd800) << 10) + u32::from(low - 0xdc00)
                    } else {
                        u32::from(first)
                    };

                    char::from_u32(value)
                        .ok_or_else(|| error(start, offset, "unpaired UTF-16 surrogate"))?
                }
                CodeUnit::Utf32 => {
                    let Some(chunk) = bytes.get(offset..offset + 4) else {
                        return Err(error(offset, bytes.len(), "truncated UTF-32 code point"));
                    };

                    let array = [chunk[0], chunk[1], chunk[2], chunk[3]];
                    let value = if encoding == Encoding::Utf32Be {
                        u32::from_be_bytes(array)
                    } else {
                        u32::from_le_bytes(array)
                    };
                    offset += 4;
                    char::from_u32(value)
                        .ok_or_else(|| error(start, offset, "invalid UTF-32 code point"))?
                }
            };

            if start == 0 {
                check_initial_character(c, offset)?;
            }

            if text.len() + c.len_utf8() > max_bytes {
                return Err(error(start, offset, "decoded byte limit exceeded"));
            }

            text.push(c);
        }

        Ok(Self {
            bytes,
            text: Cow::Owned(text),
            encoding,
        })
    }

    /// The UTF-8 text used by the parser, including any leading byte order mark.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Build a reusable map for the decoded text and the original encoding.
    #[must_use]
    pub fn source_map(&self) -> SourceMap<'_> {
        SourceMap::with_encoding(&self.text, Some(self.encoding))
    }

    /// The original bytes before decoding, including any byte order mark.
    #[must_use]
    pub fn bytes(&self) -> &'bytes [u8] {
        self.bytes
    }

    /// The encoding detected from the original byte pattern.
    #[must_use]
    pub const fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Parse the decoded text. Spans, including error spans, use UTF-8 byte offsets.
    ///
    /// # Errors
    /// Returns an error if the YAML is invalid or a parser resource limit is exceeded.
    pub fn parse(&self) -> Result<Stream<'_>, Error> {
        crate::parse(&self.text)
    }

    /// Map a span in the decoded text to the original encoded bytes.
    ///
    /// Returns `None` for out-of-bounds offsets or offsets that split a UTF-8 character.
    /// For UTF-16 and UTF-32, this scans the text through the end of the span.
    #[must_use]
    pub fn original_span(&self, span: Span) -> Option<Span> {
        let before = self.text.get(..span.start)?;
        let content = self.text.get(span.start..span.end)?;

        Some(self.encoding.original_span(before, content))
    }
}

/// Whether this character at the start of an encoded YAML stream needs a preceding BOM.
#[must_use]
pub fn requires_bom(first: char) -> bool {
    !first.is_ascii() && first != '\u{feff}'
}

fn check_initial_character(first: char, end: usize) -> Result<(), Error> {
    if requires_bom(first) {
        return Err(decoding_error(
            0,
            end,
            "non-ASCII stream start requires a byte order mark",
            "",
        ));
    }
    Ok(())
}

fn utf16_word(bytes: &[u8], offset: usize, encoding: Encoding, prefix: &str) -> Result<u16, Error> {
    let chunk = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| decoding_error(offset, bytes.len(), "truncated UTF-16 code unit", prefix))?;
    let array = [chunk[0], chunk[1]];
    Ok(if encoding == Encoding::Utf16Be {
        u16::from_be_bytes(array)
    } else {
        u16::from_le_bytes(array)
    })
}

fn decoding_error(start: usize, end: usize, message: &'static str, decoded_prefix: &str) -> Error {
    Error {
        message,
        location: Location {
            span: Span { start, end },
            position: Some(Position::after(decoded_prefix)),
        },
    }
}

fn utf8_error(bytes: &[u8], error: std::str::Utf8Error) -> Error {
    let start = error.valid_up_to();
    let prefix = std::str::from_utf8(&bytes[..start]).expect("valid UTF-8 prefix");
    let end = error.error_len().map_or(bytes.len(), |len| start + len);
    decoding_error(start, end, "invalid UTF-8", prefix)
}
