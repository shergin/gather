//! String values: what a string in the source text means, and how a value is written back
//! as one.
//!
//! The lexer checks a string with [`escape`] and keeps nothing; a value is decoded from the
//! source text when it is asked for. So the two cannot disagree about what an escape is.

use std::borrow::Cow;
use std::fmt;

const NOT_SCALAR: &str = "this escape does not name a Unicode scalar value";

/// Reads one escape of a quoted string. `rest` is what follows the backslash. Returns the
/// character the escape stands for, and how many bytes of `rest` it takes.
///
/// A leading surrogate and the trailing one after it, each as `\uXXXX`, are one escape.
///
/// An escape that is wrong comes back as why, and how many bytes of `rest` are part of what
/// is wrong, as far as that is known: none, for a character that starts no escape.
pub(crate) fn escape(rest: &[u8]) -> Result<(char, usize), (&'static str, usize)> {
    let simple = match rest.first() {
        Some(b'"') => '"',
        Some(b'\\') => '\\',
        Some(b'/') => '/',
        Some(b'b') => '\u{8}',
        Some(b'f') => '\u{c}',
        Some(b'n') => '\n',
        Some(b'r') => '\r',
        Some(b't') => '\t',
        Some(b'u') => {
            return match unicode(&rest[1..]) {
                Ok((c, taken)) => Ok((c, taken + 1)),
                Err((message, wrong)) => Err((message, wrong + 1)),
            };
        }
        _ => return Err(("this is not an escape: after `\\` comes one of `\"`, `\\`, `/`, `b`, `f`, `n`, `r`, `t` or `u`", 0)),
    };
    Ok((simple, 1))
}

/// Reads what follows `\u`.
fn unicode(rest: &[u8]) -> Result<(char, usize), (&'static str, usize)> {
    if rest.first() != Some(&b'{') {
        let lead = hex4(rest).ok_or(("expected four hexadecimal digits or `{` after `\\u`", 0))?;
        if !(0xd800..=0xdbff).contains(&lead) {
            // A trailing surrogate on its own is no scalar value, and `from_u32` says so.
            return char::from_u32(lead).map(|c| (c, 4)).ok_or((NOT_SCALAR, 4));
        }
        let trail = match rest.get(4..6) {
            Some(b"\\u") => hex4(&rest[6..]).filter(|trail| (0xdc00..=0xdfff).contains(trail)),
            _ => None,
        };
        let trail = trail.ok_or((NOT_SCALAR, 4))?;
        let scalar = 0x10000 + ((lead - 0xd800) << 10) + (trail - 0xdc00);
        return char::from_u32(scalar).map(|c| (c, 10)).ok_or((NOT_SCALAR, 10));
    }
    let digits = rest[1..].iter().take_while(|&&byte| hex(byte).is_some()).count();
    let end = 1 + digits;
    if digits == 0 || rest.get(end) != Some(&b'}') {
        return Err(("expected hexadecimal digits and `}` after `\\u{`", end));
    }
    // Saturating, so that no number of digits wraps around to a scalar value.
    let scalar = rest[1..end].iter().fold(0u32, |scalar, &byte| scalar.saturating_mul(16).saturating_add(hex(byte).unwrap_or(0)));
    char::from_u32(scalar).map(|c| (c, end + 1)).ok_or((NOT_SCALAR, end + 1))
}

fn hex(byte: u8) -> Option<u32> {
    char::from(byte).to_digit(16)
}

fn hex4(bytes: &[u8]) -> Option<u32> {
    let digits = bytes.get(..4)?;
    digits.iter().try_fold(0, |value, &byte| Some(value * 16 + hex(byte)?))
}

/// The value of a quoted string. `raw` is what stands between the quotes.
pub(crate) fn quoted(raw: &str) -> Cow<'_, str> {
    let Some(first) = raw.find('\\') else {
        return Cow::Borrowed(raw);
    };
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    // `plain` is the start of the text not yet copied. Both it and `at` stay on character
    // boundaries: they stop at a backslash or just after an escape, which is ASCII.
    let (mut plain, mut at) = (0, first);
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        out.push_str(&raw[plain..at]);
        match escape(&bytes[at + 1..]) {
            Ok((c, taken)) => {
                out.push(c);
                at += 1 + taken;
            }
            // The lexer refused such a string, so this is text that it never saw.
            Err(_) => {
                out.push(char::REPLACEMENT_CHARACTER);
                at += 1;
            }
        }
        plain = at;
    }
    out.push_str(&raw[plain..]);
    Cow::Owned(out)
}

const ESCAPED_QUOTES: &str = "\\\"\"\"";
const QUOTES: &str = "\"\"\"";

fn is_blank(line: &str) -> bool {
    line.bytes().all(|byte| byte == b' ' || byte == b'\t')
}

/// The lines of `text`, which end at a line feed, a carriage return, or the two together.
fn lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < bytes.len() {
        let terminator = match bytes[at] {
            b'\r' if bytes.get(at + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                at += 1;
                continue;
            }
        };
        lines.push(&text[start..at]);
        at += terminator;
        start = at;
    }
    lines.push(&text[start..]);
    lines
}

