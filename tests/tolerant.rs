//! Tolerant mode (LIB-13): every error of the strict mode
//! becomes a diagnostic with its recovery, and the parsing goes on.

use DiagnosticCode::*;
use ansi_nist_itl::{
    AnyField, Diagnostic, DiagnosticCode, Message, ParseOptions, Parsed, Severity, Value,
};

/// `rec(t, body, first)` as in `tests/edge_cases.rs`.
fn rec_with(t: u32, body: &[u8], first: u32) -> Vec<u8> {
    let head = format!("{t}.{first:03}:");
    (1..100_000)
        .map(|len| [format!("{head}{len}\x1d").as_bytes(), body].concat())
        .find(|r| r.starts_with(format!("{head}{}\x1d", r.len()).as_bytes()))
        .unwrap()
}

fn rec(t: u32, body: &[u8]) -> Vec<u8> {
    rec_with(t, body, 1)
}

fn t1_cnt(cnt: &[u8]) -> Vec<u8> {
    rec(
        1,
        &[
            &b"1.002:0400\x1d1.003:"[..],
            cnt,
            b"\x1d1.004:T\x1d1.005:20200101\x1d1.007:000\x1d1.008:000\x1d1.009:X\x1d1.011:00.00\x1d1.012:00.00\x1c",
        ]
        .concat(),
    )
}

fn t1() -> Vec<u8> {
    t1_cnt(b"1\x1f1\x1e2\x1f1")
}

fn r(t: u32, fields: &[u8]) -> Vec<u8> {
    rec(t, &[fields, b"\x1c"].concat())
}

fn tolerant(buffer: &[u8]) -> Parsed {
    Message::parse_with(buffer, ParseOptions::tolerant())
        .expect("the tolerant mode always succeeds")
}

fn codes(parsed: &Parsed) -> Vec<(DiagnosticCode, Severity)> {
    parsed
        .diagnostics
        .iter()
        .map(|d| (d.code, d.severity))
        .collect()
}

fn field(parsed: &Parsed, record: usize, tag: i32) -> Value {
    match parsed
        .message
        .record(record)
        .unwrap()
        .as_ascii()
        .unwrap()
        .field(tag)
    {
        Some(AnyField::Text(f)) => f.value(),
        other => panic!("not a text field: {other:?}"),
    }
}

/// The message of each diagnostic is the error of the strict mode.
fn same_message_as_strict(buffer: &[u8], parsed: &Parsed) {
    let strict = Message::parse(buffer).unwrap_err().to_string();
    assert!(
        parsed.diagnostics.iter().any(|d| d.message == strict),
        "{strict:?} not in {:?}",
        parsed.diagnostics
    );
}

#[test]
fn truncated_record_is_kept() {
    // LEN too large at the end.
    let full = [t1(), r(2, b"2.002:1\x1d2.003:abc")].concat();
    let b = String::from_utf8(full)
        .unwrap()
        .replace("2.001:27", "2.001:28");
    let parsed = tolerant(b.as_bytes());
    assert_eq!(codes(&parsed), [(Truncated, Severity::Error)]);
    same_message_as_strict(b.as_bytes(), &parsed);
    assert_eq!(field(&parsed, 1, 3), Value::from("abc"));
    assert_eq!(parsed.message.len(), 2);
}

#[test]
fn len_too_small_extends_the_record() {
    // LEN too small.
    let full = [t1(), r(2, b"2.002:1\x1d2.003:abc")].concat();
    let b = String::from_utf8(full)
        .unwrap()
        .replace("2.001:27", "2.001:15");
    let parsed = tolerant(b.as_bytes());
    assert_eq!(codes(&parsed), [(LenMismatch, Severity::Warning)]);
    assert_eq!(field(&parsed, 1, 3), Value::from("abc"));
}

#[test]
fn bad_field_is_skipped() {
    // An empty field, and a malformed tag.
    for fields in [
        &b"2.002:1\x1d\x1d2.004:a"[..],
        b"2.002:1\x1d2.:x\x1d2.004:a",
    ] {
        let b = [t1(), r(2, fields)].concat();
        let parsed = tolerant(&b);
        assert_eq!(codes(&parsed), [(BadField, Severity::Error)]);
        same_message_as_strict(&b, &parsed);
        assert_eq!(field(&parsed, 1, 4), Value::from("a"));
        assert!(parsed.diagnostics[0].position.offset.is_some());
    }
}

