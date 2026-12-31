//! Value trees, and a strict parser of JSON text (RFC 8259).

use std::fmt;

/// A JSON value. An object keeps the order of its keys, and a key that appears twice.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    /// A number without a fraction and an exponent that fits.
    Int(i64),
    /// Any other number.
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

/// How deep values may nest, so that a bad response cannot exhaust the stack.
const DEEPEST: usize = 500;

/// Parses `text`, which must be one value with nothing but white space around it.
pub fn parse(text: &[u8]) -> Result<Value, String> {
    let text = std::str::from_utf8(text).map_err(|error| error.to_string())?;
    let mut parser = Parser { text, at: 0 };
    parser.space();
    let value = parser.value(0)?;
    parser.space();
    if parser.at < text.len() { Err(parser.wrong("the end")) } else { Ok(value) }
}

struct Parser<'t> {
    text: &'t str,
    at: usize,
}

impl Parser<'_> {
    fn wrong(&self, wanted: &str) -> String {
        format!("expected {wanted} at byte {}", self.at)
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.peek() {
            self.at += 1;
        }
    }

    /// Steps over `byte` if it is next.
    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > DEEPEST {
            return Err(self.wrong("fewer levels"));
        }
        match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.list(depth),
            Some(b'"') => Ok(Value::Str(self.string()?)),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                for (word, value) in [("null", Value::Null), ("true", Value::Bool(true)), ("false", Value::Bool(false))] {
                    if self.text.as_bytes()[self.at..].starts_with(word.as_bytes()) {
                        self.at += word.len();
                        return Ok(value);
                    }
                }
                Err(self.wrong("a value"))
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, String> {
        let mut members = Vec::new();
        self.at += 1;
        self.space();
        if self.eat(b'}') {
            return Ok(Value::Object(members));
        }
        loop {
            self.space();
            if self.peek() != Some(b'"') {
                return Err(self.wrong("a key"));
            }
            let key = self.string()?;
            self.space();
            if !self.eat(b':') {
                return Err(self.wrong("a colon"));
            }
            self.space();
            members.push((key, self.value(depth + 1)?));
            self.space();
            if self.eat(b'}') {
                return Ok(Value::Object(members));
            }
            if !self.eat(b',') {
                return Err(self.wrong("a comma or a closing brace"));
            }
        }
    }

    fn list(&mut self, depth: usize) -> Result<Value, String> {
        let mut items = Vec::new();
        self.at += 1;
        self.space();
        if self.eat(b']') {
            return Ok(Value::List(items));
        }
        loop {
            self.space();
            items.push(self.value(depth + 1)?);
            self.space();
            if self.eat(b']') {
                return Ok(Value::List(items));
            }
            if !self.eat(b',') {
                return Err(self.wrong("a comma or a closing bracket"));
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        let mut out = String::new();
        self.at += 1;
        loop {
            let from = self.at;
            while self.peek().is_some_and(|byte| byte >= 0x20 && byte != b'"' && byte != b'\\') {
                self.at += 1;
            }
            // The run ends before an ASCII byte or at the end, so it is whole characters.
            out.push_str(&self.text[from..self.at]);
            if self.eat(b'"') {
                return Ok(out);
            }
            if !self.eat(b'\\') {
                return Err(self.wrong("a character that may stand in a string"));
            }
            let escape = self.peek();
            self.at += 1;
            out.push(match escape {
                Some(plain @ (b'"' | b'\\' | b'/')) => char::from(plain),
                Some(b'b') => '\u{8}',
                Some(b'f') => '\u{c}',
                Some(b'n') => '\n',
                Some(b'r') => '\r',
                Some(b't') => '\t',
                Some(b'u') => self.unicode()?,
                _ => {
                    self.at -= 1;
                    return Err(self.wrong("an escape"));
                }
            });
        }
    }

    /// The character after `\u`: four digits, or a pair of surrogates.
    fn unicode(&mut self) -> Result<char, String> {
        let first = self.four_digits()?;
        let code = match first {
            0xd800..=0xdbff => {
                if !(self.eat(b'\\') && self.eat(b'u')) {
                    return Err(self.wrong("the second half of a surrogate pair"));
                }
                let second = self.four_digits()?;
                if !(0xdc00..=0xdfff).contains(&second) {
                    return Err(self.wrong("the second half of a surrogate pair"));
                }
                0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
            }
            code => code,
        };
        char::from_u32(code).ok_or_else(|| self.wrong("a character"))
    }

    fn four_digits(&mut self) -> Result<u32, String> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = self.peek().and_then(|byte| char::from(byte).to_digit(16)).ok_or_else(|| self.wrong("a hexadecimal digit"))?;
            code = code << 4 | digit;
            self.at += 1;
        }
        Ok(code)
    }

    fn digits(&mut self) -> Result<(), String> {
        if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            return Err(self.wrong("a digit"));
        }
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Value, String> {
        let from = self.at;
        self.eat(b'-');
        if self.eat(b'0') {
            if self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return Err(self.wrong("no digit after a leading zero"));
            }
        } else {
            self.digits()?;
        }
        let mut whole = true;
        if self.eat(b'.') {
            whole = false;
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            whole = false;
            let _ = self.eat(b'+') || self.eat(b'-');
            self.digits()?;
        }
        let text = &self.text[from..self.at];
        // `-0` is a number that no integer is.
        if whole
            && text != "-0"
            && let Ok(value) = text.parse()
        {
            return Ok(Value::Int(value));
        }
        text.parse().map(Value::Float).map_err(|_| self.wrong("a number"))
    }
}

