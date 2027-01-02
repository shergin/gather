//! The type of `uuid`.

use ::uuid::Uuid;

use crate::{Flow, Sink, Value};

use super::Said;

const UUID: Said =
    Said { name: "UUID", specified_by: Some("https://scalars.graphql.org/chillicream/uuid"), description: "A UUID, as RFC 9562 writes it: `550e8400-e29b-41d4-a716-446655440000`." };

scalar!(Uuid, UUID, read, write);

fn read(value: &Value) -> Result<Uuid, String> {
    // The crate reads three more forms. None of them is as long as this one.
    let text = value.as_str().filter(|text| text.len() == ::uuid::fmt::Hyphenated::LENGTH);
    text.and_then(|text| Uuid::try_parse(text).ok()).ok_or_else(|| "it is not a UUID, such as `550e8400-e29b-41d4-a716-446655440000`".to_owned())
}

fn write(id: &Uuid, sink: &mut Sink) -> Flow {
    sink.str(id.hyphenated().encode_lower(&mut Uuid::encode_buffer()))
}
