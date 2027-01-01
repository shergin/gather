//! Fields of enums: a kernel writes the name of a value, and it is held to the names that the
//! enum has.

mod common;

use std::sync::Arc;

use common::*;
use manifold_engine::ErrorKind::{Mistake, Null};
use manifold_engine::*;

struct Root;

const NULL_FIELD: &str = "a non-null field resolved to null";
const NULL_ITEM: &str = "a non-null list item resolved to null";

/// Declares `Color`, after another enum that has none of its names: a type that lost which one it is of
/// would be the other.
fn color(plan: &mut PlanBuilder) -> Ty {
    plan.enumeration(Enumeration::new("Other", ["OTHER"]));
    plan.enumeration(Enumeration::new("Color", ["RED", "GREEN", "BLUE"]))
}

/// The data, and each error by its kind, its message and its path.
#[track_caller]
fn check_kinds(response: &Response, data: &str, errors: &[(ErrorKind, &str, &str)]) {
    let paths: Vec<String> = response.errors.iter().map(Error::path_json).collect();
    let found: Vec<(ErrorKind, &str, &str)> = response.errors.iter().zip(&paths).map(|(error, path)| (error.kind, &*error.message, &**path)).collect();
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), data);
    assert_eq!(found, errors);
}

/// Runs `{ a { v } }` where `a` is nullable and `v` is of the type that `declare` gives. `give` is
/// the kernel of `v`: a pure one, which writes in place, and an effect, whose result is stored. Each
/// runs with `execute` and with `execute_serial`, and all of them must answer the same.
#[track_caller]
fn check_field(declare: impl Fn(&mut PlanBuilder) -> Ty, give: impl for<'y, 'a> Fn(Yield<'y, 'a>) -> Flow + Copy + Send + Sync + 'static, data: &str, errors: &[(ErrorKind, &str, &str)]) {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let (query, a) = (schema.position::<Root>(), schema.position::<Root>());
        let ty = declare(&mut schema.plan);
        schema.pure(query, "a", Ty::OBJECT, object(|root: &Root| root)).child(a);
        if stored {
            schema.effect(a, "v", ty, effect(move |frame, _| _ = give(frame.at(0))));
        } else {
            schema.pure(a, "v", ty, pure_fn(move |_: &Root, _, out| give(out)));
        }
        let ready = schema.build();
        let (response, frames) = ready.run_observed(query, &Root);
        assert_eq!(frames.at(a).len(), usize::from(stored));
        check_kinds(&response, data, errors);
        check_kinds(&block_on(ready.execute_serial(query, &Root, Request::default())), data, errors);
    }
}

/// Like [`check_field`], for a leaf of the type that `wrap` makes of the nullable `Color`.
#[track_caller]
fn check_color(wrap: fn(Ty) -> Ty, write: impl Fn(&mut Sink) -> Flow + Copy + Send + Sync + 'static, data: &str, errors: &[(ErrorKind, &str, &str)]) {
    check_field(|plan| wrap(color(plan)), move |out| out.leaf(write), data, errors);
}

/// Runs `{ v }` once for each of `fields`: its key, its type, and the string that is written.
fn strings(declare: impl FnOnce(&mut PlanBuilder) -> Vec<(&'static str, Ty, &'static str)>, stored: bool) -> Response {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for (key, ty, value) in declare(&mut schema.plan) {
        if stored {
            schema.effect(query, key, ty, effect_leaf(move |_: &Root, s| s.str(value)));
        } else {
            schema.pure(query, key, ty, leaf(move |_: &Root, s| s.str(value)));
        }
    }
    schema.build().run(query, &Root)
}

/// Writes `name`, or a null.
fn write(s: &mut Sink, name: Option<&str>) -> Flow {
    match name {
        Some(name) => s.str(name),
        None => s.null(),
    }
}

// ---- Names ------------------------------------------------------------------------------

