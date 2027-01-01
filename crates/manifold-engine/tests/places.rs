//! Where the field of an error was written: the first place that a plan was told of the field that
//! is innermost in the error's path and that the request includes, and nothing where there is none.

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

/// Field `key` of the root, whose kernel runs where the writer is, or as an effect if it is `stored`.
fn field<'s>(schema: &'s mut Schema, at: Pos, key: &str, ty: Ty, give: Give, stored: bool) -> FieldRef<'s> {
    if stored {
        schema.effect(at, key, ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0))))
    } else {
        schema.pure(at, key, ty, pure_fn(move |root: &Root, _, out| give(root, out)))
    }
}

/// Runs `{ v }`, written at 2:3, with its kernel run where the writer is and then as an effect.
#[track_caller]
fn check_field(ty: Ty, give: Give, data: &str, errors: &[&str]) {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let v = field(&mut schema, query, "v", ty, give, stored).id();
        schema.plan.place(v, When::ALWAYS, place(2, 3));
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
        schema.plan.place(field, When::ALWAYS, at);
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

/// Nor that of the field after it.
#[test]
fn a_field_that_was_told_no_place_is_not_given_that_of_the_next() {
    for untold in ["a", "b", "c"] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        for (line, key) in [(1, "a"), (2, "b"), (3, "c")] {
            let id = schema.pure(query, key, Ty::INT, leaf(|_: &Root, s| s.error("no"))).id();
            if key != untold {
                schema.plan.place(id, When::ALWAYS, place(line, 1));
            }
        }
        let errors = [(1, "a"), (2, "b"), (3, "c")].map(|(line, key)| if key == untold { format!(r#"no @ ["{key}"] nowhere"#) } else { format!(r#"no @ ["{key}"] {line}:1"#) });
        check_places(&schema.build().run(query, &root()), r#"{"a":null,"b":null,"c":null}"#, &errors.each_ref().map(String::as_str));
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
        schema.plan.place(field, When::ALWAYS, place(1, column));
    }
    let bad = schema.pure(item, "bad", Ty::INT, leaf(|_: &Item, s| s.error("no"))).id();
    schema.plan.place(bad, When::ALWAYS, place(4, 2));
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
    schema.plan.place(own, When::ALWAYS, place(1, 3));
    schema.plan.place(other, When::ALWAYS, place(1, 7));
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
    schema.plan.place(first, When::ALWAYS, place(1, 3));
    schema.plan.place(second, When::ALWAYS, place(1, 9));
    let errors = [r#"no @ ["first"] 1:3"#, r#"`second` could not be resolved because `first` failed @ ["second"] 1:9"#];
    check_places(&schema.build().run(query, &root()), r#"{"first":null,"second":null}"#, &errors);
}

// ---- Several occurrences ----------------------------------------------------------------

/// A request for which the conditions `on` hold.
fn on(on: &[u32]) -> Request<'static> {
    on.iter().fold(Request::default(), |request, bit| request.condition(*bit))
}

/// Runs a plan for a request for which the conditions `held` hold, as a query and as a mutation.
#[track_caller]
fn check_on(ready: &Ready, at: Pos, held: &[u32], data: &str, errors: &[&str]) {
    check_places(&ready.run_with(at, &root(), on(held)), data, errors);
    check_places(&block_on(ready.execute_serial(at, &root(), on(held))), data, errors);
}

/// Checks `{ v v v }`, one `v` under each of `whens`: the first is written at 1:1, the second at 2:1,
/// and so on. Each of `requests` is the conditions that hold, the data and the errors, and all are
/// requests of one plan.
#[track_caller]
fn check_occurrences(ty: Ty, give: Give, whens: &[When], requests: &[(&[u32], &str, &[&str])]) {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let v = field(&mut schema, query, "v", ty, give, stored).when(whens[0]).id();
        whens[1..].iter().for_each(|when| schema.plan.also(v, *when));
        for (line, when) in (1..).zip(whens) {
            schema.plan.place(v, *when, place(line, 1));
        }
        let ready = schema.build();
        for (held, data, errors) in requests {
            check_on(&ready, query, held, data, errors);
        }
    }
}

const NULL: &str = r#"{"v":null}"#;

/// `{ v @include(if: $x)  v @include(if: $y)  v }`, and others like it.
#[test]
fn an_error_is_at_the_first_occurrence_that_the_request_includes() {
    let fails: Give = |_, out| out.fail("no");
    let [first, second, third]: [&[&str]; 3] = [&[r#"no @ ["v"] 1:1"#], &[r#"no @ ["v"] 2:1"#], &[r#"no @ ["v"] 3:1"#]];
    let [x, y, last] = [0, 1, 62].map(When::bit);
    check_occurrences(Ty::INT, fails, &[x, y, When::ALWAYS], &[(&[], NULL, third), (&[0], NULL, first), (&[1], NULL, second), (&[0, 1], NULL, first), (&[2, 62], NULL, third)]);
    // None after one that is always there is ever the first.
    check_occurrences(Ty::INT, fails, &[x, When::ALWAYS, y], &[(&[], NULL, second), (&[0], NULL, first), (&[1], NULL, second), (&[0, 1], NULL, first)]);
    check_occurrences(Ty::INT, fails, &[When::ALWAYS, x, When::ALWAYS], &[(&[], NULL, first), (&[0], NULL, first)]);
    // Conditions of any number, in another order than their numbers, and any of several.
    check_occurrences(Ty::INT, fails, &[last, y.or(x), y], &[(&[0], NULL, second), (&[1], NULL, second), (&[62], NULL, first), (&[0, 62], NULL, first)]);
    // Left out altogether, the field has no error.
    check_occurrences(Ty::INT, fails, &[y, last], &[(&[], "{}", &[]), (&[0], "{}", &[]), (&[1], NULL, first), (&[62], NULL, second)]);
    check_occurrences(Ty::INT, fails, &[When::NEVER, x], &[(&[], "{}", &[]), (&[0], NULL, second)]);
}

#[test]
fn an_error_of_an_item_or_in_a_value_delivered_whole_is_at_the_occurrence_of_its_field() {
    let whens = [When::bit(4), When::bit(2), When::ALWAYS];
    let items: Give = |_, out| out.list(|items| items.item().fail("one").and_then(|()| items.item().leaf(|s| s.error("two"))));
    let data = r#"{"v":[null,null]}"#;
    let requests: [(&[u32], &str, &[&str]); 3] = [
        (&[], data, &[r#"one @ ["v",0] 3:1"#, r#"two @ ["v",1] 3:1"#]),
        (&[2], data, &[r#"one @ ["v",0] 2:1"#, r#"two @ ["v",1] 2:1"#]),
        (&[2, 4], data, &[r#"one @ ["v",0] 1:1"#, r#"two @ ["v",1] 1:1"#]),
    ];
    check_occurrences(Ty::INT.list(), items, &whens, &requests);
    let whole: Give = |_, out| out.raw(Raw::new(r#"{"v":null}"#).error("in it", vec![PathStep::Key("v".to_owned())]).error("all", vec![]));
    let data = r#"{"v":{"v":null}}"#;
    let requests: [(&[u32], &str, &[&str]); 3] = [
        (&[], data, &[r#"in it @ ["v","v"] 3:1"#, r#"all @ ["v"] 3:1"#]),
        (&[2], data, &[r#"in it @ ["v","v"] 2:1"#, r#"all @ ["v"] 2:1"#]),
        (&[4], data, &[r#"in it @ ["v","v"] 1:1"#, r#"all @ ["v"] 1:1"#]),
    ];
    check_occurrences(Ty::SCALAR, whole, &whens, &requests);
}

/// A plan is told the places of a field apart from its occurrences, and may be told too few.
#[test]
fn a_field_whose_places_are_all_left_out_has_none() {
    for stored in [false, true] {
        let told = |whens: &[When]| {
            let mut schema = Schema::new();
            let query = schema.position::<Root>();
            let v = field(&mut schema, query, "v", Ty::INT, |_, out| out.fail("no"), stored).id();
            for (line, when) in (1..).zip(whens) {
                schema.plan.place(v, *when, place(line, 1));
            }
            (schema.build(), query)
        };
        let (ready, at) = told(&[When::bit(0)]);
        for (held, place) in [(&[][..], "nowhere"), (&[1], "nowhere"), (&[0], "1:1")] {
            check_on(&ready, at, held, NULL, &[&format!(r#"no @ ["v"] {place}"#)]);
        }
        let (ready, at) = told(&[When::NEVER, When::bit(1), When::bit(0)]);
        for (held, place) in [(&[][..], "nowhere"), (&[0], "3:1"), (&[1], "2:1"), (&[0, 1], "2:1")] {
            check_on(&ready, at, held, NULL, &[&format!(r#"no @ ["v"] {place}"#)]);
        }
    }
}

/// `{ items @include(if: $x) { bad @include(if: $y) }  items { bad } }`, at 1:1, 2:2, 3:3 and 4:4:
/// a condition is the request's, however deep the field is. A null that goes up to the root leaves
/// the error at its field.
#[test]
fn a_field_below_another_is_at_its_own_occurrence() {
    for stored in [false, true] {
        for (ty, data) in [(Ty::INT, r#"{"items":[{"bad":1},{"bad":null}]}"#), (Ty::INT.non_null(), "null")] {
            let give = |item: &Item, s: &mut Sink| if item.id == 2 { s.error("no") } else { s.int(item.id) };
            let mut schema = Schema::new();
            let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
            let items = schema.pure(query, "items", Ty::OBJECT.non_null().list().non_null(), list(|root: &Root| &root.items)).child(item).when(When::bit(0)).id();
            let bad = if stored { schema.effect(item, "bad", ty, effect_leaf(give)) } else { schema.pure(item, "bad", ty, leaf(give)) }.when(When::bit(1)).id();
            schema.plan.also(items, When::ALWAYS);
            schema.plan.also(bad, When::ALWAYS);
            for (field, when, line) in [(items, When::bit(0), 1), (bad, When::bit(1), 2), (items, When::ALWAYS, 3), (bad, When::ALWAYS, 4)] {
                schema.plan.place(field, when, place(line, line));
            }
            let ready = schema.build();
            for (held, at) in [(&[][..], "4:4"), (&[0], "4:4"), (&[1], "2:2"), (&[0, 1], "2:2")] {
                check_on(&ready, query, held, data, &[&format!(r#"no @ ["items",1,"bad"] {at}"#)]);
            }
            // What is found at the field around it, which is that the response is too large, is at
            // the occurrence of that one.
            for (held, at) in [(&[][..], "3:3"), (&[1], "3:3"), (&[0], "1:1"), (&[0, 1], "1:1")] {
                let response = ready.run_with(query, &root(), on(held).budget(Budget { bytes: 5, ..Budget::UNLIMITED }));
                check_places(&response, "null", &[&format!(r#"the response is larger than its budget of 5 bytes @ ["items",0] {at}"#)]);
            }
        }
    }
}

/// The places of many fields, told in an order that is not that of the fields: the first occurrence
/// of each field, from the last field to the first, then the second of each, here and there, and so
/// on. Each field keeps its own, in their order. Some fields among them are given no place.
#[test]
fn many_fields_have_each_their_own_places() {
    const FIELDS: u32 = if cfg!(miri) { 30 } else { 300 };
    let told_of = |number: u32| number % 7 != 3 && number != 0 && number != FIELDS - 1;
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let fields: Vec<FieldId> = (0..FIELDS).map(|number| field(&mut schema, query, &format!("f{number}"), Ty::INT, |_, out| out.fail("no"), stored).id()).collect();
        let mut tell = |number: u32, occurrence: u32, when: When| {
            if told_of(number) {
                schema.plan.place(fields[number as usize], when, place(number, occurrence));
            }
        };
        (0..FIELDS).rev().for_each(|number| tell(number, 1, When::bit(number % 3)));
        for (occurrence, when) in [(2, When::bit(1)), (3, When::bit(2)), (4, When::ALWAYS), (5, When::ALWAYS)] {
            // 7 and the number of fields have no divisor in common, so this comes to each of them.
            (0..FIELDS).for_each(|number| tell(number * 7 % FIELDS, occurrence, when));
        }
        let ready = schema.build();
        let data: Vec<String> = (0..FIELDS).map(|number| format!(r#""f{number}":null"#)).collect();
        let data = format!("{{{}}}", data.join(","));
        for held in [&[][..], &[0], &[1], &[2], &[0, 2], &[0, 1, 2]] {
            let occurrence = |number: u32| match held {
                held if held.contains(&(number % 3)) => 1,
                held if held.contains(&1) => 2,
                held if held.contains(&2) => 3,
                _ => 4,
            };
            let at = |number: u32| if told_of(number) { format!("{number}:{}", occurrence(number)) } else { "nowhere".to_owned() };
            let errors: Vec<String> = (0..FIELDS).map(|number| format!(r#"no @ ["f{number}"] {}"#, at(number))).collect();
            check_on(&ready, query, held, &data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
        }
    }
}

/// So is the error of a field that did not run, here in a mutation that was stopped before it began.
#[test]
fn what_a_stop_leaves_out_is_at_the_first_occurrence_that_the_request_includes() {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        for (line, key) in [(1, "a"), (2, "b")] {
            let id = field(&mut schema, query, key, Ty::INT, |_, out| out.fail("no"), stored).when(When::bit(line)).id();
            schema.plan.also(id, When::ALWAYS);
            schema.plan.place(id, When::bit(line), place(line, 1));
            schema.plan.place(id, When::ALWAYS, place(line, 9));
        }
        let (ready, stop) = (schema.build(), Stop::new());
        stop.now();
        for (held, [a, b]) in [(&[][..], ["1:9", "2:9"]), (&[1], ["1:1", "2:9"]), (&[2], ["1:9", "2:1"]), (&[1, 2], ["1:1", "2:1"])] {
            let ran = [format!(r#"no @ ["a"] {a}"#), format!(r#"no @ ["b"] {b}"#)];
            let data = r#"{"a":null,"b":null}"#;
            check_on(&ready, query, held, data, &[&ran[0], &ran[1]]);
            let response = block_on(ready.execute_serial(query, &root(), on(held).stop(&stop)));
            let left: Vec<String> = [("a", a), ("b", b)].map(|(key, at)| format!(r#"field `{key}` was not resolved: the request was stopped @ ["{key}"] {at}"#)).into();
            check_places(&response, data, &[&left[0], &left[1]]);
        }
    }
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
        schema.plan.place(field, When::ALWAYS, place(line, 1));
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
    schema.plan.place(kids, When::ALWAYS, place(1, 3));
    schema.plan.place(mark, When::ALWAYS, place(2, 5));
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
        schema.plan.place(field, When::ALWAYS, place(1, column));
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
fn of_places_under_one_condition_the_one_that_is_told_first_stands() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let [a, b] = ["a", "b"].map(|key| schema.pure(query, key, Ty::INT, leaf(|_: &Root, s| s.error("no"))).id());
    // In another order than that of the fields, and any numbers at all: the engine reads none.
    for (field, at) in [(b, place(0, u32::MAX)), (a, place(1, 1)), (b, place(9, 9))] {
        schema.plan.place(field, When::ALWAYS, at);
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
    other.plan.place(field, When::ALWAYS, place(1, 1));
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
    assert!(catch_unwind(AssertUnwindSafe(|| other.plan.place(field, When::ALWAYS, place(1, 1)))).is_err());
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
