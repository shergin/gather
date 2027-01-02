//! The type of `url`.

use ::url::Url;

use crate::{Flow, Sink, Value};

use super::Said;

/// The crate follows the text that browsers do, which takes and writes more than RFC 3986.
const URL: Said = Said { name: "URL", specified_by: Some("https://url.spec.whatwg.org/"), description: "A URL, with its scheme: `https://example.com/`." };

scalar!(Url, URL, read, write);

fn read(value: &Value) -> Result<Url, String> {
    value.as_str().and_then(|text| Url::parse(text).ok()).ok_or_else(|| "it is not a URL with its scheme, such as `https://example.com/`".to_owned())
}

fn write(url: &Url, sink: &mut Sink) -> Flow {
    sink.str(url.as_str())
}
