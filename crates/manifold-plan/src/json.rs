//! JSON text, read as a value: what a request gives for its variables, and whatever else a
//! client sends as JSON that is to be looked into ([`parse`]). And a value as JSON text
//! ([`write()`]).
//!
//! The text is lexed by `hifijson`, which this module drives a token at a time. A number is
//! kept as its text, so that none is rounded before the type it is given for is known.

use hifijson::num::LexWrite as _;
use hifijson::str::LexAlloc as _;
use hifijson::token::Lex as _;
use hifijson::{Expect, SliceLexer};
use manifold_engine::json::write_json_str;
use manifold_schema::Value;
use manifold_syntax::Location;

/// Why a text is not JSON, or not JSON that is read here.
pub(crate) struct Wrong {
    /// What is wrong. `None` if the text nests deeper than it may: how deep that is, is for
    /// the caller to say, who set it.
    pub(crate) problem: Option<&'static str>,
    /// Where the reading stopped: at what is wrong, or just past it.
    pub(crate) location: Location,
}

/// Reads `text` as one JSON value, for whoever has JSON of a client's that is no variable of
/// an operation: the payload that a WebSocket starts with, what a request carries beside its
/// document. A member of an object is then found by its name ([`Value::get`]), and a string
/// read as one ([`Value::as_str`]).
///
/// ```
/// use manifold_plan::json;
///
/// let payload = json::parse(r#"{ "authorization": "Bearer ada", "retries": 3 }"#)?;
/// assert_eq!(payload.get("authorization").and_then(|token| token.as_str()), Some("Bearer ada"));
/// assert_eq!(payload.get("retries").and_then(|retries| retries.as_i32()), Some(3));
/// assert_eq!(json::parse("{ \"a\": }").unwrap_err(), "the text is not JSON: a value is expected, at line 1, column 8");
/// # Ok::<(), String>(())
/// ```
///
/// The value nests at most [`Value::MAX_DEPTH`] deep, and how long the text may be is for
/// whoever has it to bound. An object keeps every member it is given, in order, also one
/// whose name comes twice. A number without a fraction is an integer, however it is written,
/// and any number keeps its digits. What is wrong with a text that is not read comes back in
/// words, with where it is.
pub fn parse(text: &str) -> Result<Value, String> {
    read(text, Value::MAX_DEPTH).map_err(|Wrong { problem, location }| match problem {
        Some(problem) => format!("the text is not JSON: {problem}, at line {}, column {}", location.line, location.column),
        None => format!("the text nests deeper than {} levels, at line {}, column {}", Value::MAX_DEPTH, location.line, location.column),
    })
}

/// `value` as JSON text: for a scalar that takes a value of any shape, and is answered with it as
/// it is. That is for `Sink::json_trusted`, since this is always JSON, and may nest deeper than what
/// `Sink::json` checks. Written with `{}` a value is a literal of the schema's language, which
/// is not JSON.
///
/// ```
/// use manifold_plan::json;
///
/// let given = json::parse(r#"{ "tags": ["new", null], "size": 1.50 }"#)?;
/// assert_eq!(json::write(&given), r#"{"tags":["new",null],"size":1.50}"#);
/// # Ok::<(), String>(())
/// ```
///
/// A number keeps its digits, and the name of an enum's value is a string. A value made in code
/// can nest deeper than any that a request gives, and can have a number that is none: what is
/// deeper is null, and such a number is a string.
pub fn write(value: &Value) -> String {
    let mut out = Vec::new();
    // What a variable brings into a value is as deep as either may be.
    put(&mut out, value, 2 * Value::MAX_DEPTH);
    String::from_utf8(out).expect("it was written from texts")
}

/// Reads `text` as one JSON value. `depth` is how deep its arrays and objects may nest: one
/// in another is two deep.
///
/// An object keeps every member it is given, in order, also one whose name comes twice.
///
/// JSON has one kind of number, and the rules for input have two. A number without a
/// fraction is an integer, however it is written: `1`, `1.0` and `1e2` are. That is told
/// from its digits, and its digits are kept. Any other number is kept as it is written.
pub(crate) fn read(text: &str, depth: usize) -> Result<Value, Wrong> {
    let mut lexer = SliceLexer::new(text.as_bytes());
    let result: Result<Value, Stop> = lexer.exactly_one(SliceLexer::ws_peek, |next, lexer| value(next, lexer, depth));
    result.map_err(|Stop(problem)| {
        // A place is counted in 32 bits, and one past that is the end.
        let offset = text.len() - lexer.as_slice().len();
        Wrong { problem, location: Location::of(text, u32::try_from(offset).unwrap_or(u32::MAX)) }
    })
}