#[test]
fn field_of_another_type_is_kept() {
    // A tag of another record than the one it is in.
    let b = [t1(), r(2, b"2.002:1\x1d3.004:a")].concat();
    let parsed = tolerant(&b);
    assert_eq!(codes(&parsed), [(TagRecordMismatch, Severity::Warning)]);
    same_message_as_strict(&b, &parsed);
    assert_eq!(field(&parsed, 1, 4), Value::from("a"));
}

#[test]
fn duplicate_replaces_the_first() {
    // A tag repeated in the record.
    let b = [t1(), r(2, b"2.002:1\x1d2.003:a\x1d2.003:b")].concat();
    let parsed = tolerant(&b);
    assert_eq!(codes(&parsed), [(DuplicateTag, Severity::Warning)]);
    same_message_as_strict(&b, &parsed);
    assert_eq!(field(&parsed, 1, 3), Value::from("b"));
    // The second of two Type-1 records is merged into the first.
    let b = [t1_cnt(b"1\x1f0"), t1_cnt(b"1\x1f0")].concat();
    let parsed = tolerant(&b);
    assert!(codes(&parsed).iter().all(|&(c, _)| c == DuplicateTag));
    assert_eq!(parsed.message.len(), 1);
}

#[test]
fn bad_data_tag_reads_the_record_as_text() {
    // A malformed tag before the data field.
    let b = [
        t1_cnt(b"1\x1f1\x1e14\x1f1"),
        rec(14, b"14.002:1\x1dX999:abc\x1c"),
    ]
    .concat();
    let parsed = tolerant(&b);
    assert_eq!(
        codes(&parsed),
        [(BadDataTag, Severity::Error), (BadField, Severity::Error)]
    );
    same_message_as_strict(&b, &parsed);
    assert_eq!(
        parsed.message.record(1).unwrap().idc().unwrap(),
        Value::from(1)
    );
}

#[test]
fn invalid_numbers_stay_text() {
    // Invalid IDC values.
    for idc in [
        b"A".to_vec(),
        vec![b'A'; 300],
        b"1\x00".to_vec(),
        [&[b'1'; 4301][..], b"\x00A"].concat(),
    ] {
        let b = [t1(), r(2, &[&b"2.002:"[..], &idc].concat())].concat();
        let parsed = tolerant(&b);
        let found = codes(&parsed);
        assert!(
            found.contains(&(InvalidNumber, Severity::Warning)),
            "{found:?}"
        );
        same_message_as_strict(&b, &parsed);
        let read = parsed.message.record(1).unwrap().idc().unwrap();
        assert_eq!(read.to_string().len(), idc.len());
    }
}

#[test]
fn unknown_type_is_read_without_aliases() {
    // A Type-50 record with a 999 field, and a Type-4 record written as tagged.
    for (cnt, record) in [
        (&b"1\x1f1\x1e50\x1f1"[..], r(50, b"50.002:1\x1d50.999:x")),
        (b"1\x1f1\x1e4\x1f1", r(4, b"4.002:1")),
    ] {
        let b = [t1_cnt(cnt), record].concat();
        let parsed = tolerant(&b);
        assert_eq!(codes(&parsed), [(UnknownRecordType, Severity::Warning)]);
        same_message_as_strict(&b, &parsed);
        let r = parsed.message.record(1).unwrap().as_ascii().unwrap();
        assert!(r.fields().iter().all(|f| f.alias().is_empty()));
        assert!(matches!(r.field(2), Some(AnyField::Text(_))));
    }
}

#[test]
fn unknown_binary_record_stops() {
    // Unreadable binary records: junk, a type the CNT does not announce, LEN 0, LEN too small.
    let cases: [Vec<u8>; 4] = [
        [t1_cnt(b"1\x1f0"), vec![0; 5]].concat(),
        [
            t1_cnt(b"1\x1f0"),
            9u32.to_be_bytes().to_vec(),
            b"\x01data".to_vec(),
        ]
        .concat(),
        [
            t1_cnt(b"1\x1f1\x1e4\x1f3"),
            0u32.to_be_bytes().to_vec(),
            b"\x03xxxx".to_vec(),
        ]
        .concat(),
        [
            t1_cnt(b"1\x1f1\x1e4\x1f1"),
            3u32.to_be_bytes().to_vec(),
            b"\x01data".to_vec(),
        ]
        .concat(),
    ];
    for b in cases {
        let parsed = tolerant(&b);
        assert_eq!(codes(&parsed)[0], (UnknownBinaryRecord, Severity::Fatal));
        assert!(b.ends_with(parsed.message.trailing()));
        assert!(!parsed.message.trailing().is_empty());
        // The bytes read come back.
        assert_eq!(parsed.message.to_bytes_exact().unwrap(), b);
    }
}

