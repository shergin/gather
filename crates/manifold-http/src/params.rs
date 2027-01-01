//! The parameters of a request, read from where HTTP carries them: the JSON of a body, or
//! the query of a URL.

use std::borrow::Cow;

use hifijson::num::Lex as _;
use hifijson::str::{Lex as _, LexAlloc as _};
use hifijson::token::Lex as _;
use hifijson::{Expect, SliceLexer};
use manifold_plan::json;
use manifold_syntax::Location;

/// What a request asks, as GraphQL over HTTP has it sent.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Params<'a> {
    /// The text of the document: the parameter `query`.
    pub(crate) document: Option<Cow<'a, str>>,
    /// The parameter `documentId`, which names a document that the request does not bring.
    pub(crate) id: Option<Cow<'a, str>>,
    /// The parameter `operationName`.
    pub(crate) operation: Option<Cow<'a, str>>,
    /// The parameter `variables`, as the JSON it is given in.
    pub(crate) variables: Option<Cow<'a, str>>,
    /// The parameter `extensions`, as the JSON it is given in.
    pub(crate) extensions: Option<Cow<'a, str>>,
}

impl Params<'_> {
    /// The hash that names a document in the other form there is for it: the member
    /// `sha256Hash` of the member `persistedQuery` of `extensions`.
    pub(crate) fn hash(&self) -> Option<String> {
        // What is anything else there has nothing to say to this endpoint, and is passed over.
        let hash = member(member(self.extensions.as_deref()?, "persistedQuery")?, "sha256Hash")?;
        json::parse(hash).ok()?.as_str().map(str::to_owned)
    }

    /// Whether it says which document it asks for, in any way.
    pub(crate) fn asks(&self) -> bool {
        self.document.is_some() || self.id.is_some() || self.hash().is_some()
    }
}

/// Why the parameters of a request could not be read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The text is not JSON. What is wrong is said of the text, whose name goes before it:
    /// `is not JSON: a value is expected`.
    Syntax(String),
    /// The parameters are there to be read and are not what a request has: one is of the
    /// wrong kind, or given twice.
    Shape(String),
}

/// How deep the JSON of a body may nest. What is in it is read again by what it is for,
/// which has bounds of its own; this one is for the stack of the walk that finds where a
/// value ends.
const MAX_DEPTH: usize = 256;

/// Gives the parameter called `name` its value, which may be none: a parameter that is
/// given nothing, in whichever way its carrier has of saying so. A parameter is given once.
fn set<'a>(slot: &mut Option<Cow<'a, str>>, name: &str, value: Option<Cow<'a, str>>, seen: &mut bool) -> Result<(), Unread> {
    if std::mem::replace(seen, true) {
        return Err(Unread::Shape(format!("`{name}` is given twice")));
    }
    *slot = value;
    Ok(())
}

