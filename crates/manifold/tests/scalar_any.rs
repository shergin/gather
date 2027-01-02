//! A scalar of an application's own that takes a value of any shape and is answered with it as it is:
//! the `Any` and the `Map` of other servers, written with `plan::json::write`.

mod derive_kit;

use derive_kit::*;
use manifold::*;

/// A value of any shape.
#[derive(Scalar, Clone, Debug, PartialEq)]
struct Any(Value);

impl ScalarType for Any {
    const NAME: &'static str = "Any";

    fn read(value: &Value) -> Result<Any, String> {
        Ok(Any(value.clone()))
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.json_trusted(&plan::json::write(&self.0))
    }
}

#[derive(Object)]
struct Query;

#[resolvers]
impl Query {
    fn echo(&self, value: Option<Any>) -> Option<Any> {
        value
    }
}

#[test]
fn a_value_of_any_shape() {
    let value = r#"{"a":[1,1.50,null,true,"b\"\n"],"c":{"d":12345678901234567890123}}"#;
    assert_eq!(ask_with(Query, "query($v: Any) { echo(value: $v) }", Some(&format!(r#"{{"v":{value}}}"#))), format!(r#"{{"data":{{"echo":{value}}}}}"#));
    check(Query, "{ echo(value: {a: RED, b: [1.0, -2], c: \"\"\"d\"\"\"}) none: echo(value: null) }", r#"{"echo":{"a":"RED","b":[1.0,-2],"c":"d"},"none":null}"#);
    assert_eq!(ask_with(Query, "query($v: Any) { echo(value: [{a: $v}, $v]) }", Some(r#"{"v":{"b":[]}}"#)), r#"{"data":{"echo":[{"a":{"b":[]}},{"b":[]}]}}"#);
}

/// The value of a variable may be as deep as any may be, and so may what it stands in. Together they are
/// deeper, and are answered all the same.
#[test]
fn a_value_as_deep_as_a_request_gives_one() {
    let lists = |depth: usize, inside: &str| format!("{}{inside}{}", "[".repeat(depth), "]".repeat(depth));
    let echo = |around: usize, depth: usize| {
        let document = format!("query($v: Any) {{ echo(value: {}) }}", lists(around, "$v"));
        let reply = ask_with(Query, &document, Some(&format!(r#"{{"v":{}}}"#, lists(depth, "1"))));
        assert_eq!(reply, format!(r#"{{"data":{{"echo":{}}}}}"#, lists(around + depth, "1")), "{around} around {depth}");
    };
    echo(0, Value::MAX_DEPTH - 1);
    echo(1, Value::MAX_DEPTH - 1);
    echo(2, Value::MAX_DEPTH - 1);
    echo(60, 120);
}
