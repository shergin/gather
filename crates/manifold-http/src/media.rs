//! Media types: what a request's body is in, and what the response is to be in.

/// The media type of a response, as its `Content-Type` says it.
pub(crate) const RESPONSE: &str = "application/graphql-response+json; charset=utf-8";
/// The media type of a response for a client that knows no other.
pub(crate) const JSON: &str = "application/json; charset=utf-8";
/// For what is said to a client that takes neither.
pub(crate) const TEXT: &str = "text/plain; charset=utf-8";

/// The media type of a response that is a stream of server-sent events.
pub(crate) const EVENTS: &str = "text/event-stream";

/// Whether a client takes a response that is a stream of events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stream {
    /// It does not say that it does.
    Untaken,
    /// It does, and takes a whole response as well, which it ranks as high or higher.
    Either,
    /// It ranks one above a whole response, or takes none.
    Preferred,
}

/// What a request with this `Accept` header says of `text/event-stream`, which it has to
/// name: a client that takes anything has not said that it reads events.
pub(crate) fn stream(accept: Option<&str>) -> Stream {
    let events = accept.and_then(|accept| weight(accept, "text", "event-stream")).filter(|(exactness, _)| *exactness == EXACT).map_or(0.0, |(_, weight)| weight);
    let whole = whole(accept);
    if events <= 0.0 {
        Stream::Untaken
    } else if events > whole[0].max(whole[1]) {
        Stream::Preferred
    } else {
        Stream::Either
    }
}

/// How exactly a range names a media type that it names in full.
const EXACT: u8 = 3;

/// The weight that an `Accept` header gives a media type, and how exactly it names it, or
/// `None` if nothing in it covers that type. The most exact range that covers it counts.
fn weight(accept: &str, ty: &str, subtype: &str) -> Option<(u8, f32)> {
    let mut found: Option<(u8, f32)> = None;
    for element in accept.split(',') {
        let Some((range, subrange, parameters)) = parts(element) else { continue };
        let exactness = match (range, subrange) {
            ("*", "*") => 1,
            (_, "*") if range.eq_ignore_ascii_case(ty) => 2,
            _ if range.eq_ignore_ascii_case(ty) && subrange.eq_ignore_ascii_case(subtype) => EXACT,
            _ => continue,
        };
        let mut weight = 1.0;
        for (name, value) in parameters {
            if name.eq_ignore_ascii_case("q") {
                weight = value.parse::<f32>().ok().filter(|weight| (0.0..=1.0).contains(weight)).unwrap_or(0.0);
            }
        }
        if found.is_none_or(|(known, known_weight)| exactness > known || (exactness == known && weight > known_weight)) {
            found = Some((exactness, weight));
        }
    }
    found
}

/// The weights of the two media types that a whole response can be in, this specification's
/// and `application/json`. A request with no header takes anything.
fn whole(accept: Option<&str>) -> [f32; 2] {
    ["graphql-response+json", "json"].map(|subtype| match accept {
        Some(accept) => weight(accept, "application", subtype).map_or(0.0, |(_, weight)| weight),
        None => 1.0,
    })
}

/// What a client takes a response in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Media {
    /// `application/graphql-response+json`: what this specification's responses are in.
    Response,
    /// `application/json`, which the client ranks above the other though it takes both.
    Json,
    /// `application/json` and not the other: a client from before there was the other.
    Legacy,
}

impl Media {
    /// What the `Content-Type` of a response with this status is.
    pub(crate) fn content_type(self, status: u16) -> &'static str {
        match self {
            Media::Response => RESPONSE,
            Media::Json => JSON,
            // A client that knows only `application/json` is told so of what went well. What
            // did not is said in the media type of the specification, whose status it has.
            Media::Legacy if (200..300).contains(&status) => JSON,
            Media::Legacy => RESPONSE,
        }
    }
}

/// The parts of one element of a header that lists media types: the type, the subtype, and
/// its parameters, as they are written.
fn parts(element: &str) -> Option<(&str, &str, impl Iterator<Item = (&str, &str)>)> {
    let mut pieces = element.split(';');
    let (ty, subtype) = pieces.next()?.trim().split_once('/')?;
    let parameters = pieces.filter_map(|piece| {
        let (name, value) = piece.split_once('=')?;
        Some((name.trim(), value.trim().trim_matches('"')))
    });
    Some((ty.trim(), subtype.trim(), parameters))
}

/// Whether a `Content-Type` says that a body is JSON in UTF-8: `application/json`, with no
/// character set or that one.
pub(crate) fn is_json(content_type: &str) -> bool {
    let Some((ty, subtype, mut parameters)) = parts(content_type) else { return false };
    let utf8 = parameters.all(|(name, value)| !name.eq_ignore_ascii_case("charset") || value.eq_ignore_ascii_case("utf-8") || value.eq_ignore_ascii_case("utf8"));
    ty.eq_ignore_ascii_case("application") && subtype.eq_ignore_ascii_case("json") && utf8
}

/// What a response is to be in for a request with this `Accept` header: the media type that
/// the header ranks highest of the two there are, or `None` if it takes neither.
///
/// A request with no such header takes anything, and is answered in the media type of this
/// specification. So is one that ranks the two alike.
pub(crate) fn accepted(accept: Option<&str>) -> Option<Media> {
    match whole(accept) {
        [response, json] if response <= 0.0 && json <= 0.0 => None,
        [response, _] if response <= 0.0 => Some(Media::Legacy),
        [response, json] if json > response => Some(Media::Json),
        _ => Some(Media::Response),
    }
}