/// The value of a block string. `raw` is what stands between the triple quotes.
///
/// The indentation that every line but the first shares is taken off, and so are the blank
/// lines at the start and at the end. An escaped triple quote is a triple quote, and nothing
/// else is an escape.
pub(crate) fn block(raw: &str) -> Cow<'_, str> {
    let escaped = raw.contains(ESCAPED_QUOTES);
    if !escaped && !raw.contains(['\n', '\r']) {
        return Cow::Borrowed(if is_blank(raw) { "" } else { raw });
    }
    let mut lines = lines(raw);
    let indent = |line: &&str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let common = lines[1..].iter().filter(|line| !is_blank(line)).map(indent).min().unwrap_or(0);
    for line in &mut lines[1..] {
        // A blank line may be shorter than the indentation, and is all of it then.
        let whole: &str = line;
        *line = &whole[common.min(whole.len())..];
    }
    let first = lines.iter().position(|line| !is_blank(line)).unwrap_or(lines.len());
    let last = lines.iter().rposition(|line| !is_blank(line)).map_or(first, |last| last + 1);
    let mut out = String::with_capacity(raw.len());
    for (number, line) in lines[first..last].iter().enumerate() {
        if number > 0 {
            out.push('\n');
        }
        if escaped {
            out.push_str(&line.replace(ESCAPED_QUOTES, QUOTES));
        } else {
            out.push_str(line);
        }
    }
    Cow::Owned(out)
}

/// Writes `value` as a quoted string of the language: between quotes, with quotes,
/// backslashes and control characters escaped, and nothing else.
///
/// ```
/// let mut out = String::new();
/// manifold_syntax::write_string(&mut out, "a \"b\"\n")?;
/// assert_eq!(out, r#""a \"b\"\n""#);
/// # Ok::<(), std::fmt::Error>(())
/// ```
pub fn write_string(out: &mut impl fmt::Write, value: &str) -> fmt::Result {
    write_quoted(out, value)
}

/// Writes `value` as a block string of the language, between triple quotes, where a block
/// string can say it, and as a quoted string where none can. Lines after the first start
/// with `indent`, which is spaces and tabs.
///
/// A block string cannot say a carriage return, a blank line at its start or end, or lines
/// that are all indented. One with a control character other than a line feed or a tab is
/// written as a quoted string too, so that the character can be seen.
///
/// ```
/// let mut out = String::new();
/// manifold_syntax::write_block_string(&mut out, "The first line.\nThe second.", "  ")?;
/// assert_eq!(out, "\"\"\"\n  The first line.\n  The second.\n  \"\"\"");
/// # Ok::<(), std::fmt::Error>(())
/// ```
pub fn write_block_string(out: &mut impl fmt::Write, value: &str, indent: &str) -> fmt::Result {
    match block_says(value) {
        true => write_block(out, value, indent),
        false => write_quoted(out, value),
    }
}

/// Whether the value that [`write_block`] writes reads back as `value`.
fn block_says(value: &str) -> bool {
    if value.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return false;
    }
    let mut lines = value.split('\n');
    let (first, last) = (lines.next().unwrap_or_default(), lines.next_back());
    let Some(last) = last else {
        // One line: it is kept as it is, unless it is blank and so taken for nothing.
        return value.is_empty() || !is_blank(value);
    };
    // The lines are written one under another, each after the same indentation. What they
    // share beyond it would be taken off with it.
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let shared = value.split('\n').filter(|line| !is_blank(line)).map(indent).min();
    !is_blank(first) && !is_blank(last) && shared == Some(0)
}

/// Writes `value` as a quoted string. Quotes, backslashes and control characters are
/// escaped, and nothing else is.
pub(crate) fn write_quoted(out: &mut impl fmt::Write, value: &str) -> fmt::Result {
    out.write_char('"')?;
    for c in value.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            '\u{8}' => out.write_str("\\b")?,
            '\u{c}' => out.write_str("\\f")?,
            '\0'..='\u{1f}' | '\u{7f}'..='\u{9f}' => write!(out, "\\u{:04X}", u32::from(c))?,
            _ => out.write_char(c)?,
        }
    }
    out.write_char('"')
}

/// Writes `value`, the value of a block string, as a block string whose value it is. Lines
/// after the first start with `indent`.
///
/// This holds for the value of any block string. It does not hold for every text: a block
/// string cannot say a carriage return, or lines that are all indented while the first is
/// too.
pub(crate) fn write_block(out: &mut impl fmt::Write, value: &str, indent: &str) -> fmt::Result {
    let escaped;
    let text = if value.contains(QUOTES) {
        escaped = value.replace(QUOTES, ESCAPED_QUOTES);
        &escaped
    } else {
        value
    };
    out.write_str(QUOTES)?;
    if !value.contains('\n') {
        out.write_str(text)?;
        // A quote here would run into the closing ones, and a backslash would escape them.
        if value.ends_with(['"', '\\']) {
            out.write_char('\n')?;
            out.write_str(indent)?;
        }
        return out.write_str(QUOTES);
    }
    // Every line goes on a line of its own, the first one too: then they are all indented
    // alike, and what they share is taken off again when the string is read.
    for line in text.split('\n') {
        out.write_char('\n')?;
        if !line.is_empty() {
            out.write_str(indent)?;
            out.write_str(line)?;
        }
    }
    out.write_char('\n')?;
    out.write_str(indent)?;
    out.write_str(QUOTES)
}