impl Value {
    /// How many lists and objects are inside each other at most.
    pub fn depth(&self) -> usize {
        match self {
            Value::List(items) => 1 + items.iter().map(Value::depth).max().unwrap_or(0),
            Value::Object(members) => 1 + members.iter().map(|(_, value)| value.depth()).max().unwrap_or(0),
            _ => 0,
        }
    }

    /// The value as JSON. `style` picks among the ways to write the same value: its bits are
    /// for white space, for escapes that are not needed, and for exponents of floats.
    pub fn to_json(&self, style: u8) -> String {
        let mut out = String::new();
        self.write(style, &mut out);
        out
    }

    fn write(&self, style: u8, out: &mut String) {
        let space = |out: &mut String| {
            if style & 1 != 0 {
                out.push_str([" ", "\n", "\t", "\r\n "][out.len() % 4]);
            }
        };
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Value::Int(value) => out.push_str(&value.to_string()),
            // Both forms read back as the same value.
            Value::Float(value) if style & 4 != 0 => out.push_str(&format!("{value:E}")),
            Value::Float(value) => out.push_str(&format!("{value:?}")),
            Value::Str(value) => write_str(value, style, out),
            Value::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    space(out);
                    item.write(style, out);
                    space(out);
                }
                out.push(']');
            }
            Value::Object(members) => {
                out.push('{');
                for (index, (key, value)) in members.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    space(out);
                    write_str(key, style, out);
                    space(out);
                    out.push(':');
                    space(out);
                    value.write(style, out);
                }
                space(out);
                out.push('}');
            }
        }
    }
}

fn write_str(text: &str, style: u8, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' if style & 2 != 0 => out.push_str("\\/"),
            '\u{8}' if style & 2 != 0 => out.push_str("\\b"),
            '\u{c}' if style & 2 != 0 => out.push_str("\\f"),
            character if character < ' ' || (style & 2 != 0 && !character.is_ascii_alphanumeric()) => {
                character.encode_utf16(&mut [0; 2]).iter().for_each(|unit| out.push_str(&format!("\\u{unit:04X}")));
            }
            character => out.push(character),
        }
    }
    out.push('"');
}

/// Where two trees differ.
#[derive(Debug, PartialEq)]
pub enum Difference {
    /// A zero of the other sign, and nothing else.
    SignOfZero(String),
    Real(String),
}

/// Compares what a response holds with what it should. Floats are compared by value: `found`
/// may write one without a fraction. `None` if there is no difference.
pub fn difference(expected: &Value, found: &Value) -> Option<Difference> {
    let mut signs = None;
    match differ(expected, found, &mut signs) {
        Some((mut path, what)) => {
            path.reverse();
            Some(Difference::Real(format!("at [{}]: {what}", path.join(","))))
        }
        None => signs.map(Difference::SignOfZero),
    }
}

/// The first difference: the steps to it, innermost first, and what it is.
fn differ(expected: &Value, found: &Value, signs: &mut Option<String>) -> Option<(Vec<String>, String)> {
    let same = match (expected, found) {
        (Value::Float(expected), Value::Int(_) | Value::Float(_)) => {
            let found = match found {
                Value::Int(found) => *found as f64,
                Value::Float(found) => *found,
                _ => unreachable!("matched above"),
            };
            if *expected == 0.0 && found == 0.0 && expected.is_sign_negative() != found.is_sign_negative() {
                signs.get_or_insert_with(|| format!("{expected:?} was written as {found:?}"));
            }
            *expected == found
        }
        (Value::List(expected), Value::List(found)) => {
            for (index, (expected, found)) in expected.iter().zip(found).enumerate() {
                if let Some((mut path, what)) = differ(expected, found, signs) {
                    path.push(index.to_string());
                    return Some((path, what));
                }
            }
            if expected.len() != found.len() {
                return Some((Vec::new(), format!("expected {} items, found {}", expected.len(), found.len())));
            }
            true
        }
        (Value::Object(expected), Value::Object(found)) => {
            for ((key, expected), (found_key, found)) in expected.iter().zip(found) {
                if key != found_key {
                    return Some((Vec::new(), format!("expected the key {key:?}, found {found_key:?}")));
                }
                if let Some((mut path, what)) = differ(expected, found, signs) {
                    path.push(format!("{key:?}"));
                    return Some((path, what));
                }
            }
            if expected.len() != found.len() {
                return Some((Vec::new(), format!("expected {} keys, found {}", expected.len(), found.len())));
            }
            true
        }
        _ => expected == found,
    };
    (!same).then(|| (Vec::new(), format!("expected {}, found {}", brief(expected), brief(found))))
}

fn brief(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 200 { text.chars().take(200).chain("...".chars()).collect() } else { text }
}

/// For reports: strings are escaped as Rust does it, so this is not a way to write JSON.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => f.write_str("null"),
            Value::Bool(value) => write!(f, "{value}"),
            Value::Int(value) => write!(f, "{value}"),
            Value::Float(value) => write!(f, "{value:?}"),
            Value::Str(value) => write!(f, "{value:?}"),
            Value::List(items) => {
                f.write_str("[")?;
                for (index, item) in items.iter().enumerate() {
                    write!(f, "{}{item}", if index == 0 { "" } else { "," })?;
                }
                f.write_str("]")
            }
            Value::Object(members) => {
                f.write_str("{")?;
                for (index, (key, value)) in members.iter().enumerate() {
                    write!(f, "{}{key:?}:{value}", if index == 0 { "" } else { "," })?;
                }
                f.write_str("}")
            }
        }
    }
}