#[test]
fn binary_record_of_a_tagged_type_is_kept() {
    // A binary record of a tagged type (Type-2).
    let b = [t1(), 9u32.to_be_bytes().to_vec(), b"\x01data".to_vec()].concat();
    let parsed = tolerant(&b);
    assert_eq!(codes(&parsed), [(UnexpectedBinaryRecord, Severity::Error)]);
    same_message_as_strict(&b, &parsed);
    let r = parsed.message.record(1).unwrap().as_binary().unwrap();
    assert_eq!((r.record_type(), r.value()), (2, &b"data"[..]));
}

#[test]
fn truncated_binary_record_is_kept() {
    // A binary record truncated inside its image data.
    let full = [
        t1_cnt(b"1\x1f1\x1e4\x1f3"),
        23u32.to_be_bytes().to_vec(),
        b"\x03".to_vec(),
        vec![1; 15],
        b"IMG".to_vec(),
    ]
    .concat();
    let b = &full[..full.len() - 2];
    let parsed = tolerant(b);
    assert_eq!(codes(&parsed), [(Truncated, Severity::Error)]);
    same_message_as_strict(b, &parsed);
    let r = parsed.message.record(1).unwrap().as_binary().unwrap();
    assert_eq!(r.value().len(), 16);
}

#[test]
fn unterminated_record_extends_to_the_end() {
    // A field running past the end of its record.
    let b = [t1(), b"2.001:15\x1d2.002:1abcde".to_vec()].concat();
    let parsed = tolerant(&b);
    let found = codes(&parsed);
    assert_eq!(found[0], (Unterminated, Severity::Error));
    same_message_as_strict(&b, &parsed);
    assert_eq!(parsed.message.len(), 2);
}

#[test]
fn trailing_bytes_are_kept() {
    // Bytes left after the last record.
    let parsed = tolerant(b"1.00");
    assert!(codes(&parsed).contains(&(TrailingBytes, Severity::Warning)));
    assert_eq!(parsed.message.trailing(), b"1.00");
    let b = [t1_cnt(b"1\x1f0"), b"\x00".to_vec()].concat();
    let parsed = tolerant(&b);
    assert_eq!(codes(&parsed), [(TrailingBytes, Severity::Warning)]);
    assert_eq!(parsed.message.trailing(), b"\x00");
    assert_eq!(parsed.message.to_bytes_exact().unwrap(), b);
}

#[test]
fn cnt_mismatch_is_a_warning() {
    // A CNT that does not match the records.
    for b in [
        [t1_cnt(b"1\x1f1\x1e9\x1f7"), r(2, b"2.002:1")].concat(),
        t1_cnt(b"1\x1f1\x1e2\x1f1"),
        rec(1, b"1.002:0400\x1d1.003:1\x1c"),
        [t1_cnt(b"1\x1f1\x1eX\x1f1"), r(2, b"2.002:1")].concat(),
        t1_cnt(b"2\x1f0"),
    ] {
        let parsed = tolerant(&b);
        assert_eq!(codes(&parsed), [(CntMismatch, Severity::Warning)], "{b:?}");
        same_message_as_strict(&b, &parsed);
    }
}

#[test]
fn missing_type1() {
    // No Type-1 record first.
    for b in [
        r(2, b"2.002:1"),
        Vec::new(),
        [rec(1, b"1.002:0400\x1c"), r(2, b"2.002:1")].concat(),
    ] {
        let parsed = tolerant(&b);
        assert_eq!(codes(&parsed), [(MissingType1, Severity::Error)]);
        same_message_as_strict(&b, &parsed);
        assert_eq!(parsed.message.record(0).unwrap().record_type(), 1);
    }
    let parsed = tolerant(&r(2, b"2.002:1"));
    assert_eq!(parsed.message.len(), 2);
    assert_eq!(
        parsed.message.record(1).unwrap().idc().unwrap(),
        Value::from(1)
    );
}

