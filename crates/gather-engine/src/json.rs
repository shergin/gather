//! JSON primitives: strings and numbers as they appear in a response.

/// Appends `s` as a JSON string, quoted and escaped.
pub fn write_json_str(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    let bytes = s.as_bytes();
    // Nearly every string needs no escape. This form, which looks at every byte, is compiled to
    // vector instructions; the loop below, which stops at each escape, is not.
    if !bytes.iter().fold(false, |found, &byte| found | (byte < 0x20) | (byte == b'"') | (byte == b'\\')) {
        out.extend_from_slice(bytes);
        out.push(b'"');
        return;
    }
    let mut start = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        let escape: &[u8] = match byte {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                out.extend_from_slice(&bytes[start..i]);
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.extend_from_slice(&[b'\\', b'u', b'0', b'0', HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 15)]]);
                start = i + 1;
                continue;
            }
            _ => continue,
        };
        out.extend_from_slice(&bytes[start..i]);
        out.extend_from_slice(escape);
        start = i + 1;
    }
    out.extend_from_slice(&bytes[start..]);
    out.push(b'"');
}

/// Appends `v` in decimal.
pub fn write_int(out: &mut Vec<u8>, v: i64) {
    let mut buf = [0u8; 20];
    let mut at = buf.len();
    let mut n = v.unsigned_abs();
    loop {
        at -= 1;
        buf[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if v < 0 {
        at -= 1;
        buf[at] = b'-';
    }
    out.extend_from_slice(&buf[at..]);
}

/// Appends a finite float in the shortest form that reads back as the same value.
pub fn write_float(out: &mut Vec<u8>, v: f64) {
    use std::io::Write;
    debug_assert!(v.is_finite());
    let _ = write!(out, "{v}");
}

/// How deeply a value that is checked by [`is_json`] may be nested.
pub const MAX_DEPTH: usize = 128;

/// Whether `text` is exactly one well-formed JSON value, with nothing around it but white
/// space, and nested no deeper than [`MAX_DEPTH`].
///
/// One thing is refused that the grammar of JSON lets through: an escape that spells half
/// of a surrogate pair without the other half, such as `"\ud800"`. It names no character,
/// and parsers disagree about it.
pub fn is_json(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = space(bytes, 0);
    if !value(bytes, &mut at, 0) {
        return false;
    }
    space(bytes, at) == bytes.len()
}

/// The place of the first byte at or after `at` that is not white space.
fn space(bytes: &[u8], mut at: usize) -> usize {
    while let Some(b' ' | b'\t' | b'\n' | b'\r') = bytes.get(at) {
        at += 1;
    }
    at
}

/// Reads one value at `at` and leaves `at` after it.
fn value(bytes: &[u8], at: &mut usize, depth: usize) -> bool {
    match bytes.get(*at) {
        Some(b'"') => string(bytes, at),
        Some(b'-' | b'0'..=b'9') => number(bytes, at),
        Some(b't') => word(bytes, at, b"true"),
        Some(b'f') => word(bytes, at, b"false"),
        Some(b'n') => word(bytes, at, b"null"),
        Some(&open @ (b'{' | b'[')) if depth < MAX_DEPTH => {
            let (object, close) = (open == b'{', if open == b'{' { b'}' } else { b']' });
            *at = space(bytes, *at + 1);
            if bytes.get(*at) == Some(&close) {
                *at += 1;
                return true;
            }
            loop {
                if object {
                    if bytes.get(*at) != Some(&b'"') || !string(bytes, at) {
                        return false;
                    }
                    *at = space(bytes, *at);
                    if bytes.get(*at) != Some(&b':') {
                        return false;
                    }
                    *at = space(bytes, *at + 1);
                }
                if !value(bytes, at, depth + 1) {
                    return false;
                }
                *at = space(bytes, *at);
                match bytes.get(*at) {
                    Some(b',') => *at = space(bytes, *at + 1),
                    Some(byte) if *byte == close => {
                        *at += 1;
                        return true;
                    }
                    _ => return false,
                }
            }
        }
        _ => false,
    }
}

fn word(bytes: &[u8], at: &mut usize, word: &[u8]) -> bool {
    let found = bytes[*at..].starts_with(word);
    *at += word.len();
    found
}

/// A string, from its opening quote. The text is UTF-8 already; what is checked is that no
/// control character stands in it unescaped, that every escape is one of JSON's, and that no
/// half of a surrogate pair is spelled without the other.
fn string(bytes: &[u8], at: &mut usize) -> bool {
    *at += 1;
    loop {
        let Some(&byte) = bytes.get(*at) else { return false };
        *at += 1;
        match byte {
            b'"' => return true,
            b'\\' => {
                let Some(&escape) = bytes.get(*at) else { return false };
                *at += 1;
                match escape {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                    b'u' => match hex4(bytes, at) {
                        // The halves of a surrogate pair stand together, the leading one
                        // first. A half by itself is no character, and many parsers refuse it.
                        Some(0xD800..=0xDBFF) => {
                            if bytes.get(*at..*at + 2) != Some(b"\\u") {
                                return false;
                            }
                            *at += 2;
                            if !hex4(bytes, at).is_some_and(|trailing| (0xDC00..=0xDFFF).contains(&trailing)) {
                                return false;
                            }
                        }
                        Some(0xDC00..=0xDFFF) | None => return false,
                        Some(_) => {}
                    },
                    _ => return false,
                }
            }
            0x00..=0x1f => return false,
            _ => {}
        }
    }
}

/// Four hexadecimal digits, as the code unit they spell.
fn hex4(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let digits = bytes.get(*at..*at + 4)?;
    let mut unit = 0;
    for &digit in digits {
        unit = unit << 4 | char::from(digit).to_digit(16)?;
    }
    *at += 4;
    Some(unit)
}

/// A number: an optional minus, an integer part without a leading zero, an optional
/// fraction and an optional exponent.
fn number(bytes: &[u8], at: &mut usize) -> bool {
    let digits = |at: &mut usize| {
        let start = *at;
        while let Some(b'0'..=b'9') = bytes.get(*at) {
            *at += 1;
        }
        *at > start
    };
    if bytes.get(*at) == Some(&b'-') {
        *at += 1;
    }
    match bytes.get(*at) {
        Some(b'0') => *at += 1,
        Some(b'1'..=b'9') => {
            digits(at);
        }
        _ => return false,
    }
    if bytes.get(*at) == Some(&b'.') {
        *at += 1;
        if !digits(at) {
            return false;
        }
    }
    if let Some(b'e' | b'E') = bytes.get(*at) {
        *at += 1;
        if let Some(b'+' | b'-') = bytes.get(*at) {
            *at += 1;
        }
        if !digits(at) {
            return false;
        }
    }
    true
}

/// `text` without the white space JSON allows around a value: space, tab, line feed and
/// carriage return, and nothing else.
pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r'])
}