/// Reads the parameters from the JSON of a body: an object that may have `query`,
/// `operationName`, `variables`, `extensions` and `documentId`. A member of another name is
/// passed over. Null for one is the same as leaving it out, and so is an empty `query`.
pub(crate) fn from_json(text: &str) -> Result<Params<'_>, Unread> {
    let mut lexer = SliceLexer::new(text.as_bytes());
    let offset = |lexer: &SliceLexer<'_>| text.len() - lexer.as_slice().len();
    let mut params = Params::default();
    let mut seen = [false; 5];
    let mut shape = None;
    let read = lexer.exactly_one(SliceLexer::ws_peek, |next, lexer| {
        if next != b'{' {
            // Whether it is JSON at all is still to be seen.
            skip(next, lexer, MAX_DEPTH)?;
            shape.get_or_insert_with(|| "the body is not a JSON object".to_owned());
            return Ok::<_, hifijson::Error>(());
        }
        lexer.discarded().seq(b'}', SliceLexer::ws_peek, |next, lexer| {
            lexer.expect(|_| Some(next), b'"').ok_or(Expect::String)?;
            let name = lexer.str_string()?;
            lexer.expect(SliceLexer::ws_peek, b':').ok_or(Expect::Colon)?;
            let next = lexer.ws_peek().ok_or(Expect::Value)?;
            let known = ["query", "operationName", "documentId", "variables", "extensions"].iter().position(|known| *known == name);
            // What kind of value it is shows in how it starts.
            let (is_null, is_string, is_object) = (next == b'n', next == b'"', next == b'{');
            let start = offset(lexer);
            let value = match (known, is_string) {
                (Some(0..=2), true) => Some(lexer.discarded().str_string()?),
                _ => {
                    skip(next, lexer, MAX_DEPTH)?;
                    (known.is_some() && is_object).then(|| Cow::Borrowed(&text[start..offset(lexer)]))
                }
            };
            let wrong = match known {
                _ if is_null => None,
                Some(0) if !is_string => Some("`query` is not a string"),
                Some(1) if !is_string => Some("`operationName` is not a string"),
                Some(2) if !is_string => Some("`documentId` is not a string"),
                Some(3) if !is_object => Some("`variables` is not an object"),
                Some(4) if !is_object => Some("`extensions` is not an object"),
                _ => None,
            };
            let set = match (known, wrong) {
                (_, Some(wrong)) => Err(Unread::Shape(wrong.to_owned())),
                // No document is empty, and a client that names one may have to send a `query` all
                // the same.
                (Some(0), None) => set(&mut params.document, "query", value.filter(|text| !text.is_empty()), &mut seen[0]),
                (Some(1), None) => set(&mut params.operation, "operationName", value, &mut seen[1]),
                (Some(2), None) => set(&mut params.id, "documentId", value, &mut seen[2]),
                (Some(3), None) => set(&mut params.variables, "variables", value, &mut seen[3]),
                (Some(_), None) => set(&mut params.extensions, "extensions", value, &mut seen[4]),
                (None, None) => Ok(()),
            };
            // The first thing wrong with the shape is kept, and the reading goes on: whether
            // the body is JSON at all comes before what shape it has.
            if let (Err(Unread::Shape(wrong)), None) = (set, &shape) {
                shape = Some(wrong);
            }
            Ok(())
        })
    });
    if let Err(error) = read {
        // Where the reading stopped: at what is wrong, or just past it.
        let at = Location::of(text, u32::try_from(offset(&lexer)).unwrap_or(u32::MAX));
        let (line, column) = (at.line, at.column);
        return Err(Unread::Syntax(match problem(&error) {
            Some(problem) => format!("is not JSON: {problem}, at line {line}, column {column}"),
            None => format!("nests deeper than {MAX_DEPTH} levels, at line {line}, column {column}"),
        }));
    }
    match shape {
        Some(wrong) => Err(Unread::Shape(wrong)),
        None => Ok(params),
    }
}

/// A message of the WebSocket protocol, as far as it is read here: its type, its id if it
/// has one, and its payload as the JSON it is given in, which is that of an object, if it
/// has one that is not null.
pub(crate) struct Message<'a> {
    pub(crate) ty: Cow<'a, str>,
    pub(crate) id: Option<Cow<'a, str>>,
    pub(crate) payload: Option<&'a str>,
}