/// Why the reading stopped, in words of this crate's own: the lexer's name bytes of the
/// text, which may be halves of characters. `None` if the text nests too deep.
struct Stop(Option<&'static str>);

/// What the lexer expected and did not find, outside of any array or object.
impl From<Expect> for Stop {
    fn from(expected: Expect) -> Stop {
        Stop(Some(match expected {
            Expect::Eof => "something follows the value",
            Expect::String => "the name of a member is expected, which is a string",
            Expect::Colon => "a colon is expected after the name of a member",
            Expect::Value | Expect::ValueOrEnd | Expect::CommaOrEnd => "a value is expected",
        }))
    }
}

impl From<hifijson::num::Error> for Stop {
    fn from(_: hifijson::num::Error) -> Stop {
        Stop(Some("a number lacks a digit"))
    }
}

impl From<hifijson::str::Error> for Stop {
    fn from(error: hifijson::str::Error) -> Stop {
        use hifijson::escape::Error as Escape;
        use hifijson::str::Error as Str;
        Stop(Some(match error {
            Str::Control => "a string has a control character in it, which has to be written as an escape",
            Str::Eof | Str::Escape(Escape::Eof) => "a string does not end",
            Str::Escape(Escape::InvalidKind(_)) => "a string has an escape that JSON does not have",
            Str::Escape(Escape::InvalidHex(_)) => "a `\\u` escape lacks a hexadecimal digit of its four",
            Str::Escape(Escape::InvalidChar(_) | Escape::ExpectedLowSurrogate) => "a `\\u` escape is half of a surrogate pair, and the other half is not there",
            Str::Utf8(_) => "a string is not UTF-8",
        }))
    }
}

/// Why the reading stopped between the items of an array, or the members of an object if
/// `OBJECT`: there the lexer expects other things than elsewhere.
struct Between<const OBJECT: bool>(Stop);

impl<const OBJECT: bool> From<Expect> for Between<OBJECT> {
    fn from(expected: Expect) -> Self {
        Between(Stop(Some(match (expected, OBJECT) {
            // These two the lexer says only where the text has run out.
            (Expect::ValueOrEnd, false) => "the text ends inside an array",
            (Expect::ValueOrEnd, true) => "the text ends inside an object",
            (Expect::CommaOrEnd, false) => "a comma is expected, or the end of the array",
            (Expect::CommaOrEnd, true) => "a comma is expected, or the end of the object",
            (Expect::Value, false) => "a value is expected after the comma",
            (Expect::Value, true) => "the name of a member is expected after the comma",
            (other, _) => return Between(other.into()),
        })))
    }
}

fn value(next: u8, lexer: &mut SliceLexer<'_>, depth: usize) -> Result<Value, Stop> {
    // Going into an array or an object is a level, and a value has only so many.
    let inside = || depth.checked_sub(1).ok_or(Stop(None));
    Ok(match next {
        b'a'..=b'z' => match lexer.null_or_bool().ok_or(Expect::Value)? {
            None => Value::Null,
            Some(value) => Value::Boolean(value),
        },
        b'0'..=b'9' | b'-' => {
            let (text, parts) = lexer.num_string().validated()?;
            match parts.is_int() {
                true => Value::Int(text.into()),
                false => integer(text).map_or_else(|| Value::Float(text.into()), |digits| Value::Int(digits.into())),
            }
        }
        b'"' => Value::String(lexer.discarded().str_string()?.into()),
        b'[' => {
            let depth = inside()?;
            let mut items = Vec::new();
            let read = lexer.discarded().seq(b']', SliceLexer::ws_peek, |next, lexer| {
                items.push(value(next, lexer, depth).map_err(Between::<false>)?);
                Ok(())
            });
            read.map_err(|Between(stop)| stop)?;
            Value::List(items)
        }
        b'{' => {
            let depth = inside()?;
            let mut fields = Vec::new();
            let read = lexer.discarded().seq(b'}', SliceLexer::ws_peek, |next, lexer| {
                let member = |lexer: &mut SliceLexer<'_>| -> Result<(Box<str>, Value), Stop> {
                    lexer.expect(|_| Some(next), b'"').ok_or(Expect::String)?;
                    let name = lexer.str_string()?;
                    lexer.expect(SliceLexer::ws_peek, b':').ok_or(Expect::Colon)?;
                    let next = lexer.ws_peek().ok_or(Expect::Value)?;
                    Ok((name.into(), value(next, lexer, depth)?))
                };
                fields.push(member(lexer).map_err(Between::<true>)?);
                Ok(())
            });
            read.map_err(|Between(stop)| stop)?;
            Value::Object(fields)
        }
        _ => return Err(Expect::Value.into()),
    })
}

