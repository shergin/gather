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
    /// It does, and a whole response as well, which it ranks as high or higher.
    Either,
    /// It ranks one above a whole response, or names no media type that one is in.
    Preferred,
}

/// What a request with this `Accept` header says of `text/event-stream`. A range with a `*`
/// says nothing of it: a client that takes anything has not said that it reads events.
pub(crate) fn stream(accept: Option<&str>) -> Stream {
    let Some(accept) = accept else { return Stream::Untaken };
    let (mut events, mut whole) = (0.0_f32, 0.0_f32);
    for element in accept.split(',') {
        let Some((ty, subtype, parameters)) = parts(element) else { continue };
        let mut weight = 1.0;
        for (name, value) in parameters {
            if name.eq_ignore_ascii_case("q") {
                weight = value.parse::<f32>().ok().filter(|weight| (0.0..=1.0).contains(weight)).unwrap_or(0.0);
            }
        }
        if ty.eq_ignore_ascii_case("text") && subtype.eq_ignore_ascii_case("event-stream") {
            events = events.max(weight);
        } else if ty.eq_ignore_ascii_case("application") && (subtype.eq_ignore_ascii_case("json") || subtype.eq_ignore_ascii_case("graphql-response+json")) {
            whole = whole.max(weight);
        }
    }
    match events {
        none if none <= 0.0 => Stream::Untaken,
        events if events > whole => Stream::Preferred,
        _ => Stream::Either,
    }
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
    let Some(accept) = accept else { return Some(Media::Response) };
    // For each of the two: how exactly the most exact range that covers it names it, and
    // the weight that range gives. A more exact range overrules a wider one.
    let mut found: [Option<(u8, f32)>; 2] = [None, None];
    for element in accept.split(',') {
        let Some((ty, subtype, parameters)) = parts(element) else { continue };
        let mut weight = 1.0;
        for (name, value) in parameters {
            if name.eq_ignore_ascii_case("q") {
                weight = value.parse::<f32>().ok().filter(|weight| (0.0..=1.0).contains(weight)).unwrap_or(0.0);
            }
        }
        let application = ty.eq_ignore_ascii_case("application");
        let covers = |name: &str| match (ty, subtype) {
            ("*", "*") => Some(1),
            (_, "*") if application => Some(2),
            _ if application && subtype.eq_ignore_ascii_case(name) => Some(3),
            _ => None,
        };
        for (media, name) in ["graphql-response+json", "json"].into_iter().enumerate() {
            let Some(exactness) = covers(name) else { continue };
            let better = found[media].is_none_or(|(known, known_weight)| exactness > known || (exactness == known && weight > known_weight));
            if better {
                found[media] = Some((exactness, weight));
            }
        }
    }
    let weight = |media: usize| found[media].map_or(0.0, |(_, weight)| weight);
    match (weight(0), weight(1)) {
        (response, json) if response <= 0.0 && json <= 0.0 => None,
        (response, _) if response <= 0.0 => Some(Media::Legacy),
        (response, json) if json > response => Some(Media::Json),
        _ => Some(Media::Response),
    }
}
