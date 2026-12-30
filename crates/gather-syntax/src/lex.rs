//! The lexer: source text in, one token at a time out.

use crate::error::{Error, ErrorKind};
use crate::span::Span;
use crate::text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenKind {
    /// The end of the text.
    End,
    Bang,
    Dollar,
    Amp,
    ParenL,
    ParenR,
    Spread,
    Colon,
    Equals,
    At,
    BracketL,
    BracketR,
    BraceL,
    Pipe,
    BraceR,
    Name,
    Int,
    Float,
    /// A quoted string, with its quotes.
    String,
    /// A block string, with its triple quotes.
    BlockString,
}

impl TokenKind {
    /// What a message calls a token of this kind when it was expected.
    pub(crate) fn describe(self) -> &'static str {
        match self {
            TokenKind::End => "the end of the document",
            TokenKind::Bang => "`!`",
            TokenKind::Dollar => "`$`",
            TokenKind::Amp => "`&`",
            TokenKind::ParenL => "`(`",
            TokenKind::ParenR => "`)`",
            TokenKind::Spread => "`...`",
            TokenKind::Colon => "`:`",
            TokenKind::Equals => "`=`",
            TokenKind::At => "`@`",
            TokenKind::BracketL => "`[`",
            TokenKind::BracketR => "`]`",
            TokenKind::BraceL => "`{`",
            TokenKind::Pipe => "`|`",
            TokenKind::BraceR => "`}`",
            TokenKind::Name => "a name",
            TokenKind::Int => "an integer",
            TokenKind::Float => "a number",
            TokenKind::String | TokenKind::BlockString => "a string",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Token {
    pub(crate) kind: TokenKind,
    pub(crate) span: Span,
}

/// Reads tokens off a source text. The text is no longer than a span can address: the
/// caller has checked.
pub(crate) struct Lexer<'s> {
    source: &'s str,
    bytes: &'s [u8],
    at: usize,
    /// How many more tokens and comments the budget allows.
    left: usize,
}

fn span(start: usize, end: usize) -> Span {
    Span::new(start as u32, end as u32)
}

fn is_name_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic()
}

impl<'s> Lexer<'s> {
    pub(crate) fn new(source: &'s str, tokens: usize) -> Self {
        Lexer { source, bytes: source.as_bytes(), at: 0, left: tokens }
    }