#[test]
fn quirks_are_reported() {
    let t1 = t1_cnt(b"1\x1f1\x1e14\x1f1");
    for (fields, code) in [
        (
            &b"14.002:1\x1d14.020:see 999:x\x1d14.999:DATA\x1c"[..],
            DataTagInText,
        ),
        (b"14.002:1\x1d14.020:ok\x1d14.999:DATAZ", MissingFinalFs),
        (
            b"14.002:1\x1d14.999:x\x1d14.020:ok\x1d14.999:DATA\x1c",
            DataNotLast,
        ),
    ] {
        let b = [t1.clone(), rec(14, fields)].concat();
        let strict = Message::parse(&b).unwrap();
        let parsed = tolerant(&b);
        // E3 also makes the fields after the label part of the data (E5).
        assert_eq!(codes(&parsed)[0], (code, Severity::Warning));
        assert!(codes(&parsed).iter().all(|&(_, s)| s == Severity::Warning));
        assert_eq!(parsed.message, strict);
        let strict = Message::parse_with(&b, ParseOptions::strict()).unwrap();
        assert!(strict.diagnostics.is_empty());
    }
}

#[test]
fn strict_accepts_the_same_message() {
    let mut msg = Message::new();
    msg.set_tot("TEST").unwrap();
    let b = msg.to_bytes().unwrap();
    let parsed = tolerant(&b);
    assert!(parsed.diagnostics.is_empty());
    assert_eq!(parsed.message, Message::parse(&b).unwrap());
}

#[test]
fn diagnostics_display() {
    let parsed = tolerant(b"");
    let d: &Diagnostic = &parsed.diagnostics[0];
    assert_eq!(
        d.to_string(),
        "Error (MissingType1): object of type 'NoneType' has no len()"
    );
}

/// Records count as elements, binary ones too, and a binary length of 0
/// cannot loop: it is refused in both modes.
#[test]
fn binary_records_are_counted_and_zero_length_stops() {
    use ansi_nist_itl::ErrorKind;
    let cnt = [b"1\x1f2".to_vec(), b"\x1e4\x1f0".repeat(40)].concat();
    let mut zero = t1_cnt(&cnt);
    zero.extend([0, 0, 0, 0, 1]);
    let mut many = t1_cnt(&cnt);
    for _ in 0..40 {
        many.extend([0, 0, 0, 5, 1]);
    }
    // 174 elements: 133 in the Type-1, then one per record.
    assert!(Message::parse_with(&many, ParseOptions::strict().with_max_elements(174)).is_ok());
    for base in [ParseOptions::strict(), ParseOptions::tolerant()] {
        let e = Message::parse_with(&many, base.with_max_elements(173)).unwrap_err();
        assert_eq!(e.kind(), &ErrorKind::LimitExceeded);
    }
    assert!(Message::parse(&zero).is_err());
    let parsed = tolerant(&zero);
    assert!(codes(&parsed).contains(&(UnknownBinaryRecord, Severity::Fatal)));
}

/// A bad field counts as an element in tolerant mode.
#[test]
fn bad_fields_are_counted() {
    use ansi_nist_itl::ErrorKind;
    let bytes = t1_cnt(b"1\x1f1");
    let mut bad = bytes[..bytes.len() - 1].to_vec();
    bad.extend(std::iter::repeat_n(0x1d, 1000));
    bad.push(0x1c);
    let e = Message::parse_with(&bad, ParseOptions::tolerant().with_max_elements(100));
    assert_eq!(e.unwrap_err().kind(), &ErrorKind::LimitExceeded);
}

/// A binary record of 1 to 4 bytes reads the same in both modes.
#[test]
fn short_binary_length_is_the_same_in_both_modes() {
    let mut bytes = t1_cnt(b"1\x1f2\x1e4\x1f0\x1e4\x1f0");
    bytes.extend([0, 0, 0, 4, 0, 0, 0, 5, 0]);
    let strict = Message::parse(&bytes).unwrap();
    let parsed = tolerant(&bytes);
    assert_eq!(parsed.message, strict);
    assert!(parsed.diagnostics.is_empty());
}
