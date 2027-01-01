//! Lists whose items are results of their own: items that are absent or fail, and lists of lists.
//! Every form is returned by a pure resolver, by an `async` one and by a batch.

mod common;

use common::*;
use manifold::*;

struct Root {
    row: Row,
}

struct Row {
    items: Vec<Item>,
    rows: Vec<Vec<Item>>,
}

#[derive(Clone)]
struct Item {
    id: i64,
}

const EVEN: ObjectId = ObjectId(10);
const ODD: ObjectId = ObjectId(11);

impl Typed for Item {
    fn object(&self) -> ObjectId {
        if self.id % 2 == 0 { EVEN } else { ODD }
    }
}

fn item(id: i64) -> Item {
    Item { id }
}

/// Items 1, 2 and 3, and the lists of 1 and 2, of nothing, and of 3.
fn root() -> Root {
    Root { row: Row { items: vec![item(1), item(2), item(3)], rows: vec![vec![item(1), item(2)], vec![], vec![item(3)]] } }
}

/// Runs `{ row { v { id } } }`, with `v` as `field` adds it, and compares `v` and the errors, each
/// as `message @ steps below v`. If a violation passes `v`, the row is null.
#[track_caller]
fn check_field(field: impl FnOnce(&mut OperationBuilder, At<Row>, [At<Item>; 2]), value: &str, errors: &[&str]) {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Root>(), b.position::<Row>());
    let items = [b.position_of::<Item>(EVEN), b.position_of::<Item>(ODD)];
    b.field(query, "row", row.object(), by_ref(|root: &Root| &root.row));
    field(&mut b, row, items);
    for (at, key) in items.into_iter().zip(["id", "odd"]) {
        b.field(at, key, Ty::INT, |item: &Item| item.id);
    }
    let expected = if value == "violation" { r#"{"row":null}"#.to_owned() } else { format!(r#"{{"row":{{"v":{value}}}}}"#) };
    let located = |error: &&str| {
        let (message, steps) = error.split_once(" @ ").expect("an error has a path");
        format!(r#"{message} @ ["row","v"{}{steps}]"#, if steps.is_empty() { "" } else { "," })
    };
    let errors: Vec<String> = errors.iter().map(located).collect();
    check(&run(&b.build(), query, &root()), &expected, &errors.iter().map(String::as_str).collect::<Vec<_>>());
}

/// Checks a form of result, from each kind of resolver, at a field of type `$ty` made from the
/// positions `$at`.
macro_rules! form {
    ($out:ty, |$row:ident| $value:expr, |$at:ident| $ty:expr, $expected:expr, $errors:expr) => {{
        // Not every form names the lifetime.
        #![allow(clippy::needless_lifetimes)]
        fn pure<'a>($row: &'a Row) -> $out {
            $value
        }
        async fn each<'a>(row: &'a Row) -> $out {
            Pause(2).await;
            pure(row)
        }
        async fn batch<'a>(rows: Vec<&'a Row>) -> Vec<$out> {
            rows.into_iter().map(pure).collect()
        }
        let errors: &[&str] = &$errors;
        check_field(|b, row, $at| _ = b.field(row, "v", $ty, pure), $expected, errors);
        check_field(|b, row, $at| _ = b.field(row, "v", $ty, each), $expected, errors);
        check_field(|b, row, $at| _ = b.field(row, "v", $ty, batch), $expected, errors);
    }};
}

const ALL: &str = r#"[{"id":1},{"id":2},{"id":3}]"#;
const ROWS: &str = r#"[[{"id":1},{"id":2}],[],[{"id":3}]]"#;
const NULL_ITEM: &str = "a non-null list item resolved to null";

/// The second item fails.
fn second_fails<T>(id: i64, value: T) -> Result<T, String> {
    if id == 2 { Err("boom".into()) } else { Ok(value) }
}

/// The second item is absent.
fn second_absent<T>(id: i64, value: T) -> Option<T> {
    (id != 2).then_some(value)
}

