//! A value of another shape than its field declares: always a field error with a path, and
//! never a response that is not JSON. Every case runs written in place and stored, and holds
//! in every build: run this file with `--release` too.

mod common;

use common::*;
use gather_engine::*;

struct Item {
    id: i64,
}

struct Root(Vec<Item>);

fn root() -> Root {
    Root([1, 2].map(|id| Item { id }).into())
}

type Write = fn(&mut Sink) -> Flow;

/// Runs `{ items { id v } }` for two items, `v` a leaf of type `ty`: written in place, and as
/// the stored result of an effect.
#[track_caller]
fn both_ways(ty: Ty, write: Write) -> [Response; 2] {
    let responses = [false, true].map(|stored| {
        let mut schema = Schema::new();
        let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
        schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.0[..])).child(item);
        schema.pure(item, "id", Ty::INT, leaf(|i: &Item, s| s.int(i.id)));
        if stored {
            schema.effect(item, "v", ty, effect_leaf(move |_: &Item, s| write(s)));
        } else {
            schema.pure(item, "v", ty, leaf(move |_: &Item, s| write(s)));
        }
        schema.finish().run(query, &root())
    });
    for response in &responses {
        assert!(is_json(&response.data), "not JSON: {}", String::from_utf8_lossy(&response.data));
    }
    responses
}