/// How long an integer may be for an exponent to be written out into it: longer than any
/// number of 64 bits.
pub(crate) const MAX_WRITTEN_OUT: usize = 400;

/// The integer that a number is which JSON writes with a fraction, an exponent or both, as
/// the digits of that integer: `1.0` is `1`, `15e-1` is none, `1.5e3` is `1500`. `None` if
/// the number has a fraction, or if its exponent would write it out longer than
/// [`MAX_WRITTEN_OUT`] digits.
///
/// It goes by the digits, not by the number they round to: no digit is lost, and a fraction
/// too small for any number of 64 bits is still a fraction.
fn integer(text: &str) -> Option<String> {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(at) => (&unsigned[..at], &unsigned[at + 1..]),
        None => (unsigned, "0"),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = [whole, fraction].concat();
    if digits.bytes().all(|digit| digit == b'0') {
        return Some(format!("{sign}0"));
    }
    // An exponent that is too long to count moves the point out of sight either way.
    let exponent: i64 = exponent.parse().unwrap_or(if exponent.starts_with('-') { i64::MIN } else { i64::MAX });
    // The point stands after this many of the digits.
    let point = usize::try_from((whole.len() as i64).saturating_add(exponent)).ok()?;
    let written = match digits.get(point..) {
        Some(after) if after.bytes().all(|digit| digit == b'0') => digits[..point].to_owned(),
        Some(_) => return None,
        // Zeros in front are not written, and do not count. The point is past the digits
        // here, so there are more places than zeros in front.
        None if point - (digits.len() - digits.trim_start_matches('0').len()) > MAX_WRITTEN_OUT => return None,
        None => format!("{digits}{}", "0".repeat(point - digits.len())),
    };
    match written.trim_start_matches('0') {
        "" => None,
        written => Some(format!("{sign}{written}")),
    }
}

/// Writes `value` as JSON, to the end of `out`: a number as its text, the name of an enum's
/// value as a string, and what lies more than `depth` lists and objects down as null. A
/// number whose text is no number of JSON, which only a value made in code can have, is
/// written as a string.
pub(crate) fn put(out: &mut Vec<u8>, value: &Value, depth: usize) {
    let inside = |out: &mut Vec<u8>, open: u8, close: u8, items: &mut dyn FnMut(&mut Vec<u8>, usize)| match depth.checked_sub(1) {
        Some(depth) => {
            out.push(open);
            items(out, depth);
            out.push(close);
        }
        None => out.extend_from_slice(b"null"),
    };
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Boolean(value) => out.extend_from_slice(if *value { b"true" } else { b"false" }),
        Value::Int(text) | Value::Float(text) if text.starts_with(|first: char| first == '-' || first.is_ascii_digit()) && manifold_engine::json::is_json(text) => {
            out.extend_from_slice(text.as_bytes())
        }
        Value::Int(text) | Value::Float(text) | Value::String(text) | Value::Enum(text) => write_json_str(out, text),
        Value::List(items) => inside(out, b'[', b']', &mut |out, depth| {
            for (number, item) in items.iter().enumerate() {
                if number > 0 {
                    out.push(b',');
                }
                put(out, item, depth);
            }
        }),
        Value::Object(fields) => inside(out, b'{', b'}', &mut |out, depth| {
            for (number, (name, field)) in fields.iter().enumerate() {
                if number > 0 {
                    out.push(b',');
                }
                write_json_str(out, name);
                out.push(b':');
                put(out, field, depth);
            }
        }),
    }
}