/// Reads a message of the WebSocket protocol: an object with `type`, a string, and maybe
/// with `id`, a string, and `payload`, an object or null. Each is given once, and a member of
/// another name is passed over. What is wrong with a text that is no such message comes back
/// in words.
pub(crate) fn message(text: &str) -> Result<Message<'_>, String> {
    let mut lexer = SliceLexer::new(text.as_bytes());
    let offset = |lexer: &SliceLexer<'_>| text.len() - lexer.as_slice().len();
    let (mut ty, mut id, mut payload) = (None, None, None);
    let mut seen = [false; 3];
    let mut shape: Option<String> = None;
    let read = lexer.exactly_one(SliceLexer::ws_peek, |next, lexer| {
        if next != b'{' {
            skip(next, lexer, MAX_DEPTH)?;
            shape.get_or_insert_with(|| "the message is not a JSON object".to_owned());
            return Ok::<_, hifijson::Error>(());
        }
        lexer.discarded().seq(b'}', SliceLexer::ws_peek, |next, lexer| {
            lexer.expect(|_| Some(next), b'"').ok_or(Expect::String)?;
            let name = lexer.str_string()?;
            lexer.expect(SliceLexer::ws_peek, b':').ok_or(Expect::Colon)?;
            let next = lexer.ws_peek().ok_or(Expect::Value)?;
            let start = offset(lexer);
            let known = ["type", "id", "payload"].iter().position(|known| *known == name);
            if known.is_some_and(|known| std::mem::replace(&mut seen[known], true)) {
                shape.get_or_insert_with(|| format!("the `{name}` of the message is given twice"));
            }
            match (known, next) {
                (Some(0), b'"') => ty = Some(lexer.discarded().str_string()?),
                (Some(1), b'"') => id = Some(lexer.discarded().str_string()?),
                (Some(0 | 1), _) => {
                    skip(next, lexer, MAX_DEPTH)?;
                    shape.get_or_insert_with(|| format!("the `{name}` of the message is not a string"));
                }
                (Some(_), _) => {
                    skip(next, lexer, MAX_DEPTH)?;
                    payload = (next == b'{').then(|| &text[start..offset(lexer)]);
                    if !matches!(next, b'{' | b'n') {
                        shape.get_or_insert_with(|| format!("the `{name}` of the message is not an object"));
                    }
                }
                (None, _) => skip(next, lexer, MAX_DEPTH)?,
            }
            Ok(())
        })
    });
    if let Err(error) = read {
        return Err(match problem(&error) {
            Some(problem) => format!("the message is not JSON: {problem}"),
            None => format!("the message nests deeper than {MAX_DEPTH} levels"),
        });
    }
    match (shape, ty) {
        (Some(wrong), _) => Err(wrong),
        (None, None) => Err("the message has no `type`, which is a string".to_owned()),
        (None, Some(ty)) => Ok(Message { ty, id, payload }),
    }
}

/// What is wrong with a text that is not JSON, in words of this crate's own: the lexer's
/// name bytes of the text, which may be halves of characters. `None` if the text nests too
/// deep.
fn problem(error: &hifijson::Error) -> Option<&'static str> {
    use hifijson::escape::Error as Escape;
    use hifijson::str::Error as Str;
    Some(match error {
        hifijson::Error::Depth => return None,
        hifijson::Error::Num(_) => "a number lacks a digit",
        hifijson::Error::Str(Str::Control) => "a string has a control character in it, which has to be written as an escape",
        hifijson::Error::Str(Str::Eof | Str::Escape(Escape::Eof)) => "a string does not end",
        hifijson::Error::Str(Str::Escape(Escape::InvalidKind(_))) => "a string has an escape that JSON does not have",
        hifijson::Error::Str(Str::Escape(Escape::InvalidHex(_))) => "a `\\u` escape lacks a hexadecimal digit of its four",
        hifijson::Error::Str(Str::Escape(Escape::InvalidChar(_) | Escape::ExpectedLowSurrogate)) => "a `\\u` escape is half of a surrogate pair, and the other half is not there",
        hifijson::Error::Str(Str::Utf8(_)) => "a string is not UTF-8",
        hifijson::Error::Token(Expect::Value) => "a value is expected",
        hifijson::Error::Token(Expect::ValueOrEnd) => "the text ends inside an array or an object",
        hifijson::Error::Token(Expect::CommaOrEnd) => "a comma is expected, or the end of the array or object",
        hifijson::Error::Token(Expect::String) => "the name of a member is expected, which is a string",
        hifijson::Error::Token(Expect::Colon) => "a colon is expected after the name of a member",
        hifijson::Error::Token(Expect::Eof) => "something follows the value",
    })
}

/// Whether `text` is the JSON of an object or of `null`.
fn is_object_or_null(text: &str) -> bool {
    let read = SliceLexer::new(text.as_bytes()).exactly_one(SliceLexer::ws_peek, |next, lexer| {
        skip(next, lexer, MAX_DEPTH)?;
        Ok::<_, hifijson::Error>(matches!(next, b'{' | b'n'))
    });
    read.unwrap_or(false)
}

