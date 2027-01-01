//! Resolvers whose value has another shape than their field declares. A leaf's declared type is
//! a plain `Ty`, so the compiler does not compare the two; the sink does, in every build. Run
//! this file with `--release` too.

mod common;

use common::*;
use manifold::*;

struct Root {
    row: Row,
}

struct Row;

type Wrap = fn(Ty) -> Ty;

/// Runs `{ row { v w } }`, with `v` as `field` declares it. `v` is null, with one error; if it
/// is declared non-null, the row is.
#[track_caller]
fn check_refused(field: impl Fn(&mut OperationBuilder, At<Row>, Wrap), message: &str) {
    let cases: [(Wrap, &str); 2] = [(|ty| ty, r#"{"row":{"v":null,"w":1}}"#), (Ty::non_null, r#"{"row":null}"#)];
    for (wrap, expected) in cases {
        let mut b = Operation::builder();
        let (query, row) = (b.position::<Root>(), b.position::<Row>());
        b.field(query, "row", row.object(), by_ref(|r: &Root| &r.row));
        field(&mut b, row, wrap);
        b.field(row, "w", Ty::INT, |_: &Row| 1);
        let response = run(&b.build(), query, &Root { row: Row });
        // The declared type as the message names it.
        let ty = |ty: &str| if expected.contains("null,") { ty.to_owned() } else { format!("{ty}!") };
        let message = message.replace("{Int}", &ty("Int")).replace("{[Int]}", &ty("[Int]")).replace("{Object}", &ty("Object"));
        check(&response, expected, &[&format!(r#"{message} @ ["row","v"]"#)]);
    }
}

/// A leaf that does with the sink what its function does.
struct Writes(fn(&mut Sink) -> Flow);

impl Output for Writes {
    fn emit(self, sink: &mut Sink) -> Flow {
        (self.0)(sink)
    }
}

/// Checks a value both written in place and stored: from a pure resolver, an `async` one, and
/// a batch.
macro_rules! check_every_form {
    ($ty:expr, $out:ty, $value:expr, $message:expr) => {{
        async fn each(_: &Row) -> $out {
            Pause(2).await;
            $value
        }
        async fn batch(rows: Vec<&Row>) -> Vec<$out> {
            rows.iter().map(|_| $value).collect()
        }
        check_refused(
            |b, row, wrap| {
                b.field(row, "v", wrap($ty), |_: &Row| -> $out { $value });
            },
            $message,
        );
        check_refused(
            |b, row, wrap| {
                b.field(row, "v", wrap($ty), each);
            },
            $message,
        );
        check_refused(
            |b, row, wrap| {
                b.field(row, "v", wrap($ty), batch);
            },
            $message,
        );
    }};
}

#[test]
fn a_list_where_an_int_is_declared() {
    check_every_form!(Ty::INT, Vec<i64>, vec![1], "the resolver returned a list where the field is declared as `{Int}`");
}

#[test]
fn an_integer_where_a_list_is_declared() {
    check_every_form!(Ty::INT.list(), i64, 1, "the resolver returned an integer where the field is declared as `{[Int]}`");
}

#[test]
fn an_integer_where_an_object_is_declared() {
    check_every_form!(Ty::OBJECT, i64, 1, "the resolver returned an integer where the field is declared as `{Object}`");
}

#[test]
fn an_output_that_writes_nothing() {
    check_every_form!(Ty::INT, Writes, Writes(|_| Ok(())), "the resolver wrote no value");
}

#[test]
fn an_output_that_writes_twice() {
    let message = "the resolver wrote more than one value";
    fn twice(sink: &mut Sink) -> Flow {
        sink.int(1)?;
        sink.int(2)
    }
    check_every_form!(Ty::INT, Writes, Writes(twice), message);
}

/// `Some` and `Ok` around a value change nothing about its shape.
#[test]
fn an_integer_in_an_option_or_a_result() {
    let message = "the resolver returned an integer where the field is declared as `{[Int]}`";
    check_every_form!(Ty::INT.list(), Option<i64>, Some(1), message);
    check_every_form!(Ty::INT.list(), Result<i64, String>, Ok(1), message);
}
