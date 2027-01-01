//! Where the field of an error was written: the place that a plan was told of the field that is
//! innermost in the error's path, and nothing where it was told none.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};

use common::*;
use manifold_engine::*;

struct Item {
    id: i64,
}

struct Root {
    items: Vec<Item>,
}

fn root() -> Root {
    Root { items: [1, 2].map(|id| Item { id }).into() }
}

const fn place(line: u32, column: u32) -> Place {
    Place { line, column }
}

/// Checks the data and the errors, each as `message @ [path] line:column`, or `nowhere`.
#[track_caller]
fn check_places(response: &Response, data: &str, errors: &[&str]) {
    let at = |place: Option<Place>| place.map_or("nowhere".to_owned(), |place| format!("{}:{}", place.line, place.column));
    let found: Vec<String> = response.errors.iter().map(|error| format!("{} @ {} {}", error.message, error.path_json(), at(error.place))).collect();
    assert_eq!(found, errors);
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), data);
}

type Give = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;

/// Runs `{ v }`, written at 2:3, with its kernel run where the writer is and then as an effect.
#[track_caller]
fn check_field(ty: Ty, give: Give, data: &str, errors: &[&str]) {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let v = if stored {
            schema.effect(query, "v", ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0)))).id()
        } else {
            schema.pure(query, "v", ty, pure_fn(move |root: &Root, _, out| give(root, out))).id()
        };
        schema.plan.place(v, place(2, 3));
        check_places(&schema.build().run(query, &root()), data, errors);
    }
}

// ---- One field --------------------------------------------------------------------------