/// `v` fails with `message` in both items, and is null: or the item is, if `v` is non-null.
#[track_caller]
fn check_refused(ty: Ty, write: Write, message: &str) {
    let errors = [0, 1].map(|item| format!(r#"{message} @ ["items",{item},"v"]"#));
    let errors = errors.each_ref().map(String::as_str);
    let cases = [(ty, r#"{"items":[{"id":1,"v":null},{"id":2,"v":null}]}"#), (ty.non_null(), r#"{"items":[null,null]}"#)];
    for (ty, expected) in cases {
        // The declared type as the message names it.
        let errors = errors.map(|error| error.replace("{ty}", &ty.to_string()));
        for response in both_ways(ty, write) {
            check(&response, expected, &errors.each_ref().map(String::as_str));
        }
    }
}

fn ints(sink: &mut Sink) -> Flow {
    sink.list([1], |s, v| s.int(v))
}

#[test]
fn a_list_where_none_is_declared() {
    let message = "the resolver returned a list where the field is declared as `{ty}`";
    for ty in [Ty::INT, Ty::STRING, Ty::OBJECT] {
        check_refused(ty, ints, message);
        check_refused(ty, |s| s.list([0; 0], |s, v| s.int(v)), message);
    }
}

#[test]
fn a_leaf_where_a_list_is_declared() {
    let message = "the resolver returned an integer where the field is declared as `{ty}`";
    for ty in [Ty::INT.list(), Ty::INT.non_null().list(), Ty::INT.list().list()] {
        check_refused(ty, |s| s.int(1), message);
    }
}

/// Every kind of leaf, where an object is declared and where a list is.
#[test]
fn every_leaf_says_what_it_is() {
    let leaves: [(Write, &str); 4] = [
        (|s| s.str("x"), "a string"),
        (|s| s.int(1), "an integer"),
        (|s| s.float(1.5), "a float"),
        (|s| s.bool(true), "a boolean"),
    ];
    for (write, what) in leaves {
        for ty in [Ty::OBJECT, Ty::SCALAR.list()] {
            check_refused(ty, write, &format!("the resolver returned {what} where the field is declared as `{{ty}}`"));
        }
    }
}

#[test]
fn a_leaf_that_writes_nothing() {
    for ty in [Ty::INT, Ty::INT.list(), Ty::OBJECT] {
        check_refused(ty, |_| Ok(()), "the resolver wrote no value");
    }
}

/// JSON text that is empty, or nothing but white space, whatever the field is declared as.
#[test]
fn raw_text_that_is_blank() {
    let blanks: [Write; 4] = [|s| s.json_trusted(""), |s| s.json_trusted(" "), |s| s.json_trusted("\n\t \r\n"), |s| s.leaf(|s| s.json_trusted("  "))];
    for write in blanks {
        for ty in [Ty::SCALAR, Ty::INT, Ty::SCALAR.list(), Ty::OBJECT] {
            check_refused(ty, write, "the resolver wrote no value");
        }
    }
    // In a list it is the item that fails.
    let item: Write = |s| s.list(["1", " ", "{}"], |s, json| s.json_trusted(json));
    check_list(Ty::SCALAR.list(), item, "[1,null,{}]", &[("the resolver wrote no value", "1")]);
    check_list(Ty::SCALAR.non_null().list(), item, "null", &[("the resolver wrote no value", "1")]);
}

/// White space around a value is not part of it.
#[test]
fn raw_text_with_white_space_around_it() {
    check_list(Ty::SCALAR, |s| s.json(" {\"a\": 1}\n"), r#"{"a": 1}"#, &[]);
    check_list(Ty::SCALAR, |s| s.json("\tnull "), "null", &[]);
}

#[test]
fn a_leaf_that_writes_twice() {
    let message = "the resolver wrote more than one value";
    fn int_twice(s: &mut Sink) -> Flow {
        s.int(1)?;
        s.int(2)
    }
    fn int_and_string(s: &mut Sink) -> Flow {
        s.int(1)?;
        s.str("x")
    }
    fn int_and_list(s: &mut Sink) -> Flow {
        s.int(1)?;
        ints(s)
    }
    for write in [int_twice, int_and_string, int_and_list] {
        check_refused(Ty::INT, write, message);
    }
    fn list_twice(s: &mut Sink) -> Flow {
        ints(s)?;
        ints(s)
    }
    fn list_and_int(s: &mut Sink) -> Flow {
        ints(s)?;
        s.int(2)
    }
    for write in [list_twice, list_and_int] {
        check_refused(Ty::INT.list(), write, message);
    }
}

// ---- Inside a list ----------------------------------------------------------------------

/// Runs `v` as [`both_ways`] does. In both items `v` is `value`, with `errors` below `v`, each
/// as `message @ steps`.
#[track_caller]
fn check_list(ty: Ty, write: Write, value: &str, errors: &[(&str, &str)]) {
    let expected = format!(r#"{{"items":[{{"id":1,"v":{value}}},{{"id":2,"v":{value}}}]}}"#);
    let errors: Vec<String> = (0..2).flat_map(|item| errors.iter().map(move |(message, steps)| format!(r#"{message} @ ["items",{item},"v",{steps}]"#))).collect();
    let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
    for response in both_ways(ty, write) {
        check(&response, &expected, &errors);
    }
}

/// Lists nested deeper or less deep than declared are refused item by item. The message names
/// the declared type of the item, which is what the value was held to.
#[test]
fn a_list_of_another_depth() {
    let deep = "the resolver returned a list where the field is declared as `Int`";
    check_list(Ty::INT.list(), |s| s.list([1, 2], |s, _| ints(s)), "[null,null]", &[(deep, "0"), (deep, "1")]);
    let flat = "the resolver returned an integer where the field is declared as `[Int]`";
    check_list(Ty::INT.list().list(), ints, "[null]", &[(flat, "0")]);
    let object = "the resolver returned an integer where the field is declared as `Object`";
    check_list(Ty::OBJECT.list(), ints, "[null]", &[(object, "0")]);
}

#[test]
fn an_item_that_is_written_twice() {
    fn twice(s: &mut Sink) -> Flow {
        s.list([1, 2, 3], |s, v| {
            s.int(v)?;
            if v == 2 { s.int(v) } else { Ok(()) }
        })
    }
    let error: &[(&str, &str)] = &[("the resolver wrote more than one value", "1")];
    check_list(Ty::INT.list(), twice, "[1,null,3]", error);
    check_list(Ty::INT.non_null().list(), twice, "null", error);
}

/// `Sink::leaf` holds an item to the same rules as a field.
#[test]
fn an_item_written_through_leaf() {
    let ty = Ty::INT.list();
    check_list(ty, |s| s.list([1, 2], |s, v| s.leaf(|s| s.int(v))), "[1,2]", &[]);
    let nothing: Write = |s| s.list([1, 2], |s, v| s.leaf(|s| if v == 1 { Ok(()) } else { s.int(v) }));
    check_list(ty, nothing, "[null,2]", &[("the resolver wrote no value", "0")]);
}

/// An item that writes nothing is refused as a field that writes nothing is.
#[test]
fn an_item_that_writes_nothing() {
    let nothing: Write = |s| s.list([1, 2], |s, v| if v == 1 { Ok(()) } else { s.int(v) });
    check_list(Ty::INT.list(), nothing, "[null,2]", &[("the resolver wrote no value", "0")]);
    let empty: Write = |s| s.list([1, 2], |s, _| s.json_trusted(""));
    let error = "the resolver wrote no value";
    check_list(Ty::SCALAR.list(), empty, "[null,null]", &[(error, "0"), (error, "1")]);
}

// ---- Kernels that lose track of their result --------------------------------------------

/// A list that bubbled and whose kernel says all is well. Nothing of the list is left, so the
/// field has no value, and says so after the original error.
#[test]
fn a_violation_that_a_leaf_swallows() {
    fn swallow(s: &mut Sink) -> Flow {
        let _ = s.list([Some(1), None], |s, v| match v {
            Some(v) => s.int(v),
            None => s.null(),
        });
        Ok(())
    }
    let errors = [0, 1].map(|item| {
        [
            format!(r#"a non-null list item resolved to null @ ["items",{item},"v",1]"#),
            format!(r#"the resolver wrote no value @ ["items",{item},"v"]"#),
        ]
    });
    let errors: Vec<&str> = errors.iter().flatten().map(String::as_str).collect();
    for response in both_ways(Ty::INT.non_null().list().non_null(), swallow) {
        check(&response, r#"{"items":[null,null]}"#, &errors);
    }
}

/// The same one level down, in an item of a list.
#[test]
fn a_violation_that_an_item_swallows() {
    fn swallow(s: &mut Sink) -> Flow {
        s.list([1, 2], |s, row| {
            let _ = s.list([1, 2], |s, v| if (row, v) == (1, 2) { s.null() } else { s.int(v) });
            Ok(())
        })
    }
    // A nullable inner list turns its violation into a null by itself.
    let null = "a non-null list item resolved to null";
    check_list(Ty::INT.non_null().list().list(), swallow, "[null,[1,2]]", &[(null, "0,1")]);
    let strict = Ty::INT.non_null().list().non_null().list();
    check_list(strict, swallow, "null", &[(null, "0,1"), ("the resolver wrote no value", "0")]);
}

/// `{ v w }` with a pure `v` that does not use its `Yield`.
#[test]
fn a_pure_kernel_that_yields_nothing() {
    for (ty, expected) in [(Ty::INT, r#"{"v":null,"w":1}"#), (Ty::OBJECT.list(), r#"{"v":null,"w":1}"#), (Ty::INT.non_null(), "null")] {
        let mut schema = Schema::new();
        let query = schema.position::<Item>();
        schema.pure(query, "v", ty, pure_fn(|_: &Item, _, _| Ok(())));
        schema.pure(query, "w", Ty::INT, leaf(|_: &Item, s| s.int(1)));
        let response = schema.finish().run(query, &Item { id: 1 });
        check(&response, expected, &[r#"the resolver wrote no value @ ["v"]"#]);
    }
}

/// The answer is the same when the results of `v` are gathered above an effect, for one row and for
/// some of several.
#[test]
fn a_pure_kernel_that_yields_nothing_is_told_the_same_when_it_is_gathered() {
    const MESSAGE: &str = "the resolver wrote no value";
    for (ty, below) in [(Ty::OBJECT, false), (Ty::OBJECT, true), (Ty::OBJECT.list(), false), (Ty::OBJECT.list(), true)] {
        for ty in [ty, ty.non_null()] {
            let mut schema = Schema::new();
            let (query, item, child) = (schema.position::<Root>(), schema.position::<Item>(), schema.position::<Item>());
            schema.pure(query, "items", Ty::OBJECT.list(), list(|r: &Root| &r.0[..])).child(item);
            let odd = pure_fn(move |item: &Item, _, out| match (item.id, ty.depth()) {
                (2, _) => Ok(()),
                (_, 0) => out.one(item),
                _ => all(out, std::slice::from_ref(item)),
            });
            schema.pure(item, "v", ty, odd).child(child);
            if below {
                schema.effect(child, "id", Ty::INT, effect_leaf(|i: &Item, s| s.int(i.id)));
            } else {
                schema.pure(child, "id", Ty::INT, leaf(|i: &Item, s| s.int(i.id)));
            }
            let ready = schema.finish();
            assert_eq!(ready.plan.to_string().contains("gathered"), below);
            let first = if ty.depth() == 0 { r#"{"id":1}"# } else { r#"[{"id":1}]"# };
            let second = if ty.nullable(0) { r#"{"v":null}"# } else { "null" };
            check(&ready.run(query, &root()), &format!(r#"{{"items":[{{"v":{first}}},{second}]}}"#), &[&format!(r#"{MESSAGE} @ ["items",1,"v"]"#)]);
        }
    }
}

/// `{ outer { v { id strict } } w }` with a pure `v` that says all is well after its object, or
/// its list of objects, bubbled. Nothing of it is left, and the violation goes on from `v`.
#[test]
fn a_violation_that_a_pure_kernel_swallows() {
    for in_list in [false, true] {
        let mut schema = Schema::new();
        let (query, outer, item) = (schema.position::<Item>(), schema.position::<Item>(), schema.position::<Item>());
        schema.pure(query, "outer", Ty::OBJECT, object(|i: &Item| i)).child(outer);
        schema.pure(query, "w", Ty::INT, leaf(|_: &Item, s| s.int(1)));
        let swallow = pure_fn(move |item: &Item, _, out| {
            let _ = if in_list { all(out, std::slice::from_ref(item)) } else { out.one(item) };
            Ok(())
        });
        let strict = Ty::OBJECT.non_null();
        let ty = if in_list { strict.list().non_null() } else { strict };
        schema.pure(outer, "v", ty, swallow).child(item);
        schema.pure(item, "id", Ty::INT, leaf(|i: &Item, s| s.int(i.id)));
        schema.pure(item, "strict", Ty::INT.non_null(), leaf(|_: &Item, s| s.null()));
        let response = schema.finish().run(query, &Item { id: 1 });
        let steps = if in_list { r#""v",0"# } else { r#""v""# };
        let null = format!(r#"a non-null field resolved to null @ ["outer",{steps},"strict"]"#);
        check(&response, r#"{"outer":null,"w":1}"#, &[&null, r#"the resolver wrote no value @ ["outer","v"]"#]);
    }
}

// ---- Objects ----------------------------------------------------------------------------

type YieldObjects = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;
type FrameObjects = for<'d, 's> fn(&mut Frame<'d, 's>, usize, &'s Root);

/// The object type of the objects that `v` yields in [`run_objects`].
const CHILD: ObjectId = ObjectId(2);

/// How `v` gets its objects.
#[derive(Clone, Copy)]
enum Objects {
    /// From a pure kernel, written in place.
    InPlace(YieldObjects),
    /// From the same pure kernel, stored, because something below the objects is.
    Gathered(YieldObjects),
    /// From an effect, for the row it is given.
    Effect(FrameObjects),
}

/// Runs `{ rows { v { id x } w } }` for two rows, with `v` declared as `ty`. Every row holds
/// the objects 1 and 2.
#[track_caller]
fn run_objects(ty: Ty, objects: Objects) -> Response {
    let mut schema = Schema::new();
    let (query, row, child) = (schema.position::<Rows>(), schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "rows", Ty::OBJECT.list(), list(|r: &Rows| &r.0[..])).child(row);
    match objects {
        Objects::InPlace(write) | Objects::Gathered(write) => schema.pure(row, "v", ty, pure_fn(move |r: &Root, _, out| write(r, out))).child(child),
        Objects::Effect(report) => {
            let kernel = effect(move |frame, _| {
                for index in 0..frame.len() {
                    report(frame, index, frame.row(index).get());
                }
            });
            schema.effect(row, "v", ty, kernel).child(child)
        }
    };
    schema.pure(row, "w", Ty::INT, leaf(|_: &Root, s| s.int(1)));
    schema.pure(child, "id", Ty::INT, leaf(|i: &Item, s| s.int(i.id)));
    if let Objects::InPlace(_) = objects {
        schema.pure(child, "x", Ty::INT, leaf(|_: &Item, s| s.int(0)));
    } else {
        schema.effect(child, "x", Ty::INT, effect_leaf(|_: &Item, s| s.int(0)));
    }
    let ready = schema.finish();
    // Each case is what it says it is.
    assert_eq!(ready.plan.to_string().contains("gathered"), !matches!(objects, Objects::InPlace(_)));
    ready.run(query, &Rows([root(), root()].into()))
}

struct Rows(Vec<Root>);

/// The object is refused in both rows: `v` is null, or the row is if `v` is non-null.
#[track_caller]
fn check_objects_refused(ty: Ty, objects: Objects, what: &str) {
    let cases = [(ty, r#"{"rows":[{"v":null,"w":1},{"v":null,"w":1}]}"#), (ty.non_null(), r#"{"rows":[null,null]}"#)];
    for (ty, expected) in cases {
        let errors = [0, 1].map(|row| format!(r#"the resolver returned {what} where the field is declared as `{ty}` @ ["rows",{row},"v"]"#));
        check(&run_objects(ty, objects), expected, &errors.each_ref().map(String::as_str));
    }
}

/// `v` is declared as a list of `item`, and objects are refused as the items `refused`: `v` is
/// `value` if an item may be null, and null with the first of the errors if not.
#[track_caller]
fn check_items_refused(item: Ty, objects: Objects, value: &str, refused: &[usize]) {
    for (item, value, refused) in [(item, value, refused), (item.non_null(), "null", &refused[..1])] {
        let expected = format!(r#"{{"rows":[{{"v":{value},"w":1}},{{"v":{value},"w":1}}]}}"#);
        let error = |row, at| format!(r#"the resolver returned an object where the field is declared as `{item}` @ ["rows",{row},"v",{at}]"#);
        let errors: Vec<String> = (0..2).flat_map(|row| refused.iter().map(move |at| error(row, at))).collect();
        check(&run_objects(item.list(), objects), &expected, &errors.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

/// `v` is `value` in both rows, without an error, at a nullable field and at a non-null one.
#[track_caller]
fn check_objects_written(ty: Ty, objects: Objects, value: &str) {
    for ty in [ty, ty.non_null()] {
        let expected = format!(r#"{{"rows":[{{"v":{value},"w":1}},{{"v":{value},"w":1}}]}}"#);
        check(&run_objects(ty, objects), &expected, &[]);
    }
}

const YIELD_ONE: [YieldObjects; 3] = [
    |r, out| out.one(&r.0[0]),
    |_, out| owned(out, Item { id: 1 }),
    |r, out| out.one(Object::from(&r.0[0]).of(CHILD)),
];

const YIELD_MANY: [YieldObjects; 2] = [
    |r, out| all(out, &r.0),
    |_, out| all_owned(out, root().0),
];

const YIELD_NONE: [YieldObjects; 2] = [
    |_, out| out.list(|_| Ok(())),
    |_, out| all_owned(out, Vec::<Item>::new()),
];

const REPORT_ONE: [FrameObjects; 4] = [
    |frame, row, r| drop(frame.at(row).one(&r.0[0])),
    |frame, row, r| drop(frame.at(row).one(Object::from(&r.0[0]).of(CHILD))),
    |frame, row, r| {
        let child = frame.file(&r.0[0]).expect("the field has one position");
        let _ = frame.at(row).one(child);
    },
    |frame, row, r| {
        let child = frame.file(Object::from(&r.0[0]).of(CHILD)).expect("the field was planned for that type");
        let _ = frame.at(row).one(child);
    },
];

const REPORT_MANY: [FrameObjects; 4] = [
    |frame, row, r| drop(all(frame.at(row), &r.0)),
    |frame, row, r| {
        let _ = frame.at(row).list(|items| r.0.iter().try_for_each(|item| items.item().one(Row::of(item))));
    },
    |frame, row, r| {
        let _ = frame.at(row).list(|items| r.0.iter().try_for_each(|item| items.item().one(Object::from(item).of(CHILD))));
    },
    |frame, row, r| {
        let children = [0, 1].map(|index| frame.file(&r.0[index]).expect("the field has one position"));
        let _ = frame.at(row).list(|items| children.into_iter().try_for_each(|child| items.item().one(child)));
    },
];

const REPORT_NONE: [FrameObjects; 2] = [
    |frame, row, _| drop(all::<Item>(frame.at(row), &[])),
    |frame, row, _| drop(frame.at(row).list(|_| Ok(()))),
];

/// Every way there is to do what `yields` and `reports` do.
fn every_way(yields: &[YieldObjects], reports: &[FrameObjects]) -> Vec<Objects> {
    let pure = yields.iter().flat_map(|write| [Objects::InPlace(*write), Objects::Gathered(*write)]);
    pure.chain(reports.iter().map(|report| Objects::Effect(*report))).collect()
}

#[test]
fn an_object_where_none_is_declared() {
    for objects in every_way(&YIELD_ONE, &REPORT_ONE) {
        for ty in [Ty::INT, Ty::STRING, Ty::INT.list(), Ty::INT.list().list()] {
            check_objects_refused(ty, objects, "an object");
        }
    }
}

#[test]
fn an_object_where_a_list_of_objects_is_declared() {
    for objects in every_way(&YIELD_ONE, &REPORT_ONE) {
        for ty in [Ty::OBJECT.list(), Ty::OBJECT.non_null().list(), Ty::OBJECT.list().list()] {
            check_objects_refused(ty, objects, "an object");
        }
    }
}

/// An empty list is a list of objects like any other.
#[test]
fn a_list_of_objects_where_no_list_is_declared() {
    let empty = every_way(&YIELD_NONE, &REPORT_NONE);
    for objects in every_way(&YIELD_MANY, &REPORT_MANY).into_iter().chain(empty) {
        for ty in [Ty::INT, Ty::STRING, Ty::OBJECT] {
            check_objects_refused(ty, objects, "a list");
        }
    }
}

/// The list is as it should be, and each of its items is refused. An empty list has none that
/// could be.
#[test]
fn a_list_of_objects_where_a_list_of_something_else_is_declared() {
    for item in [Ty::INT, Ty::INT.list(), Ty::OBJECT.list(), Ty::OBJECT.non_null().list()] {
        for objects in every_way(&YIELD_MANY, &REPORT_MANY) {
            check_items_refused(item, objects, "[null,null]", &[0, 1]);
        }
        for objects in every_way(&YIELD_NONE, &REPORT_NONE) {
            check_objects_written(item.list(), objects, "[]");
        }
    }
}

/// The list is refused as a whole: what is wrong with its items is not reported as well.
#[test]
fn a_misplaced_list_with_null_and_failed_items() {
    let objects = Objects::Effect(|frame, row, r| {
        let _ = frame.at(row).list(|items| {
            items.item().one(&r.0[0])?;
            items.item().null()?;
            items.item().fail("failed")
        });
    });
    for ty in [Ty::INT, Ty::OBJECT] {
        check_objects_refused(ty, objects, "a list");
    }
}

#[test]
fn objects_of_the_declared_shape_are_written() {
    for objects in every_way(&YIELD_ONE, &REPORT_ONE) {
        check_objects_written(Ty::OBJECT, objects, r#"{"id":1,"x":0}"#);
    }
    for ty in [Ty::OBJECT.list(), Ty::OBJECT.non_null().list()] {
        for objects in every_way(&YIELD_MANY, &REPORT_MANY) {
            check_objects_written(ty, objects, r#"[{"id":1,"x":0},{"id":2,"x":0}]"#);
        }
        for objects in every_way(&YIELD_NONE, &REPORT_NONE) {
            check_objects_written(ty, objects, "[]");
        }
    }
}