#[test]
fn every_name_of_an_enum_is_written_as_a_string() {
    for name in ["RED", "GREEN", "BLUE"] {
        for wrap in [|ty| ty, Ty::non_null] {
            check_color(wrap, move |s| s.str(name), &format!(r#"{{"a":{{"v":"{name}"}}}}"#), &[]);
        }
    }
}

#[test]
fn a_name_that_the_enum_lacks_is_a_mistake() {
    let error = (Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["a","v"]"#);
    check_color(|ty| ty, |s| s.str("PINK"), r#"{"a":{"v":null}}"#, &[error]);
    check_color(Ty::non_null, |s| s.str("PINK"), r#"{"a":null}"#, &[error]);
}

/// Case and white space matter, and neither a part of a name nor more than one is a name.
#[test]
fn a_name_is_the_whole_name() {
    for name in ["red", "Red", " RED", "RED ", "", "RE", "REDD", "\"RED\"", "RED\0"] {
        let message = format!("the resolver returned `{name}`, and `Color` has no such value");
        check_color(|ty| ty, move |s| s.str(name), r#"{"a":{"v":null}}"#, &[(Mistake, &message, r#"["a","v"]"#)]);
    }
}

/// The message quotes 40 characters at most, however many bytes each of them has.
#[test]
fn a_long_name_is_cut_between_characters() {
    // The name is `part` over and over, and then `rest`: each kernel makes it for itself.
    for (part, times, rest, quoted) in [
        ("x", 40, "", "x".repeat(40)),
        ("x", 41, "", "x".repeat(40) + "..."),
        ("é漢😀x", 10, "", "é漢😀x".repeat(10)),
        ("é漢😀x", 10, "é", "é漢😀x".repeat(10) + "..."),
        ("漢", 500, "", "漢".repeat(40) + "..."),
    ] {
        let message = format!("the resolver returned `{quoted}`, and `Color` has no such value");
        check_color(|ty| ty, move |s| s.str(&(part.repeat(times) + rest)), r#"{"a":{"v":null}}"#, &[(Mistake, &message, r#"["a","v"]"#)]);
    }
}

/// The engine takes any text for a name, and writes it as JSON like any other string.
#[test]
fn a_name_is_escaped_and_may_be_long() {
    const NAMES: [&str; 3] = ["a\"b\\c\n", "漢é😀", "A_NAME_THAT_IS_LONGER_THAN_WHAT_A_MESSAGE_WOULD_QUOTE_OF_IT"];
    for (name, json) in NAMES.into_iter().zip([r#""a\"b\\c\n""#, r#""漢é😀""#, r#""A_NAME_THAT_IS_LONGER_THAN_WHAT_A_MESSAGE_WOULD_QUOTE_OF_IT""#]) {
        check_field(|plan| plan.enumeration(Enumeration::new("Odd", NAMES)), move |out| out.leaf(|s| s.str(name)), &format!(r#"{{"a":{{"v":{json}}}}}"#), &[]);
    }
}

#[test]
fn an_enum_without_values_takes_no_name() {
    let error = (Mistake, "the resolver returned ``, and `Never` has no such value", r#"["a","v"]"#);
    check_field(|plan| plan.enumeration(Enumeration::new("Never", [])), |out| out.leaf(|s| s.str("")), r#"{"a":{"v":null}}"#, &[error]);
}

/// Two enums that share a value. A name of one is no name of the other.
#[test]
fn every_enum_of_a_plan_has_its_own_names() {
    for stored in [false, true] {
        let response = strings(
            |plan| {
                let color = color(plan);
                let mood = plan.enumeration(Enumeration::new("Mood", ["CALM", "BLUE"]));
                vec![
                    ("color", color, "RED"),
                    ("mood", mood, "CALM"),
                    ("blue", color, "BLUE"),
                    ("blues", mood, "BLUE"),
                    ("calm", color, "CALM"),
                    ("red", mood, "RED"),
                    ("green", mood, "GREEN"),
                ]
            },
            stored,
        );
        let errors = [
            (Mistake, "the resolver returned `CALM`, and `Color` has no such value", r#"["calm"]"#),
            (Mistake, "the resolver returned `RED`, and `Mood` has no such value", r#"["red"]"#),
            (Mistake, "the resolver returned `GREEN`, and `Mood` has no such value", r#"["green"]"#),
        ];
        check_kinds(&response, r#"{"color":"RED","mood":"CALM","blue":"BLUE","blues":"BLUE","calm":null,"red":null,"green":null}"#, &errors);
    }
}

// ---- Other leaves, and nulls ------------------------------------------------------------

#[test]
fn a_leaf_of_another_kind_is_a_mistake_that_names_the_enum() {
    type Write = fn(&mut Sink) -> Flow;
    let writes: [(Write, &str); 5] =
        [(|s| s.int(1), "an integer"), (|s| s.float(1.5), "a float"), (|s| s.float(f64::NAN), "a float"), (|s| s.bool(true), "a boolean"), (|s| s.list([1], |s, v| s.int(v)), "a list")];
    for (write, what) in writes {
        let message = |ty: &str| format!("the resolver returned {what} where the field is declared as `{ty}`");
        check_color(|ty| ty, write, r#"{"a":{"v":null}}"#, &[(Mistake, &message("Color"), r#"["a","v"]"#)]);
        check_color(Ty::non_null, write, r#"{"a":null}"#, &[(Mistake, &message("Color!"), r#"["a","v"]"#)]);
    }
}

/// The type in the message has the wrappers it has from there on.
#[test]
fn a_leaf_where_a_list_of_an_enum_is_declared_names_the_whole_type() {
    let message = |what: &str, ty: &str| format!("the resolver returned {what} where the field is declared as `{ty}`");
    check_color(|ty| ty.non_null().list(), |s| s.int(1), r#"{"a":{"v":null}}"#, &[(Mistake, &message("an integer", "[Color!]"), r#"["a","v"]"#)]);
    // A name is no list of one name.
    check_color(|ty| ty.list().non_null(), |s| s.str("RED"), r#"{"a":null}"#, &[(Mistake, &message("a string", "[Color]!"), r#"["a","v"]"#)]);
    let deep = |ty: Ty| ty.non_null().list().list().non_null();
    check_color(deep, |s| s.bool(true), r#"{"a":null}"#, &[(Mistake, &message("a boolean", "[[Color!]]!"), r#"["a","v"]"#)]);
    check_color(deep, |s| s.list(["RED"], |s, v| s.str(v)), r#"{"a":{"v":[null]}}"#, &[(Mistake, &message("a string", "[Color!]"), r#"["a","v",0]"#)]);
}

#[test]
fn a_null_goes_by_the_nullability_of_the_field() {
    let error = (Null, NULL_FIELD, r#"["a","v"]"#);
    check_color(|ty| ty, |s| s.null(), r#"{"a":{"v":null}}"#, &[]);
    check_color(Ty::non_null, |s| s.null(), r#"{"a":null}"#, &[error]);
    check_field(color, |out| out.null(), r#"{"a":{"v":null}}"#, &[]);
    check_field(|plan| color(plan).non_null(), |out| out.null(), r#"{"a":null}"#, &[error]);
}

#[test]
fn a_second_value_and_no_value_are_what_they_are_for_any_leaf() {
    let two = (Mistake, "the resolver wrote more than one value", r#"["a","v"]"#);
    check_color(|ty| ty, |s| s.str("RED").and_then(|()| s.str("RED")), r#"{"a":{"v":null}}"#, &[two]);
    check_color(|ty| ty, |s| s.str("RED").and_then(|()| s.str("PINK")), r#"{"a":{"v":null}}"#, &[two]);
    let nothing = (Mistake, "the resolver wrote no value", r#"["a","v"]"#);
    check_color(|ty| ty, |s| s.leaf(|_| Ok(())), r#"{"a":{"v":null}}"#, &[nothing]);
}

/// What a kernel delivers as JSON is not held to the names, as it is held to no declared type. Only
/// a null in it is one.
#[test]
fn json_is_not_held_to_the_names() {
    for (json, value) in [(r#""RED""#, r#""RED""#), (r#" "PINK" "#, r#""PINK""#), ("7", "7"), (r#"{"any":[1]}"#, r#"{"any":[1]}"#)] {
        let data = format!(r#"{{"a":{{"v":{value}}}}}"#);
        check_color(Ty::non_null, move |s| s.json(json), &data, &[]);
        check_color(Ty::non_null, move |s| s.json_trusted(json), &data, &[]);
        check_field(|plan| color(plan).non_null(), move |out| out.raw(Raw::new(json)), &data, &[]);
    }
    let error = (Null, NULL_FIELD, r#"["a","v"]"#);
    for write in [|s: &mut Sink| s.json(" null "), |s: &mut Sink| s.json_trusted("null")] {
        check_color(|ty| ty, write, r#"{"a":{"v":null}}"#, &[]);
        check_color(Ty::non_null, write, r#"{"a":null}"#, &[error]);
    }
}

// ---- Lists ------------------------------------------------------------------------------

/// Checks a list of strings, `None` for a null, as one leaf and item by item.
#[track_caller]
fn check_list(wrap: fn(Ty) -> Ty, items: &'static [Option<&'static str>], data: &str, errors: &[(ErrorKind, &str, &str)]) {
    check_color(wrap, move |s| s.list(items, |s, item| write(s, *item)), data, errors);
    let one_by_one = move |out: Yield<'_, '_>| out.list(|list| items.iter().try_for_each(|item| list.item().leaf(|s| write(s, *item))));
    check_field(move |plan| wrap(color(plan)), one_by_one, data, errors);
}

#[test]
fn a_list_of_an_enum_holds_every_item_to_the_names() {
    const RIGHT: &[Option<&str>] = &[Some("RED"), Some("BLUE"), Some("RED")];
    const WRONG: &[Option<&str>] = &[Some("RED"), Some("PINK"), None, Some("GREEN"), Some("red")];
    for wrap in [|ty: Ty| ty.list(), |ty: Ty| ty.non_null().list().non_null()] {
        check_list(wrap, RIGHT, r#"{"a":{"v":["RED","BLUE","RED"]}}"#, &[]);
        check_list(wrap, &[], r#"{"a":{"v":[]}}"#, &[]);
    }
    let pink = (Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["a","v",1]"#);
    let red = (Mistake, "the resolver returned `red`, and `Color` has no such value", r#"["a","v",4]"#);
    // Items that may be null are null, each with an error of its own.
    for wrap in [|ty: Ty| ty.list(), |ty: Ty| ty.list().non_null()] {
        check_list(wrap, WRONG, r#"{"a":{"v":["RED",null,null,"GREEN",null]}}"#, &[pink, red]);
    }
    // Otherwise the first one ends the list.
    check_list(|ty| ty.non_null().list(), WRONG, r#"{"a":{"v":null}}"#, &[pink]);
    check_list(|ty| ty.non_null().list().non_null(), WRONG, r#"{"a":null}"#, &[pink]);
    check_list(|ty| ty.non_null().list(), &[Some("RED"), None], r#"{"a":{"v":null}}"#, &[(Null, NULL_ITEM, r#"["a","v",1]"#)]);
}

#[test]
fn an_item_of_another_kind_names_the_type_of_the_item() {
    let write = |s: &mut Sink| s.list([1, 2], |s, v| if v == 1 { s.str("RED") } else { s.int(v) });
    let error = |ty: &str| format!("the resolver returned an integer where the field is declared as `{ty}`");
    check_color(Ty::list, write, r#"{"a":{"v":["RED",null]}}"#, &[(Mistake, &error("Color"), r#"["a","v",1]"#)]);
    check_color(|ty| ty.non_null().list(), write, r#"{"a":{"v":null}}"#, &[(Mistake, &error("Color!"), r#"["a","v",1]"#)]);
}

/// `[[RED, PINK], [], [GREEN], [red, BLUE]]`, under every nullability of the items and the rows.
#[test]
fn a_list_of_lists_bubbles_by_level() {
    const ROWS: [&[&str]; 4] = [&["RED", "PINK"], &[], &["GREEN"], &["red", "BLUE"]];
    let pink = (Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["a","v",0,1]"#);
    let red = (Mistake, "the resolver returned `red`, and `Color` has no such value", r#"["a","v",3,0]"#);
    type Wrap = fn(Ty) -> Ty;
    let cases: [(Wrap, &str, &[_]); 4] = [
        (|ty| ty.list().list(), r#"{"a":{"v":[["RED",null],[],["GREEN"],[null,"BLUE"]]}}"#, &[pink, red]),
        (|ty| ty.non_null().list().list(), r#"{"a":{"v":[null,[],["GREEN"],null]}}"#, &[pink, red]),
        (|ty| ty.non_null().list().non_null().list(), r#"{"a":{"v":null}}"#, &[pink]),
        (|ty| ty.non_null().list().non_null().list().non_null(), r#"{"a":null}"#, &[pink]),
    ];
    for (wrap, data, errors) in cases {
        check_color(wrap, |s| s.list(ROWS, |s, row| s.list(row, |s, name| s.str(name))), data, errors);
        let one_by_one = |out: Yield<'_, '_>| out.list(|rows| ROWS.iter().try_for_each(|row| rows.item().list(|items| row.iter().try_for_each(|name| items.item().leaf(|s| s.str(name))))));
        check_field(|plan| wrap(color(plan)), one_by_one, data, errors);
    }
}

#[test]
fn as_many_lists_as_a_type_may_have() {
    fn nest(s: &mut Sink, lists: usize, name: &str) -> Flow {
        if lists == 0 { s.str(name) } else { s.list([()], |s, ()| nest(s, lists - 1, name)) }
    }
    let wrap = |ty: Ty| (0..7).fold(ty, |ty, _| ty.list());
    check_color(wrap, |s| nest(s, 7, "BLUE"), r#"{"a":{"v":[[[[[[["BLUE"]]]]]]]}}"#, &[]);
    let error = (Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["a","v",0,0,0,0,0,0,0]"#);
    check_color(wrap, |s| nest(s, 7, "PINK"), r#"{"a":{"v":[[[[[[[null]]]]]]]}}"#, &[error]);
}

// ---- Effects ----------------------------------------------------------------------------

/// Runs `{ color mood seen }`: one effect writes `written` for `color` and for `mood`, which it
/// provides, and the effect of `seen` says what it read from the two.
fn needed(written: [Option<&'static str>; 2]) -> Response {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let color = color(&mut schema.plan);
    let mood = schema.plan.enumeration(Enumeration::new("Mood", ["CALM", "BLUE"]));
    let both = effect(move |frame, _| {
        let _ = frame.at(0).leaf(|s| write(s, written[0]));
        let _ = frame.provided(0).at(0).leaf(|s| write(s, written[1]));
    });
    let color = schema.effect(query, "color", color, both).id();
    let mood = schema.plan.provided(query, "mood", mood, color).id();
    let seen = effect(|frame, _| {
        let read = [0, 1].map(|need| match frame.need(need, 0) {
            Needed::Value(value) => std::str::from_utf8(value.as_bytes()).unwrap().to_owned(),
            Needed::Null => "nothing".to_owned(),
            Needed::Object => "an object".to_owned(),
            Needed::Failed => "a failure".to_owned(),
        });
        // The engine has failed a row for which a needed field did.
        if !read.contains(&"a failure".to_owned()) {
            let _ = frame.at(0).leaf(|s| s.str(&read.join(" and ")));
        }
    });
    let seen = schema.effect(query, "seen", Ty::STRING, seen).id();
    schema.plan.needs(seen, color);
    schema.plan.needs(seen, mood);
    schema.build().run(query, &Root)
}

#[test]
fn an_effect_reads_an_enum_that_it_needs() {
    check_kinds(&needed([Some("RED"), Some("CALM")]), r#"{"color":"RED","mood":"CALM","seen":"\"RED\" and \"CALM\""}"#, &[]);
    check_kinds(&needed([None, Some("BLUE")]), r#"{"color":null,"mood":"BLUE","seen":"nothing and \"BLUE\""}"#, &[]);
}

/// A provided field is held to its own enum and not to that of the effect's field, and an effect that
/// needs a field with a wrong name fails with it.
#[test]
fn a_wrong_name_fails_the_effect_that_needs_it() {
    let color = (Mistake, "the resolver returned `CALM`, and `Color` has no such value", r#"["color"]"#);
    let mood = (Mistake, "the resolver returned `RED`, and `Mood` has no such value", r#"["mood"]"#);
    let failed = |key: &str| format!("`seen` could not be resolved because `{key}` failed");
    let seen = r#"["seen"]"#;
    check_kinds(&needed([Some("CALM"), Some("CALM")]), r#"{"color":null,"mood":"CALM","seen":null}"#, &[color, (ErrorKind::Failed, &failed("color"), seen)]);
    check_kinds(&needed([Some("RED"), Some("RED")]), r#"{"color":"RED","mood":null,"seen":null}"#, &[mood, (ErrorKind::Failed, &failed("mood"), seen)]);
}

/// Both kinds of kernel below a list, each row with a name of its own.
#[test]
fn every_row_is_held_to_the_names() {
    struct Cars([&'static str; 3]);
    let mut schema = Schema::new();
    let (query, car) = (schema.position::<Cars>(), schema.position::<&'static str>());
    let color = color(&mut schema.plan);
    schema.pure(query, "cars", Ty::OBJECT.list(), list(|cars: &Cars| &cars.0[..])).child(car);
    schema.pure(car, "pure", color, leaf(|name: &&'static str, s| s.str(name)));
    schema.effect(car, "stored", color.non_null(), effect_leaf(|name: &&'static str, s| s.str(name)));
    let response = schema.build().run(query, &Cars(["RED", "PINK", "BLUE"]));
    let message = "the resolver returned `PINK`, and `Color` has no such value";
    let errors = [(Mistake, message, r#"["cars",1,"pure"]"#), (Mistake, message, r#"["cars",1,"stored"]"#)];
    check_kinds(&response, r#"{"cars":[{"pure":"RED","stored":"RED"},null,{"pure":"BLUE","stored":"BLUE"}]}"#, &errors);
}

/// The names of enums tell nobody apart: two of one name are two.
#[test]
fn two_enums_of_one_name_have_their_own_values() {
    for stored in [false, true] {
        let response = strings(
            |plan| {
                let [one, two] = ["RED", "PINK"].map(|value| plan.enumeration(Enumeration::new("Color", [value])));
                vec![("a", one, "RED"), ("b", two, "PINK"), ("c", one, "PINK"), ("d", two, "RED")]
            },
            stored,
        );
        let errors =
            [(Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["c"]"#), (Mistake, "the resolver returned `RED`, and `Color` has no such value", r#"["d"]"#)];
        check_kinds(&response, r#"{"a":"RED","b":"PINK","c":null,"d":null}"#, &errors);
    }
}

/// Requests of several plans on one thread, which share working memory: each is held to its own enums.
#[test]
fn a_plan_does_not_see_the_enums_of_the_one_before() {
    let names = ["RED", "CALM"];
    let run = |ready: &(Ready, Pos)| ready.0.run(ready.1, &Root);
    let plan = |name: &str, value: &'static str, written: &'static str| {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let ty = schema.plan.enumeration(Enumeration::new(name, [value]));
        schema.effect(query, "v", ty, effect_leaf(move |_: &Root, s| s.str(written)));
        (schema.build(), query)
    };
    let (color, mood, plain) = (plan("Color", names[0], "RED"), plan("Mood", names[1], "RED"), {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        schema.effect(query, "v", Ty::STRING, effect_leaf(|_: &Root, s| s.str("RED")));
        (schema.build(), query)
    });
    for _ in 0..3 {
        check_kinds(&run(&color), r#"{"v":"RED"}"#, &[]);
        check_kinds(&run(&mood), r#"{"v":null}"#, &[(Mistake, "the resolver returned `RED`, and `Mood` has no such value", r#"["v"]"#)]);
        check_kinds(&run(&plain), r#"{"v":"RED"}"#, &[]);
    }
}

// ---- Conditions and serial runs ---------------------------------------------------------

#[test]
fn an_enum_that_is_not_included_is_not_looked_at() {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let color = color(&mut schema.plan);
        for (bit, key, value) in [(0, "right", "RED"), (1, "wrong", "PINK")] {
            if stored {
                schema.effect(query, key, color, effect_leaf(move |_: &Root, s| s.str(value))).when(When::bit(bit));
            } else {
                schema.pure(query, key, color, leaf(move |_: &Root, s| s.str(value))).when(When::bit(bit));
            }
        }
        let ready = schema.build();
        let error = (Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["wrong"]"#);
        check_kinds(&ready.run(query, &Root), "{}", &[]);
        check_kinds(&ready.run_with(query, &Root, Request::default().condition(0)), r#"{"right":"RED"}"#, &[]);
        let both = || Request::default().condition(0).condition(1);
        check_kinds(&ready.run_with(query, &Root, both()), r#"{"right":"RED","wrong":null}"#, &[error]);
        check_kinds(&block_on(ready.execute_serial(query, &Root, both())), r#"{"right":"RED","wrong":null}"#, &[error]);
    }
}

/// Each root field of a serial run has a scope of its own, and each of them knows the enums.
#[test]
fn every_root_field_of_a_serial_run_is_held_to_the_names() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let color = color(&mut schema.plan);
    for (key, value) in [("a", "RED"), ("b", "PINK"), ("c", "BLUE"), ("d", "red")] {
        schema.effect(query, key, color, effect_leaf(move |_: &Root, s| s.str(value)));
    }
    let response = block_on(schema.build().execute_serial(query, &Root, Request::default()));
    let errors = [(Mistake, "the resolver returned `PINK`, and `Color` has no such value", r#"["b"]"#), (Mistake, "the resolver returned `red`, and `Color` has no such value", r#"["d"]"#)];
    check_kinds(&response, r#"{"a":"RED","b":null,"c":"BLUE","d":null}"#, &errors);
}

// ---- Other types beside enums -----------------------------------------------------------

/// In a plan with enums every other leaf takes what it takes in one without.
#[test]
fn other_types_are_what_they_are_without_enums() {
    type Write = fn(&mut Sink) -> Flow;
    let writes: [(Write, &str, &str); 5] = [
        (|s| s.str("PINK"), r#""PINK""#, "a string"),
        (|s| s.int(7), "7", "an integer"),
        (|s| s.int(1 << 40), "1099511627776", "an integer"),
        (|s| s.float(1.5), "1.5", "a float"),
        (|s| s.bool(true), "true", "a boolean"),
    ];
    for (write, json, what) in writes {
        for declares in [false, true] {
            let declare = move |plan: &mut PlanBuilder, ty| {
                if declares {
                    color(plan);
                }
                ty
            };
            let taken = format!(r#"{{"a":{{"v":{json}}}}}"#);
            check_field(|plan| declare(plan, Ty::SCALAR.non_null()), move |out| out.leaf(write), &taken, &[]);
            if what == "a string" {
                check_field(|plan| declare(plan, Ty::STRING), move |out| out.leaf(write), &taken, &[]);
                check_field(|plan| declare(plan, Ty::ID), move |out| out.leaf(write), &taken, &[]);
                let message = "the resolver returned a string where the field is declared as `Int`";
                check_field(|plan| declare(plan, Ty::INT), move |out| out.leaf(write), r#"{"a":{"v":null}}"#, &[(Mistake, message, r#"["a","v"]"#)]);
            } else {
                let message = format!("the resolver returned {what} where the field is declared as `String`");
                check_field(|plan| declare(plan, Ty::STRING), move |out| out.leaf(write), r#"{"a":{"v":null}}"#, &[(Mistake, &message, r#"["a","v"]"#)]);
            }
        }
    }
}

/// What a kernel yields that is no leaf is refused where it is yielded, which for an effect is before
/// anything is encoded. The message is the same.
#[test]
fn objects_and_lists_where_an_enum_is_declared_name_the_enum() {
    let error = |what: &str, ty: &str| format!("the resolver returned {what} where the field is declared as `{ty}`");
    check_field(color, |out| out.one(&Root), r#"{"a":{"v":null}}"#, &[(Mistake, &error("an object", "Color"), r#"["a","v"]"#)]);
    check_field(|plan| color(plan).non_null(), |out| out.list(|_| Ok(())), r#"{"a":null}"#, &[(Mistake, &error("a list", "Color!"), r#"["a","v"]"#)]);
    let list = |plan: &mut PlanBuilder| color(plan).list();
    let [first, second] = [r#"["a","v",0]"#, r#"["a","v",1]"#];
    let object = error("an object", "Color");
    check_field(list, |out| out.list(|items| items.item().one(&Root)), r#"{"a":{"v":[null]}}"#, &[(Mistake, &object, first)]);
    check_field(list, |out| out.list(|items| items.extend(&[Root, Root])), r#"{"a":{"v":[null,null]}}"#, &[(Mistake, &object, first), (Mistake, &object, second)]);
    check_field(list, |out| out.one(&Root), r#"{"a":{"v":null}}"#, &[(Mistake, &error("an object", "[Color]"), r#"["a","v"]"#)]);
}

// ---- Enumerations and types -------------------------------------------------------------

#[test]
fn an_enumeration_knows_its_name_and_its_values() {
    for values in [&["b", "a", "c"][..], &["c", "b", "a"], &["a", "b", "a", "c", "c", "a"]] {
        let letters = Enumeration::new("Letters", values.iter().copied());
        assert_eq!(letters.name(), "Letters");
        for (value, there) in [("a", true), ("b", true), ("c", true), ("", false), ("A", false), ("aa", false), ("d", false), ("Letters", false)] {
            assert_eq!(letters.has(value), there, "{value:?} in {values:?}");
        }
        // The same as from the values in order and without repeats.
        assert_eq!(format!("{letters:?}"), format!("{:?}", Enumeration::new("Letters", ["a", "b", "c"])));
    }
    assert!(!Enumeration::new("Never", []).has(""));
}

/// One of many, wherever it is among them.
#[test]
fn an_enumeration_finds_each_of_many_values() {
    let names: Vec<String> = (0..1000).map(|number| format!("V{}", number * 7919 % 1000)).collect();
    let many = Enumeration::new("Many", names.iter().map(String::as_str));
    assert!(names.iter().all(|name| many.has(name)));
    assert!(!many.has("V1000") && !many.has("V"));
}

/// One enumeration kept in an `Arc` serves several plans, and one plan several times.
#[test]
fn an_enumeration_is_shared_by_plans() {
    let shared = Arc::new(Enumeration::new("Color", ["RED"]));
    for _ in 0..2 {
        let response = strings(
            |plan| {
                let (one, two) = (plan.enumeration(shared.clone()), plan.enumeration(shared.clone()));
                assert_ne!(one, two);
                vec![("one", one, "RED"), ("two", two, "RED")]
            },
            true,
        );
        check_kinds(&response, r#"{"one":"RED","two":"RED"}"#, &[]);
    }
    assert_eq!(Arc::strong_count(&shared), 1);
}

#[test]
fn the_type_of_an_enum_prints_as_enum() {
    let mut plan = PlanBuilder::new();
    for ty in [color(&mut plan), plan.enumeration(Enumeration::new("Mood", ["CALM"]))] {
        for (ty, expected, depth) in [
            (ty, "Enum", 0),
            (ty.non_null(), "Enum!", 0),
            (ty.list(), "[Enum]", 1),
            (ty.non_null().list(), "[Enum!]", 1),
            (ty.list().non_null(), "[Enum]!", 1),
            (ty.non_null().list().list().non_null(), "[[Enum!]]!", 2),
        ] {
            assert_eq!((ty.to_string(), ty.depth(), ty.is_object()), (expected.to_owned(), depth, false));
            assert_eq!(ty.nullable(0), !expected.ends_with('!'));
        }
    }
}

#[test]
fn a_plan_prints_the_names_of_its_enums() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let color = color(&mut schema.plan);
    let mood = schema.plan.enumeration(Enumeration::new("Mood", ["CALM"]));
    let nothing = || effect(|_, _| {});
    schema.pure(query, "color", color, leaf(|_: &Root, s| s.str("RED")));
    let by = schema.effect(query, "mood", mood.non_null().list(), nothing()).id();
    schema.plan.provided(query, "colors", color.list().non_null().list().non_null(), by);
    schema.effect(query, "name", Ty::STRING, nothing());
    let text = schema.build().plan.to_string();
    let found: Vec<String> = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let expected = ["P0 object 0 rows enums::Root", "color: Color pure K0", "mood: [Mood!] effect E0", "colors: [[Color]!]! provided", "name: String effect E1"];
    assert_eq!(found, expected);
}

/// A plan with as many enums as there may be: the first, one in the middle and the last are told apart,
/// also under as many lists as there may be.
#[test]
#[cfg_attr(miri, ignore = "it makes thousands of enums, which takes Miri minutes")]
fn a_plan_takes_as_many_enums_as_it_may_have() {
    assert_eq!(Plan::MAX_ENUMERATIONS, 8192);
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let types: Vec<Ty> = (0..Plan::MAX_ENUMERATIONS).map(|number| schema.plan.enumeration(Enumeration::new(&format!("E{number}"), [&*format!("V{number}")]))).collect();
        fn nest(s: &mut Sink, lists: u8, name: &str) -> Flow {
            if lists == 0 { s.str(name) } else { s.list([()], |s, ()| nest(s, lists - 1, name)) }
        }
        for number in [0, 4095, 8191] {
            let nested = (0..7).fold(types[number].non_null(), |ty, _| ty.list());
            for (key, ty, value) in [("right", types[number], number), ("wrong", types[number], number ^ 1), ("deep", nested, number)] {
                let kernel = move |_: &Root, s: &mut Sink| nest(s, ty.depth(), &format!("V{value}"));
                let key = format!("{key}{number}");
                if stored {
                    schema.effect(query, &key, ty, effect_leaf(kernel));
                } else {
                    schema.pure(query, &key, ty, leaf(kernel));
                }
            }
        }
        let response = schema.build().run(query, &Root);
        let data = [0, 4095, 8191].map(|number| format!(r#""right{number}":"V{number}","wrong{number}":null,"deep{number}":[[[[[[["V{number}"]]]]]]]"#));
        let errors = [(0, 1), (4095, 4094), (8191, 8190)].map(|(number, wrong)| format!(r#"the resolver returned `V{wrong}`, and `E{number}` has no such value @ ["wrong{number}"]"#));
        check(&response, &format!("{{{}}}", data.join(",")), &errors.each_ref().map(String::as_str));
    }
}

#[test]
#[should_panic(expected = "a plan declares at most 8192 enumerations")]
fn one_enum_more_than_a_plan_may_have_panics() {
    let mut plan = PlanBuilder::new();
    let one = Arc::new(Enumeration::new("One", ["ONE"]));
    for _ in 0..=Plan::MAX_ENUMERATIONS {
        plan.enumeration(one.clone());
    }
}

/// A plan with a few enums, and the type of the one after as many in another plan.
fn stranger() -> (Schema, Pos, Ty) {
    let mut other = PlanBuilder::new();
    color(&mut other);
    let past = other.enumeration(Enumeration::new("Past", ["RED"]));
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    color(&mut schema.plan);
    (schema, query, past)
}

#[test]
#[should_panic(expected = "field `v` is declared as an enum that this plan does not have")]
fn a_field_of_an_enum_that_the_plan_lacks_panics() {
    let (mut schema, query, ty) = stranger();
    schema.pure(query, "v", ty, leaf(|_: &Root, s| s.str("RED")));
}

#[test]
#[should_panic(expected = "field `v` is declared as an enum that this plan does not have")]
fn a_list_of_an_enum_that_the_plan_lacks_panics() {
    let (mut schema, query, ty) = stranger();
    schema.effect(query, "v", ty.non_null().list(), effect(|_, _| {}));
}

#[test]
#[should_panic(expected = "field `v` is declared as an enum that this plan does not have")]
fn a_provided_field_of_an_enum_that_the_plan_lacks_panics() {
    let (mut schema, query, ty) = stranger();
    let by = schema.effect(query, "by", Ty::INT, effect(|_, _| {})).id();
    schema.plan.provided(query, "v", ty, by);
}

#[test]
#[should_panic(expected = "field `v` is declared as an enum that this plan does not have")]
fn an_enum_in_a_plan_without_any_panics() {
    let ty = color(&mut PlanBuilder::new());
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    schema.pure(query, "v", ty, leaf(|_: &Root, s| s.str("RED")));
}

/// A type says which of its plan's enums it is of, and not what that one is: in another plan it is the
/// one that was declared there in its place.
#[test]
fn a_type_of_another_plan_is_the_enum_in_its_place() {
    let first = PlanBuilder::new().enumeration(Enumeration::new("Color", ["RED"]));
    let response = strings(
        |plan| {
            assert_eq!(plan.enumeration(Enumeration::new("Mood", ["CALM"])), first);
            vec![("calm", first, "CALM"), ("red", first, "RED")]
        },
        false,
    );
    check_kinds(&response, r#"{"calm":"CALM","red":null}"#, &[(Mistake, "the resolver returned `RED`, and `Mood` has no such value", r#"["red"]"#)]);
}