#[test]
fn items_that_fail() {
    let failed = r#"[{"id":1},null,{"id":3}]"#;
    form!(Vec<Result<&'a Item, String>>, |row| row.items.iter().map(|item| second_fails(item.id, item)).collect(), |at| at[0].list(), failed, ["boom @ 1"]);
    form!(Vec<Result<Item, String>>, |row| row.items.iter().map(|item| second_fails(item.id, item.clone())).collect(), |at| at[0].list(), failed, ["boom @ 1"]);
    form!(Vec<Result<&'a Item, String>>, |row| row.items.iter().map(|item| second_fails(item.id, item)).collect(), |at| at[0].object().non_null().list(), "null", ["boom @ 1"]);
    form!(
        Vec<Result<&'a Item, String>>,
        |row| row.items.iter().map(|item| second_fails(item.id, item)).collect(),
        |at| at[0].object().non_null().list().non_null(),
        "violation",
        ["boom @ 1"]
    );
    form!(Vec<Result<&'a Item, String>>, |row| row.items.iter().map(Ok).collect(), |at| at[0].list(), ALL, []);
}

#[test]
fn items_that_are_absent() {
    let absent = r#"[{"id":1},null,{"id":3}]"#;
    form!(Vec<Option<Item>>, |row| row.items.iter().map(|item| second_absent(item.id, item.clone())).collect(), |at| at[0].list(), absent, []);
    form!(
        Vec<Option<Item>>,
        |row| row.items.iter().map(|item| second_absent(item.id, item.clone())).collect(),
        |at| at[0].object().non_null().list(),
        "null",
        [&*format!("{NULL_ITEM} @ 1")]
    );
}

/// An item that may fail and may be absent, in a list that may too.
#[test]
fn forms_that_are_wrapped_in_one_another() {
    type ItemList<'a> = Vec<Result<Option<&'a Item>, String>>;
    fn items(row: &Row) -> ItemList<'_> {
        row.items.iter().map(|item| if item.id == 3 { Err("last".into()) } else { Ok(second_absent(item.id, item)) }).collect()
    }
    let value = r#"[{"id":1},null,null]"#;
    form!(ItemList<'a>, |row| items(row), |at| at[0].list(), value, ["last @ 2"]);
    form!(Option<ItemList<'a>>, |row| Some(items(row)), |at| at[0].list(), value, ["last @ 2"]);
    form!(Result<Option<ItemList<'a>>, String>, |row| Ok(Some(items(row))), |at| at[0].list(), value, ["last @ 2"]);
    form!(Result<Option<ItemList<'a>>, String>, |_row| Ok(None), |at| at[0].list(), "null", []);
    form!(Result<Option<ItemList<'a>>, String>, |_row| Err("all".into()), |at| at[0].list(), "null", ["all @ "]);
}

#[test]
fn lists_of_lists() {
    form!(Vec<Vec<Item>>, |row| row.rows.clone(), |at| at[0].list().list(), ROWS, []);
    form!(Vec<&'a [Item]>, |row| row.rows.iter().map(Vec::as_slice).collect(), |at| at[0].list().list(), ROWS, []);
    form!(Vec<Vec<&'a Item>>, |row| row.rows.iter().map(|row| row.iter().collect()).collect(), |at| at[0].list().list(), ROWS, []);
    form!(Option<Vec<Vec<Item>>>, |row| Some(row.rows.clone()), |at| at[0].list().list(), ROWS, []);
    form!(Option<Vec<&'a [Item]>>, |_row| None, |at| at[0].list().list(), "null", []);
    form!(Result<Vec<Vec<&'a Item>>, String>, |_row| Err("all".into()), |at| at[0].list().list(), "null", ["all @ "]);
    form!(Vec<Vec<Item>>, |_row| vec![], |at| at[0].list().list(), "[]", []);
    form!(Vec<Vec<Vec<Item>>>, |row| vec![row.rows.clone(), vec![]], |at| at[0].list().list().list(), &format!("[{ROWS},[]]"), []);
}

/// Inner lists that are absent or fail, and items of them that do.
#[test]
fn lists_of_lists_with_holes() {
    let first = r#"[[{"id":1},{"id":2}],null,[{"id":3}]]"#;
    form!(Vec<Option<&'a [Item]>>, |row| row.rows.iter().map(|row| (!row.is_empty()).then_some(&row[..])).collect(), |at| at[0].list().list(), first, []);
    form!(Vec<Option<Vec<Item>>>, |row| row.rows.iter().map(|row| (!row.is_empty()).then(|| row.clone())).collect(), |at| at[0].list().list(), first, []);
    form!(
        Vec<Option<Vec<Item>>>,
        |row| row.rows.iter().map(|row| (!row.is_empty()).then(|| row.clone())).collect(),
        |at| at[0].list().non_null().list(),
        "null",
        [&*format!("{NULL_ITEM} @ 1")]
    );
    type Holes<'a> = Vec<Result<Vec<Result<&'a Item, String>>, String>>;
    fn holes(row: &Row) -> Holes<'_> {
        row.rows.iter().map(|row| if row.is_empty() { Err("none".into()) } else { Ok(row.iter().map(|item| second_fails(item.id, item)).collect()) }).collect()
    }
    form!(Holes<'a>, |row| holes(row), |at| at[0].list().list(), r#"[[{"id":1},null],null,[{"id":3}]]"#, ["boom @ 0,1", "none @ 1"]);
    form!(Holes<'a>, |row| holes(row), |at| at[0].object().non_null().list().list(), r#"[null,null,[{"id":3}]]"#, ["boom @ 0,1", "none @ 1"]);
    form!(Holes<'a>, |row| holes(row), |at| at[0].object().non_null().list().non_null().list(), "null", ["boom @ 0,1"]);
}

/// The same forms at a field of an abstract type, whose objects say which they are.
#[test]
fn lists_of_an_abstract_type() {
    let any = |at: [At<Item>; 2]| any_of(at);
    let rows = r#"[[{"odd":1},{"id":2}],[],[{"odd":3}]]"#;
    form!(Vec<Result<&'a Item, String>>, |row| row.items.iter().map(|item| second_fails(item.id, item)).collect(), |at| any(at).list(), r#"[{"odd":1},null,{"odd":3}]"#, ["boom @ 1"]);
    form!(Vec<Option<Item>>, |row| row.items.iter().map(|item| second_absent(item.id, item.clone())).collect(), |at| any(at).list(), r#"[{"odd":1},null,{"odd":3}]"#, []);
    form!(Vec<Vec<Item>>, |row| row.rows.clone(), |at| any(at).list().list(), rows, []);
    form!(Vec<&'a [Item]>, |row| row.rows.iter().map(Vec::as_slice).collect(), |at| any(at).list().list(), rows, []);
    form!(Vec<Vec<&'a Item>>, |row| row.rows.iter().map(|row| row.iter().collect()).collect(), |at| any(at).list().list(), rows, []);
}

/// A leaf is written as its declared type has it, or is an error.
#[test]
fn a_leaf_is_of_its_declared_type() {
    form!(i64, |row| row.items[0].id, |_at| Ty::ID, r#""1""#, []);
    form!(Vec<Option<i64>>, |row| row.items.iter().map(|item| second_absent(item.id, item.id)).collect(), |_at| Ty::ID.list(), r#"["1",null,"3"]"#, []);
    form!(i64, |row| row.items[0].id, |_at| Ty::FLOAT, "1", []);
    let refused = |what: &str, ty: &str, steps: &str| format!("the resolver returned {what} where the field is declared as `{ty}` @ {steps}");
    form!(i64, |row| row.items[0].id, |_at| Ty::STRING, "null", [&*refused("an integer", "String", "")]);
    form!(&'static str, |_row| "1", |_at| Ty::INT, "null", [&*refused("a string", "Int", "")]);
    form!(bool, |_row| true, |_at| Ty::STRING.non_null(), "violation", [&*refused("a boolean", "String!", "")]);
    form!(Vec<f64>, |_row| vec![1.5], |_at| Ty::INT.list(), "[null]", [&*refused("a float", "Int", "0")]);
}
