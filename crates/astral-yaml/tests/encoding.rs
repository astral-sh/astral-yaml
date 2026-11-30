use test_case::{test_case, test_matrix};

use astral_yaml::{Encoding, Position, Source, Span};

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        Encoding::Utf32Be => text
            .chars()
            .flat_map(|c| u32::from(c).to_be_bytes())
            .collect(),
        Encoding::Utf32Le => text
            .chars()
            .flat_map(|c| u32::from(c).to_le_bytes())
            .collect(),
    }
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_matrix(
    [Encoding::Utf8, Encoding::Utf16Be, Encoding::Utf16Le, Encoding::Utf32Be, Encoding::Utf32Le],
    [" ", "\u{feff}"]
)]
fn encodings_and_original_spans(encoding: Encoding, prefix: &str) {
    let text = format!("{prefix}é: '🌍 é' # café\n");
    let bytes = encode(&text, encoding);
    let source: Source<'_> = bytes.as_slice().try_into().unwrap();
    assert_eq!(source.text(), text);
    assert_eq!(source.encoding(), encoding);
    assert_eq!(source.bytes(), bytes);

    let stream = source.parse().unwrap();
    let map = source.source_map();

    let spans = stream
        .nodes()
        .iter()
        .map(|n| n.span)
        .chain(stream.comments().iter().map(|c| c.span))
        .chain(stream.byte_order_marks().iter().copied());
    for span in spans {
        let decoded_text = span.slice(&text).unwrap();
        let original = map.range(span).unwrap().original_span().unwrap();
        assert_eq!(
            original.slice_bytes(&bytes).unwrap(),
            encode(decoded_text, encoding)
        );
    }

    let inside = text.find('🌍').unwrap() + 1;
    assert!(map.range(Span::new(0, inside).unwrap()).is_none());
    assert!(
        source
            .original_span(Span::new(inside, inside).unwrap())
            .is_none()
    );
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_case(Encoding::Utf8)]
#[test_case(Encoding::Utf16Be)]
#[test_case(Encoding::Utf16Le)]
#[test_case(Encoding::Utf32Be)]
#[test_case(Encoding::Utf32Le)]
fn a_non_ascii_initial_character_needs_a_bom(encoding: Encoding) {
    let bytes = encode("éx", encoding);
    let error = Source::from_bytes(&bytes).unwrap_err();
    assert_eq!(
        error.location.span.slice_bytes(&bytes).unwrap(),
        encode("é", encoding)
    );
    assert_eq!(
        error.message,
        "non-ASCII stream start requires a byte order mark"
    );
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test]
fn invalid_encodings_and_limits() {
    for bytes in [
        &[0xef, 0xbb][..],
        &[0xff, 0xfe, 1],
        &[0xfe, 0xff, 0xd8, 0],
        &[0xff, 0xfe, 0, 0xdc],
        &[0, 0, 0xfe, 0xff, 0],
        &[0xff, 0xfe, 0, 0, 0, 0xd8, 0, 0],
    ] {
        let error = Source::try_from(bytes).unwrap_err();
        assert!(error.location.span.slice_bytes(bytes).is_some());
    }

    assert!(Source::with_limit(b"abc", 2).is_err());
    assert!(Source::with_limit(&[0xfe, 0xff], 2).is_err());

    assert_eq!(Source::from_bytes(b"").unwrap().text(), "");
    assert!(Source::from_bytes(b"[").unwrap().parse().is_err());
}

// https://yaml.org/spec/1.2.2/#52-character-encodings
#[test_case(Encoding::Utf8, &[0xff]; "invalid UTF-8")]
#[test_case(Encoding::Utf16Le, &[0, 0xd8, b'x', 0]; "invalid UTF-16 surrogate pair")]
#[test_case(Encoding::Utf16Be, &[0xd8, 0, 0]; "truncated UTF-16 trail unit")]
#[test_case(Encoding::Utf32Be, &[0, 0x11, 0, 0]; "invalid UTF-32 code point")]
fn decoding_errors_locate_the_end_of_the_valid_prefix(encoding: Encoding, malformed: &[u8]) {
    let mut bytes = encode("a\r\né🌍", encoding);
    let start = bytes.len();
    bytes.extend_from_slice(malformed);

    let error = Source::from_bytes(&bytes).unwrap_err();
    let expected_start = if encoding == Encoding::Utf16Be {
        start + 2
    } else {
        start
    };
    assert_eq!(
        error.location.span,
        Span::new(expected_start, bytes.len()).unwrap()
    );
    assert_eq!(
        error.location.position,
        Some(Position { line: 2, column: 3 })
    );
}