/// The value of the member called `name` of a JSON object, as the JSON it is given in: of the
/// last one of that name, as the languages that clients are written in have it. `None` if
/// `text` is no object, or has no such member.
fn member<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let mut lexer = SliceLexer::new(text.as_bytes());
    let offset = |lexer: &SliceLexer<'_>| text.len() - lexer.as_slice().len();
    let mut found = None;
    let read = lexer.exactly_one(SliceLexer::ws_peek, |next, lexer| {
        if next != b'{' {
            return skip(next, lexer, MAX_DEPTH);
        }
        lexer.discarded().seq(b'}', SliceLexer::ws_peek, |next, lexer| {
            lexer.expect(|_| Some(next), b'"').ok_or(Expect::String)?;
            let is_it = lexer.str_string()? == name;
            lexer.expect(SliceLexer::ws_peek, b':').ok_or(Expect::Colon)?;
            let next = lexer.ws_peek().ok_or(Expect::Value)?;
            let start = offset(lexer);
            skip(next, lexer, MAX_DEPTH)?;
            if is_it {
                found = Some(&text[start..offset(lexer)]);
            }
            Ok::<_, hifijson::Error>(())
        })
    });
    read.ok().and(found)
}

/// Reads past one JSON value, which starts with `next`. `depth` is how deep its arrays and
/// objects may still nest.
fn skip(next: u8, lexer: &mut SliceLexer<'_>, depth: usize) -> Result<(), hifijson::Error> {
    let inside = || depth.checked_sub(1).ok_or(hifijson::Error::Depth);
    match next {
        b'a'..=b'z' => lexer.null_or_bool().map(|_| ()).ok_or(Expect::Value)?,
        b'0'..=b'9' | b'-' => {
            lexer.num_ignore().validate()?;
        }
        b'"' => lexer.discarded().str_ignore()?,
        b'[' => {
            let depth = inside()?;
            lexer.discarded().seq(b']', SliceLexer::ws_peek, |next, lexer| skip(next, lexer, depth))?;
        }
        b'{' => {
            let depth = inside()?;
            lexer.discarded().seq(b'}', SliceLexer::ws_peek, |next, lexer| {
                lexer.expect(|_| Some(next), b'"').ok_or(Expect::String)?;
                lexer.str_ignore()?;
                lexer.expect(SliceLexer::ws_peek, b':').ok_or(Expect::Colon)?;
                skip(lexer.ws_peek().ok_or(Expect::Value)?, lexer, depth)
            })?;
        }
        _ => return Err(Expect::Value.into()),
    }
    Ok(())
}

/// Reads the parameters from the query of a URL, without its `?`: pairs of a name and a
/// value in the form that an HTML form is sent in. A pair of another name is passed over,
/// and an empty value is the same as leaving the parameter out.
pub(crate) fn from_query(query: &str) -> Result<Params<'_>, Unread> {
    let mut params = Params::default();
    let mut seen = [false; 5];
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = decode(name);
        let given = |value: Cow<'_, str>| (!value.is_empty()).then(|| Cow::Owned(value.into_owned()));
        match &*name {
            "query" => set(&mut params.document, "query", given(decode(value)), &mut seen[0])?,
            "operationName" => set(&mut params.operation, "operationName", given(decode(value)), &mut seen[1])?,
            "documentId" => set(&mut params.id, "documentId", given(decode(value)), &mut seen[2])?,
            "variables" => set(&mut params.variables, "variables", given(decode(value)), &mut seen[3])?,
            "extensions" => {
                // Little is made of them, and they are still to be what a request has.
                let value = decode(value);
                if !value.is_empty() && !is_object_or_null(&value) {
                    return Err(Unread::Shape("`extensions` is not the JSON of an object".to_owned()));
                }
                set(&mut params.extensions, "extensions", given(value), &mut seen[4])?;
            }
            _ => {}
        }
    }
    Ok(params)
}

/// A name or a value of a query as it was before it was encoded for one: a `+` is a space,
/// and `%` with two hexadecimal digits is the byte they say. What is not such an escape
/// stands as it is, and bytes that are not UTF-8 become the replacement character.
fn decode(text: &str) -> Cow<'_, str> {
    if !text.bytes().any(|byte| byte == b'+' || byte == b'%') {
        return Cow::Borrowed(text);
    }
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = match bytes[at..] {
            [b'%', high, low, ..] => digit(high).zip(digit(low)).map(|(high, low)| high << 4 | low),
            _ => None,
        };
        match (bytes[at], escaped) {
            (_, Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', None) => {
                out.push(b' ');
                at += 1;
            }
            (byte, None) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}