#[test]
fn an_error_of_a_leaf_has_the_place_of_its_field() {
    check_field(Ty::INT, |_, out| out.fail("no"), r#"{"v":null}"#, &[r#"no @ ["v"] 2:3"#]);
    check_field(Ty::INT, |_, out| out.leaf(|s| s.error("no")), r#"{"v":null}"#, &[r#"no @ ["v"] 2:3"#]);
    // Errors that the engine finds, of each kind.
    check_field(Ty::INT.non_null(), |_, out| out.null(), "null", &[r#"a non-null field resolved to null @ ["v"] 2:3"#]);
    check_field(Ty::INT, |_, out| out.leaf(|s| s.int(1 << 31)), r#"{"v":null}"#, &[r#"Int cannot represent the value 2147483648 @ ["v"] 2:3"#]);
    check_field(Ty::INT, |_, out| out.leaf(|s| s.str("1")), r#"{"v":null}"#, &[r#"the resolver returned a string where the field is declared as `Int` @ ["v"] 2:3"#]);
}

#[test]
fn an_error_of_an_item_has_the_place_of_the_list() {
    let items: Give = |_, out| {
        out.list(|items| {
            items.item().leaf(|s| s.int(1))?;
            items.item().fail("one")?;
            items.item().leaf(|s| s.error("two"))
        })
    };
    check_field(Ty::INT.list(), items, r#"{"v":[1,null,null]}"#, &[r#"one @ ["v",1] 2:3"#, r#"two @ ["v",2] 2:3"#]);
    let nested: Give = |_, out| out.list(|items| items.item().list(|items| items.item().null().and_then(|()| items.item().fail("deep"))));
    check_field(Ty::INT.list().list(), nested, r#"{"v":[[null,null]]}"#, &[r#"deep @ ["v",0,1] 2:3"#]);
    // The null takes the list with it, and the error stays where the null was.
    check_field(Ty::INT.non_null().list(), |_, out| out.list(|items| items.item().null()), r#"{"v":null}"#, &[r#"a non-null list item resolved to null @ ["v",0] 2:3"#]);
}

/// The keys in a value that a kernel delivers whole are not fields of the plan, whatever they are
/// called: the innermost field is the one whose kernel it is.
#[test]
fn an_error_inside_a_value_delivered_whole_has_the_place_of_its_field() {
    let whole: Give = |_, out| {
        let key = |key: &str| PathStep::Key(key.to_owned());
        out.raw(Raw::new(r#"{"v":[{"own":null}],"w":null}"#).error("in it", vec![key("v"), PathStep::Index(0), key("own")]).error("beside", vec![key("w")]).error("all", vec![]))
    };
    check_field(Ty::SCALAR, whole, r#"{"v":{"v":[{"own":null}],"w":null}}"#, &[r#"in it @ ["v","v",0,"own"] 2:3"#, r#"beside @ ["v","w"] 2:3"#, r#"all @ ["v"] 2:3"#]);
    let item: Give = |_, out| out.list(|items| items.item().raw(Raw::new(r#"{"a":null}"#).error("no", vec![PathStep::Key("a".to_owned())])));
    check_field(Ty::SCALAR.list(), item, r#"{"v":[{"a":null}]}"#, &[r#"no @ ["v",0,"a"] 2:3"#]);
}

// ---- Fields below fields ----------------------------------------------------------------

/// `{ items { id bad } }`, where `bad` fails for item 2. `stored` says whether `bad` is an effect.
/// The places are 1:1 for `items`, 2:5 for `id` and 3:5 for `bad`, given if `told` says so.
fn below(items: Ty, bad: Ty, stored: bool, told: [bool; 3]) -> (Ready, Pos) {
    let give = |item: &Item, s: &mut Sink| if item.id == 2 { s.error("bad") } else { s.int(item.id) };
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    let items = schema.pure(query, "items", items, list(|root: &Root| &root.items)).child(item).id();
    let id = schema.pure(item, "id", Ty::INT, leaf(|item: &Item, s| s.int(item.id))).id();
    let bad = if stored { schema.effect(item, "bad", bad, effect_leaf(give)).id() } else { schema.pure(item, "bad", bad, leaf(give)).id() };
    for ((field, at), _) in [(items, place(1, 1)), (id, place(2, 5)), (bad, place(3, 5))].into_iter().zip(told).filter(|(_, told)| *told) {
        schema.plan.place(field, at);
    }
    (schema.build(), query)
}

const DATA: &str = r#"{"items":[{"id":1,"bad":1},{"id":2,"bad":null}]}"#;

#[test]
fn a_field_of_an_object_in_a_list_has_its_own_place() {
    for stored in [false, true] {
        let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, stored, [true; 3]);
        check_places(&ready.run(at, &root()), DATA, &[r#"bad @ ["items",1,"bad"] 3:5"#]);
    }
}

/// What a null at a non-null field costs is further up. The error is told where it came from.
#[test]
fn an_error_that_travels_up_keeps_the_place_of_its_field() {
    for stored in [false, true] {
        for (items, data) in
            [(Ty::OBJECT.list(), r#"{"items":[{"id":1,"bad":1},null]}"#), (Ty::OBJECT.non_null().list(), r#"{"items":null}"#), (Ty::OBJECT.non_null().list().non_null(), "null")]
        {
            let (ready, at) = below(items, Ty::INT.non_null(), stored, [true; 3]);
            check_places(&ready.run(at, &root()), data, &[r#"bad @ ["items",1,"bad"] 3:5"#]);
        }
    }
}

#[test]
fn a_plan_that_was_told_no_places_has_none() {
    for stored in [false, true] {
        let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, stored, [false; 3]);
        check_places(&ready.run(at, &root()), DATA, &[r#"bad @ ["items",1,"bad"] nowhere"#]);
    }
}

/// A field that has no place is not given that of the field around it, nor of one beside it.
#[test]
fn a_field_that_was_told_no_place_has_none() {
    for (told, expected) in [([true, true, false], "nowhere"), ([true, false, false], "nowhere"), ([false, false, true], "3:5"), ([false, true, true], "3:5")] {
        for stored in [false, true] {
            let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, stored, told);
            check_places(&ready.run(at, &root()), DATA, &[&format!(r#"bad @ ["items",1,"bad"] {expected}"#)]);
        }
    }
}

/// One position reached through two fields: its fields are written once, and have that place at
/// every path.
#[test]
fn a_position_that_two_fields_share_has_one_place_for_each_of_its_fields() {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    for (column, key) in [(1, "a"), (9, "b")] {
        let field = schema.pure(query, key, Ty::OBJECT, object(|root: &Root| &root.items[0])).child(item).id();
        schema.plan.place(field, place(1, column));
    }
    let bad = schema.pure(item, "bad", Ty::INT, leaf(|_: &Item, s| s.error("no"))).id();
    schema.plan.place(bad, place(4, 2));
    check_places(&schema.build().run(query, &root()), r#"{"a":{"bad":null},"b":{"bad":null}}"#, &[r#"no @ ["a","bad"] 4:2"#, r#"no @ ["b","bad"] 4:2"#]);
}

// ---- Effects of several fields ----------------------------------------------------------

#[test]
fn a_provided_field_has_its_own_place() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let both = effect(|frame, _| {
        let _ = frame.at(0).fail("own");
        let _ = frame.provided(0).at(0).list(|items| items.item().fail("other"));
    });
    let own = schema.effect(query, "own", Ty::INT, both).id();
    let other = schema.plan.provided(query, "other", Ty::INT.list(), own).id();
    schema.plan.place(own, place(1, 3));
    schema.plan.place(other, place(1, 7));
    check_places(&schema.build().run(query, &root()), r#"{"own":null,"other":[null]}"#, &[r#"own @ ["own"] 1:3"#, r#"other @ ["other",0] 1:7"#]);
}

/// The field that could not be resolved for want of the other is wrong at its own place.
#[test]
fn a_field_that_needs_another_has_its_own_place() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let first = schema.effect(query, "first", Ty::INT, effect_leaf(|_: &Root, s| s.error("no"))).id();
    let second = schema.effect(query, "second", Ty::INT, effect(|_, _| {})).id();
    schema.plan.needs(second, first);
    schema.plan.place(first, place(1, 3));
    schema.plan.place(second, place(1, 9));
    let errors = [r#"no @ ["first"] 1:3"#, r#"`second` could not be resolved because `first` failed @ ["second"] 1:9"#];
    check_places(&schema.build().run(query, &root()), r#"{"first":null,"second":null}"#, &errors);
}

// ---- Requests ---------------------------------------------------------------------------

#[test]
fn a_serial_request_places_its_errors_the_same() {
    for stored in [false, true] {
        let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, stored, [true; 3]);
        check_places(&block_on(ready.execute_serial(at, &root(), Request::default())), DATA, &[r#"bad @ ["items",1,"bad"] 3:5"#]);
    }
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for (line, key) in [(1, "a"), (2, "b")] {
        let field = schema.effect(query, key, Ty::INT, effect_leaf(move |_: &Root, s| s.error(key))).id();
        schema.plan.place(field, place(line, 1));
    }
    let ready = schema.build();
    check_places(&block_on(ready.execute_serial(query, &root(), Request::default())), r#"{"a":null,"b":null}"#, &[r#"a @ ["a"] 1:1"#, r#"b @ ["b"] 2:1"#]);
    // Stopped before it began, each field is an error of its own.
    let stop = Stop::new();
    stop.now();
    let response = block_on(ready.execute_serial(query, &root(), Request::default().stop(&stop)));
    let errors = [r#"field `a` was not resolved: the request was stopped @ ["a"] 1:1"#, r#"field `b` was not resolved: the request was stopped @ ["b"] 2:1"#];
    check_places(&response, r#"{"a":null,"b":null}"#, &errors);
}

/// `{ kids { mark } }`, where `mark` is an effect that costs a point for each kid.
fn kids() -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    let kids = schema.pure(query, "kids", Ty::OBJECT.list(), list(|root: &Root| &root.items)).child(item).id();
    let mark = schema.effect(item, "mark", Ty::INT, effect_leaf(|item: &Item, s| s.int(item.id))).cost(1).id();
    schema.plan.place(kids, place(1, 3));
    schema.plan.place(mark, place(2, 5));
    (schema.build(), query)
}

/// Runs [`kids`], which is cut short for `cut` before `field` is resolved, at each of `errors`:
/// a path and a place.
#[track_caller]
fn check_cut(request: Request<'_>, cut: Cut, data: &str, field: &str, errors: &[&str]) {
    let (ready, at) = kids();
    let response = ready.run_with(at, &root(), request);
    assert_eq!(response.cut, Some(cut));
    assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut));
    let errors: Vec<String> = errors.iter().map(|at| format!("field `{field}` was not resolved: {cut} @ {at}")).collect();
    check_places(&response, data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
}

#[test]
fn what_a_cut_leaves_out_has_the_place_of_its_field() {
    let marks = [r#"["kids",0,"mark"] 2:5"#, r#"["kids",1,"mark"] 2:5"#];
    let data = r#"{"kids":[{"mark":null},{"mark":null}]}"#;
    let stop = Stop::new();
    stop.now();
    check_cut(Request::default().stop(&stop), Cut::Stop, r#"{"kids":null}"#, "kids", &[r#"["kids"] 1:3"#]);
    check_cut(Request::default().budget(Budget { points: 1, ..Budget::UNLIMITED }), Cut::Points, data, "mark", &marks);
    check_cut(Request::default().budget(Budget { objects: 1, ..Budget::UNLIMITED }), Cut::Objects, r#"{"kids":null}"#, "kids", &[r#"["kids"] 1:3"#]);
}

/// A response that is too long is refused whole. Where that is noticed while an object is written,
/// the error is there, and has the place of the field that the object is of; found out at the end,
/// it is at no field and has no place.
#[test]
fn a_response_that_is_too_large() {
    let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, false, [true; 3]);
    let run = |bytes: usize| ready.run_with(at, &Root { items: vec![Item { id: 1 }] }, Request::default().budget(Budget { bytes, ..Budget::UNLIMITED }));
    let whole = r#"{"items":[{"id":1,"bad":1}]}"#;
    check_places(&run(whole.len()), whole, &[]);
    for (bytes, at) in [(whole.len() - 1, "[] nowhere"), (5, r#"["items",0] 1:1"#)] {
        let response = run(bytes);
        assert_eq!(response.cut, Some(Cut::Bytes));
        check_places(&response, "null", &[&format!("the response is larger than its budget of {bytes} bytes @ {at}")]);
    }
}

/// An error that is not listed is counted, and takes no place from one that is.
#[test]
fn errors_beyond_the_budget_leave_the_places_of_the_others() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for (column, key) in [(3, "a"), (5, "b"), (7, "c")] {
        let field = schema.pure(query, key, Ty::INT, leaf(move |_: &Root, s| s.error(key))).id();
        schema.plan.place(field, place(1, column));
    }
    let ready = schema.build();
    let all = [r#"a @ ["a"] 1:3"#, r#"b @ ["b"] 1:5"#, r#"c @ ["c"] 1:7"#];
    for errors in 0..=3 {
        let response = ready.run_with(query, &root(), Request::default().budget(Budget { errors, ..Budget::UNLIMITED }));
        check_places(&response, r#"{"a":null,"b":null,"c":null}"#, &all[..errors]);
        assert_eq!(response.unlisted, 3 - errors);
    }
}

// ---- Telling a plan ---------------------------------------------------------------------

#[test]
fn the_place_that_is_told_last_stands() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let [a, b] = ["a", "b"].map(|key| schema.pure(query, key, Ty::INT, leaf(|_: &Root, s| s.error("no"))).id());
    // In another order than that of the fields, and any numbers at all: the engine reads none.
    for (field, at) in [(b, place(9, 9)), (a, place(1, 1)), (b, place(0, u32::MAX))] {
        schema.plan.place(field, at);
    }
    check_places(&schema.build().run(query, &root()), r#"{"a":null,"b":null}"#, &[r#"no @ ["a"] 1:1"#, r#"no @ ["b"] 0:4294967295"#]);
}

#[test]
#[should_panic(expected = "this field belongs to another plan")]
fn a_field_of_another_plan_has_no_place_here() {
    let [mut one, mut other] = [(); 2].map(|()| Schema::new());
    let query = one.position::<Root>();
    let field = one.pure(query, "v", Ty::INT, leaf(|_: &Root, s| s.null())).id();
    other.position::<Root>();
    other.plan.place(field, place(1, 1));
}

/// A place is told of a field and of nothing else in the plan: the plan prints the same.
#[test]
fn a_place_does_not_change_the_plan() {
    let [(told, _), (untold, _)] = [[true; 3], [false; 3]].map(|told| below(Ty::OBJECT.list(), Ty::INT, true, told));
    assert_eq!(told.plan.to_string(), untold.plan.to_string());
}

/// A field of another plan has the number of one that is added here later, which is not told its
/// place.
#[test]
fn a_refused_place_leaves_the_builder_as_it_was() {
    let [mut one, mut other] = [(); 2].map(|()| Schema::new());
    let query = one.position::<Root>();
    let field = one.pure(query, "v", Ty::INT, leaf(|_: &Root, s| s.error("no"))).id();
    assert!(catch_unwind(AssertUnwindSafe(|| other.plan.place(field, place(1, 1)))).is_err());
    let at = other.position::<Root>();
    other.pure(at, "v", Ty::INT, leaf(|_: &Root, s| s.error("no")));
    check_places(&other.build().run(at, &root()), r#"{"v":null}"#, &[r#"no @ ["v"] nowhere"#]);
}

// ---- Errors as values -------------------------------------------------------------------

/// Errors that differ in their places alone differ, and a place is printed if there is one.
/// (`errors.rs` has the rest of both.)
#[test]
fn an_error_is_compared_and_printed_with_its_place() {
    let run = |told| {
        let (ready, at) = below(Ty::OBJECT.list(), Ty::INT, false, told);
        ready.run(at, &root()).errors.remove(0)
    };
    let (placed, unplaced) = (run([true; 3]), run([false; 3]));
    assert_eq!(placed, run([false, false, true]));
    assert_eq!(unplaced, run([true, true, false]));
    assert_ne!(placed, unplaced);
    assert_eq!(placed, Error { place: Some(place(3, 5)), ..unplaced.clone() });
    for other in [place(3, 6), place(4, 5)] {
        assert_ne!(placed, Error { place: Some(other), ..placed.clone() });
    }
    let printed = r#"Error { message: "bad", path: [Key("items"), Index(1), Key("bad")], kind: Failed, source: false"#;
    assert_eq!(format!("{unplaced:?}"), format!("{printed} }}"));
    assert_eq!(format!("{placed:?}"), format!("{printed}, place: Place {{ line: 3, column: 5 }} }}"));
}