    fn error(&self, start: usize, end: usize, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Syntax, self.source, span(start, end), message)
    }

    /// The offset after the character at `at`, or `at` itself at the end of the text.
    fn after(&self, at: usize) -> usize {
        let c = self.source.get(at..).and_then(|rest| rest.chars().next());
        at + c.map_or(0, char::len_utf8)
    }

    /// Counts one token or comment that starts at `at` against the budget.
    fn spend(&mut self, at: usize) -> Result<(), Error> {
        match self.left.checked_sub(1) {
            Some(left) => self.left = left,
            None => {
                let message = "the document has more tokens than its budget allows";
                return Err(Error::new(ErrorKind::Tokens, self.source, span(at, self.after(at)), message));
            }
        }
        Ok(())
    }

    /// Skips what stands between tokens and means nothing: white space, line terminators,
    /// commas, byte order marks and comments.
    fn skip(&mut self) -> Result<(), Error> {
        loop {
            match self.bytes.get(self.at) {
                Some(b' ' | b'\t' | b'\n' | b'\r' | b',') => self.at += 1,
                Some(0xef) if self.bytes[self.at..].starts_with("\u{feff}".as_bytes()) => self.at += 3,
                Some(b'#') => {
                    self.spend(self.at)?;
                    while !matches!(self.bytes.get(self.at), None | Some(b'\n' | b'\r')) {
                        self.at += 1;
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// The next token. At the end of the text that is [`TokenKind::End`], again and again.
    pub(crate) fn next(&mut self) -> Result<Token, Error> {
        self.skip()?;
        let start = self.at;
        let Some(&byte) = self.bytes.get(start) else {
            return Ok(Token { kind: TokenKind::End, span: span(start, start) });
        };
        self.spend(start)?;
        let kind = match byte {
            b'!' => TokenKind::Bang,
            b'$' => TokenKind::Dollar,
            b'&' => TokenKind::Amp,
            b'(' => TokenKind::ParenL,
            b')' => TokenKind::ParenR,
            b':' => TokenKind::Colon,
            b'=' => TokenKind::Equals,
            b'@' => TokenKind::At,
            b'[' => TokenKind::BracketL,
            b']' => TokenKind::BracketR,
            b'{' => TokenKind::BraceL,
            b'|' => TokenKind::Pipe,
            b'}' => TokenKind::BraceR,
            b'.' => {
                if !self.bytes[start..].starts_with(b"...") {
                    return Err(self.error(start, start + 1, "expected `...`, found `.`"));
                }
                self.at += 2;
                TokenKind::Spread
            }
            b'"' => return self.string(start),
            b'-' | b'0'..=b'9' => return self.number(start),
            _ if is_name_start(byte) => {
                while self.bytes.get(self.at).is_some_and(|&byte| is_name_start(byte) || byte.is_ascii_digit()) {
                    self.at += 1;
                }
                return Ok(Token { kind: TokenKind::Name, span: span(start, self.at) });
            }
            _ => {
                let end = self.after(start);
                let c = self.source.get(start..).and_then(|rest| rest.chars().next());
                let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
                let message = match c.is_control() {
                    true => format!("unexpected character U+{:04X}", u32::from(c)),
                    false => format!("unexpected character `{c}`"),
                };
                return Err(self.error(start, end, message));
            }
        };
        self.at += 1;
        Ok(Token { kind, span: span(start, self.at) })
    }

    /// The offset after the digits that start at `at`, of which there is at least one, or an
    /// error that says `wanted`.
    fn digits(&self, at: usize, wanted: &str) -> Result<usize, Error> {
        let digits = self.bytes[at..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return Err(self.error(at, self.after(at), format!("expected a digit {wanted}")));
        }
        Ok(at + digits)
    }

    /// An integer or a number with a fraction, an exponent or both.
    fn number(&mut self, start: usize) -> Result<Token, Error> {
        let first = start + usize::from(self.bytes[start] == b'-');
        let mut at = self.digits(first, "after `-`")?;
        if self.bytes[first] == b'0' && at > first + 1 {
            return Err(self.error(first, first + 1, "a number cannot start with `0` and go on with digits"));
        }
        let mut kind = TokenKind::Int;
        if self.bytes.get(at) == Some(&b'.') {
            kind = TokenKind::Float;
            at = self.digits(at + 1, "after `.`")?;
        }
        if let Some(b'e' | b'E') = self.bytes.get(at) {
            kind = TokenKind::Float;
            at += 1;
            at += usize::from(matches!(self.bytes.get(at), Some(b'+' | b'-')));
            at = self.digits(at, "in the exponent")?;
        }
        // `1.2.3`, `0x10` and `12abc` are one mistake each, not two tokens.
        if self.bytes.get(at).is_some_and(|&byte| byte == b'.' || is_name_start(byte)) {
            let found = char::from(self.bytes[at]);
            return Err(self.error(at, at + 1, format!("a number cannot be followed by `{found}`")));
        }
        self.at = at;
        Ok(Token { kind, span: span(start, at) })
    }

    /// A quoted string or a block string. Its escapes are checked here, and its value is
    /// made when it is asked for.
    fn string(&mut self, start: usize) -> Result<Token, Error> {
        if self.bytes[start..].starts_with(b"\"\"\"") {
            return self.block_string(start);
        }
        let mut at = start + 1;
        loop {
            match self.bytes.get(at) {
                Some(b'"') => break,
                Some(b'\\') => match text::escape(&self.bytes[at + 1..]) {
                    Ok((_, taken)) => at += 1 + taken,
                    Err((message, wrong)) => {
                        // The backslash and the character after it at the least.
                        let end = self.after(at + 1).max(at + 1 + wrong);
                        return Err(self.error(at, end, message));
                    }
                },
                None | Some(b'\n' | b'\r') => {
                    return Err(self.error(start, at, "this string has no closing `\"` on its line"));
                }
                Some(_) => at += 1,
            }
        }
        self.at = at + 1;
        Ok(Token { kind: TokenKind::String, span: span(start, self.at) })
    }

    fn block_string(&mut self, start: usize) -> Result<Token, Error> {
        let mut at = start + 3;
        loop {
            match self.bytes.get(at) {
                Some(b'"') if self.bytes[at..].starts_with(b"\"\"\"") => break,
                Some(b'\\') if self.bytes[at + 1..].starts_with(b"\"\"\"") => at += 4,
                Some(_) => at += 1,
                None => return Err(self.error(start, start + 3, "this block string has no closing `\"\"\"`")),
            }
        }
        self.at = at + 3;
        Ok(Token { kind: TokenKind::BlockString, span: span(start, self.at) })
    }
}
