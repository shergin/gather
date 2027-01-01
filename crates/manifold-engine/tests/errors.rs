//! What an error says besides its message and its path: its kind, and the value it came from.

mod common;

use std::fmt;
use std::sync::Arc;

use common::*;
use manifold_engine::*;

struct Item {
    id: i64,
}

struct Root {
    items: Vec<Item>,
    drops: Drops,
}

fn root() -> Root {
    Root { items: [1, 2, 3].map(|id| Item { id }).into(), drops: Drops::default() }
}

/// An error of an application: a code, and a token that counts its drops.
struct Denied {
    code: i64,
    _token: Token,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "denied with {}", self.code)
    }
}

impl Root {
    fn denied(&self, code: i64) -> Failure {
        Failure::from(Denied { code, _token: self.drops.token() })
    }
}

/// The object types of the positions that `v` may have.
const ONE: ObjectId = ObjectId(100);
const OTHER: ObjectId = ObjectId(101);
const UNPLANNED: ObjectId = ObjectId(102);

type Give = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;

/// How the kernel of `v` is run: written in place, gathered above an effect, or as an effect.
const WAYS: [&str; 3] = ["in place", "gathered", "stored"];

/// Runs `{ v { id } }` in one of the [`WAYS`], where the objects of `v` go to a position for each of
/// `types`. A pure field without positions has no effect below it, and is written in place either way.
fn run(way: &str, ty: Ty, types: &[ObjectId], give: Give, root: &Root) -> Response {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let children: Vec<Pos> = types.iter().map(|object| schema.plan.position(*object, RowType::of::<Item>())).collect();
    let v = if way == "stored" {
        schema.effect(query, "v", ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0))))
    } else {
        schema.pure(query, "v", ty, pure_fn(move |root: &Root, _, out| give(root, out)))
    };
    children.iter().fold(v, |v, child| v.child(*child));
    for child in children {
        if way == "gathered" {
            schema.effect(child, "id", Ty::INT, effect_leaf(|item: &Item, s| s.int(item.id)));
        } else {
            schema.pure(child, "id", Ty::INT, leaf(|item: &Item, s| s.int(item.id)));
        }
    }
    schema.build().run(query, root)
}

// ---- Kinds ------------------------------------------------------------------------------

/// The errors of `v` have these kinds and messages, wherever its kernel runs, and keep nothing.
#[track_caller]
fn check_kinds(ty: Ty, types: &[ObjectId], give: Give, expected: &[(ErrorKind, &str)]) {
    for way in WAYS {
        let response = run(way, ty, types, give, &root());
        let found: Vec<(ErrorKind, &str)> = response.errors.iter().map(|error| (error.kind, &*error.message)).collect();
        assert_eq!(found, expected, "{way}");
        assert!(response.errors.iter().all(|error| error.source.is_none()), "{way}");
    }
}

#[test]
fn a_kernel_that_fails_a_value() {
    use ErrorKind::Failed;
    check_kinds(Ty::OBJECT, &[ONE], |_, out| out.fail("x"), &[(Failed, "x")]);
    check_kinds(Ty::OBJECT.list(), &[ONE], |_, out| out.list(|items| items.item().fail("x")), &[(Failed, "x")]);
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|s| s.error("x")), &[(Failed, "x")]);
    check_kinds(Ty::INT.list(), &[], |_, out| out.leaf(|s| s.list([()], |s, ()| s.error("x"))), &[(Failed, "x")]);
    check_kinds(Ty::SCALAR, &[], |_, out| out.raw(Raw::new("null").error("x", vec![])), &[(Failed, "x")]);
    check_kinds(Ty::SCALAR.non_null(), &[], |_, out| out.raw(Raw::new("null").error("x", vec![])), &[(Failed, "x")]);
    check_kinds(Ty::SCALAR, &[], |_, out| out.raw(Raw::new("[null]").error("x", vec![PathStep::Index(0)])), &[(Failed, "x")]);
}

const KINDS: [ErrorKind; 4] = [ErrorKind::Failed, ErrorKind::Null, ErrorKind::Unrepresentable, ErrorKind::Mistake];

/// A kernel may say that its failure is of any kind, in every way there is to give one, and the
/// failure keeps what it kept.
#[test]
fn a_kernel_says_of_what_kind_its_failure_is() {
    /// The failures of the four kinds, which keep their numbers.
    fn failures() -> [Failure; 4] {
        std::array::from_fn(|index| Failure::from(index).of_kind(KINDS[index]))
    }
    let by_yield: Give = |_, out| out.list(|items| failures().into_iter().try_for_each(|failure| items.item().fail(failure)));
    let by_sink: Give = |_, out| out.leaf(|s| s.list(failures(), |s, failure| s.error(failure)));
    let by_text: Give = |_, out| {
        let place = |index| vec![PathStep::Index(index)];
        let raw = failures().into_iter().enumerate().fold(Raw::new("[null,null,null,null]"), |raw, (index, failure)| raw.error(failure, place(index)));
        out.raw(raw)
    };
    for (ty, types, give) in
        [(Ty::OBJECT.list(), &[ONE][..], by_yield), (Ty::INT.list(), &[], by_yield), (Ty::INT.list(), &[], by_sink), (Ty::OBJECT.list(), &[ONE], by_text), (Ty::SCALAR, &[], by_text)]
    {
        for way in WAYS {
            let response = run(way, ty, types, give, &root());
            let found: Vec<_> = response.errors.iter().map(|error| (error.kind, error.source::<usize>().copied(), error.path_json())).collect();
            let expected: Vec<_> = KINDS.into_iter().enumerate().map(|(index, kind)| (kind, Some(index), format!(r#"["v",{index}]"#))).collect();
            assert_eq!(found, expected, "{ty} {way}");
        }
    }
    // The whole field, and without a kept value.
    let whole: [Give; 3] = [
        |_, out| out.fail(Failure::from("x").of_kind(ErrorKind::Null)),
        |_, out| out.leaf(|s| s.error(Failure::from("x").of_kind(ErrorKind::Null))),
        |_, out| out.raw(Raw::new("null").error(Failure::from("x").of_kind(ErrorKind::Null), vec![])),
    ];
    for give in whole {
        check_kinds(Ty::INT, &[], give, &[(ErrorKind::Null, "x")]);
    }
}

#[test]
fn a_null_where_none_may_be() {
    let (field, item) = ("a non-null field resolved to null", "a non-null list item resolved to null");
    let null = |message| [(ErrorKind::Null, message)];
    check_kinds(Ty::OBJECT.non_null(), &[ONE], |_, out| out.null(), &null(field));
    check_kinds(Ty::INT.non_null(), &[], |_, out| out.leaf(|s| s.null()), &null(field));
    check_kinds(Ty::SCALAR.non_null(), &[], |_, out| out.raw("null"), &null(field));
    check_kinds(Ty::SCALAR.non_null(), &[], |_, out| out.leaf(|s| s.json("null")), &null(field));
    check_kinds(Ty::OBJECT.non_null().list(), &[ONE], |_, out| out.list(|items| items.item().null()), &null(item));
    check_kinds(Ty::INT.non_null().list(), &[], |_, out| out.leaf(|s| s.list([()], |s, ()| s.null())), &null(item));
    check_kinds(Ty::INT.non_null().list(), &[], |_, out| out.list(|items| items.item().null()), &null(item));
}

#[test]
fn a_leaf_that_its_type_cannot_represent() {
    let unrepresentable = |message| [(ErrorKind::Unrepresentable, message)];
    let int = "Int cannot represent the value 2147483648";
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|s| s.int(1 << 31)), &unrepresentable(int));
    check_kinds(Ty::INT.list(), &[], |_, out| out.leaf(|s| s.list([1 << 31], |s, value| s.int(value))), &unrepresentable(int));
    check_kinds(Ty::INT.list(), &[], |_, out| out.list(|items| items.item().leaf(|s| s.int(1 << 31))), &unrepresentable(int));
    check_kinds(Ty::FLOAT, &[], |_, out| out.leaf(|s| s.float(f64::INFINITY)), &unrepresentable("Float cannot represent the value inf"));
}

#[test]
fn a_value_that_does_not_fit_its_type() {
    let mistake = |message| [(ErrorKind::Mistake, message)];
    let text = "the resolver returned a string where the field is declared as `Int`";
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|s| s.str("1")), &mistake(text));
    check_kinds(Ty::INT.list(), &[], |_, out| out.leaf(|s| s.list([()], |s, ()| s.str("1"))), &mistake(text));
    check_kinds(Ty::INT.list(), &[], |_, out| out.list(|items| items.item().leaf(|s| s.str("1"))), &mistake(text));
    let object = "the resolver returned an object where the field is declared as `Int`";
    check_kinds(Ty::INT, &[], |root, out| out.one(&root.items[0]), &mistake(object));
    let list = "the resolver returned a list where the field is declared as `Object`";
    check_kinds(Ty::OBJECT, &[ONE], |_, out| out.list(|_| Ok(())), &mistake(list));
}

#[test]
fn no_value_and_two_values() {
    let mistake = |message| [(ErrorKind::Mistake, message)];
    let none = mistake("the resolver wrote no value");
    // An effect that yields nothing has not reported the field: that is another message.
    for way in ["in place", "gathered"] {
        let response = run(way, Ty::OBJECT, &[ONE], |_, _| Ok(()), &root());
        assert_eq!((response.errors[0].kind, &*response.errors[0].message), none[0], "{way}");
    }
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|_| Ok(())), &none);
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|s| s.leaf(|_| Ok(()))), &none);
    check_kinds(Ty::INT.list(), &[], |_, out| out.leaf(|s| s.list([()], |_, ()| Ok(()))), &none);
    check_kinds(Ty::INT.list(), &[], |_, out| out.list(|items| items.item().leaf(|_| Ok(()))), &none);
    check_kinds(Ty::SCALAR, &[], |_, out| out.raw(Raw::new("").trusted()), &none);
    let two = mistake("the resolver wrote more than one value");
    check_kinds(Ty::INT, &[], |_, out| out.leaf(|s| s.int(1).and_then(|()| s.int(2))), &two);
    check_kinds(Ty::SCALAR, &[], |_, out| out.leaf(|s| s.json("1").and_then(|()| s.json("2"))), &two);
}

#[test]
fn text_that_is_not_json() {
    let mistake = (ErrorKind::Mistake, "the resolver delivered text that is not JSON");
    check_kinds(Ty::SCALAR, &[], |_, out| out.raw("}"), &[mistake]);
    check_kinds(Ty::SCALAR, &[], |_, out| out.leaf(|s| s.json("}")), &[mistake]);
    // The errors that come with it are the kernel's own.
    check_kinds(Ty::SCALAR, &[], |_, out| out.raw(Raw::new("}").error("x", vec![])), &[mistake, (ErrorKind::Failed, "x")]);
}

#[test]
fn an_object_of_no_possible_type() {
    let unplanned = (ErrorKind::Mistake, "an object of type 102 is not a possible type of field `v`");
    let unnamed = (ErrorKind::Mistake, "the resolver did not say which type of object it returned for field `v`");
    check_kinds(Ty::OBJECT, &[ONE], |root, out| out.one(Object::from(&root.items[0]).of(UNPLANNED)), &[unplanned]);
    check_kinds(Ty::OBJECT, &[ONE, OTHER], |root, out| out.one(&root.items[0]), &[unnamed]);
    check_kinds(Ty::OBJECT.list(), &[ONE], |root, out| out.list(|items| items.item().one(Object::from(&root.items[0]).of(UNPLANNED))), &[unplanned]);
    check_kinds(Ty::OBJECT.list(), &[ONE, OTHER], |root, out| out.list(|items| items.extend(&root.items[..2])), &[unnamed; 2]);
}

/// Only an effect can leave a row without a report.
#[test]
fn a_field_that_nothing_resolved() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    schema.effect(query, "v", Ty::INT, effect(|_, _| {}));
    let response = schema.build().run(query, &root());
    check(&response, r#"{"v":null}"#, &[r#"field `v` was not resolved @ ["v"]"#]);
    assert_eq!(response.errors[0].kind, ErrorKind::Mistake);
}

/// A failure of the needed field is told there. The field that needs it has failed too, whatever
/// the kind of the first error, and what that kept is not told again.
#[test]
fn a_field_whose_need_failed() {
    type Needed = fn(&Root, &mut Sink) -> Flow;
    let ways: [(Needed, ErrorKind, bool); 3] =
        [(|root, s| s.error(root.denied(1)), ErrorKind::Failed, true), (|_, s| s.str("1"), ErrorKind::Mistake, false), (|_, s| s.int(1 << 31), ErrorKind::Unrepresentable, false)];
    for (needed, kind, keeps) in ways {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let first = schema.effect(query, "first", Ty::INT, effect_leaf(needed)).id();
        let second = schema.effect(query, "second", Ty::INT, effect(|_, _| {})).id();
        schema.plan.needs(second, first);
        let response = schema.build().run(query, &root());
        let found: Vec<_> = response.errors.iter().map(|error| (error.kind, error.source.is_some())).collect();
        assert_eq!(found, [(kind, keeps), (ErrorKind::Failed, false)]);
        assert_eq!(response.errors[1].message, "`second` could not be resolved because `first` failed");
    }
}

// ---- Kept values ------------------------------------------------------------------------

/// The codes of the values that the errors keep.
fn codes(response: &Response) -> Vec<Option<i64>> {
    response.errors.iter().map(|error| error.source::<Denied>().map(|denied| denied.code)).collect()
}

/// The errors of `v` say these paths and keep the values with these codes, wherever its kernel
/// runs. Each value lives as long as the response, and is dropped once.
#[track_caller]
fn check_kept(ty: Ty, types: &[ObjectId], give: Give, expected: &[(&str, i64)]) {
    for way in WAYS {
        let root = root();
        let response = run(way, ty, types, give, &root);
        let paths: Vec<String> = response.errors.iter().map(Error::path_json).collect();
        assert_eq!(paths, expected.iter().map(|(path, _)| *path).collect::<Vec<_>>(), "{way}");
        assert_eq!(codes(&response), expected.iter().map(|(_, code)| Some(*code)).collect::<Vec<_>>(), "{way}");
        for (error, (_, code)) in response.errors.iter().zip(expected) {
            assert_eq!((error.kind, &error.message), (ErrorKind::Failed, &format!("denied with {code}")), "{way}");
        }
        assert_eq!(root.drops.get(), vec![0; expected.len()], "{way}");
        drop(response);
        assert_eq!(root.drops.get(), vec![1; expected.len()], "{way}");
    }
}

#[test]
fn a_failed_field_keeps_its_value() {
    let fail: Give = |root, out| out.fail(root.denied(7));
    check_kept(Ty::OBJECT, &[ONE], fail, &[(r#"["v"]"#, 7)]);
    check_kept(Ty::OBJECT.non_null(), &[ONE], fail, &[(r#"["v"]"#, 7)]);
    check_kept(Ty::INT, &[], fail, &[(r#"["v"]"#, 7)]);
}

#[test]
fn a_failed_item_keeps_its_value() {
    let fail: Give = |root, out| {
        out.list(|items| {
            items.item().fail(root.denied(1))?;
            items.item().one(&root.items[0])?;
            items.item().fail(root.denied(2))
        })
    };
    check_kept(Ty::OBJECT.list(), &[ONE], fail, &[(r#"["v",0]"#, 1), (r#"["v",2]"#, 2)]);
    let inner: Give = |root, out| out.list(|items| items.item().list(|items| items.item().fail(root.denied(3))));
    check_kept(Ty::OBJECT.list().list(), &[ONE], inner, &[(r#"["v",0,0]"#, 3)]);
}

#[test]
fn a_failed_leaf_keeps_its_value() {
    check_kept(Ty::INT, &[], |root, out| out.leaf(|s| s.error(root.denied(7))), &[(r#"["v"]"#, 7)]);
    let list: Give = |root, out| out.leaf(|s| s.list([1, 2, 3], |s, item| if item == 2 { s.int(item) } else { s.error(root.denied(item)) }));
    check_kept(Ty::INT.list(), &[], list, &[(r#"["v",0]"#, 1), (r#"["v",2]"#, 3)]);
}

/// The items of a list of leaves may be given one by one, though the field has no position.
#[test]
fn a_failed_item_of_a_list_of_leaves_keeps_its_value() {
    let list: Give = |root, out| {
        out.list(|items| {
            items.item().leaf(|s| s.int(1))?;
            items.item().fail(root.denied(2))?;
            items.item().leaf(|s| s.error(root.denied(3)))
        })
    };
    check_kept(Ty::INT.list(), &[], list, &[(r#"["v",1]"#, 2), (r#"["v",2]"#, 3)]);
}

#[test]
fn an_error_with_raw_text_keeps_its_value() {
    let raw: Give = |root, out| {
        let path = vec![PathStep::Key("a".into()), PathStep::Index(1)];
        out.raw(Raw::new(r#"{"a":[1,null]}"#).error(root.denied(1), path.clone()).error(root.denied(2), path))
    };
    check_kept(Ty::SCALAR, &[], raw, &[(r#"["v","a",1]"#, 1), (r#"["v","a",1]"#, 2)]);
    check_kept(Ty::OBJECT, &[ONE], raw, &[(r#"["v","a",1]"#, 1), (r#"["v","a",1]"#, 2)]);
    // A null that has its reason.
    let null: Give = |root, out| out.raw(Raw::new("null").error(root.denied(4), vec![]));
    check_kept(Ty::SCALAR, &[], null, &[(r#"["v"]"#, 4)]);
    check_kept(Ty::SCALAR.non_null(), &[], null, &[(r#"["v"]"#, 4)]);
    let item: Give = |root, out| out.list(|items| items.item().raw(Raw::new("[null]").error(root.denied(5), vec![PathStep::Index(0)])));
    check_kept(Ty::SCALAR.list(), &[], item, &[(r#"["v",0,0]"#, 5)]);
}

/// A failure of a text has the text as its message, and no value: there is no more to say.
#[test]
fn a_kept_value_is_read_as_its_own_type_only() {
    let response = run("in place", Ty::INT, &[], |_, out| out.fail(Failure::from(404_u16)), &root());
    let error = &response.errors[0];
    assert_eq!((&*error.message, error.source(), error.source::<i32>()), ("404", Some(&404_u16), None));
    let texts: [Give; 2] = [|_, out| out.fail("404"), |_, out| out.fail("404".to_string())];
    for text in texts {
        let plain = run("in place", Ty::INT, &[], text, &root());
        assert_eq!(&*plain.errors[0].message, "404");
        assert!(plain.errors[0].source.is_none() && plain.errors[0].source::<&str>().is_none() && plain.errors[0].source::<String>().is_none());
    }
}

/// Whatever can be displayed is kept as it is, by `into()` or by `?`. A box and an `Arc` are kept
/// themselves, and what is in them is found through them.
#[test]
fn a_failure_keeps_what_it_was_made_of() {
    /// The failure as an error of a response, with its value.
    fn error(failure: Failure) -> Error {
        let failure = std::sync::Mutex::new(Some(failure));
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        schema.effect(query, "v", Ty::INT, effect(move |frame, _| _ = frame.at(0).fail(failure.lock().unwrap().take().unwrap())));
        let mut response = schema.build().run(query, &root());
        assert_eq!((response.errors.len(), &response.data[..]), (1, &br#"{"v":null}"#[..]));
        response.errors.pop().unwrap()
    }
    let parses = |text: &str| -> Result<i32, Failure> { Ok(text.parse::<i32>()?) };
    let parsed = error(parses("x").unwrap_err());
    assert_eq!(parsed.message, "invalid digit found in string");
    assert_eq!(parsed.source::<std::num::ParseIntError>(), "x".parse::<i32>().err().as_ref());

    let shared = error(Arc::new(7_u8).into());
    assert_eq!((&*shared.message, shared.source::<Arc<u8>>(), shared.source::<u8>()), ("7", Some(&Arc::new(7)), None));

    type Boxed = Box<dyn std::error::Error + Send + Sync>;
    let boxed = error(Boxed::from("y".parse::<i32>().unwrap_err()).into());
    assert_eq!(boxed.message, "invalid digit found in string");
    assert!(boxed.source::<Boxed>().unwrap().downcast_ref::<std::num::ParseIntError>().is_some());

    // Texts of other types than the two that are only a message.
    let cow = error(std::borrow::Cow::Borrowed("text").into());
    assert_eq!((&*cow.message, cow.source::<std::borrow::Cow<'static, str>>().map(|text| &**text)), ("text", Some("text")));
    let boxed = error(Box::<str>::from("text").into());
    assert_eq!((&*boxed.message, boxed.source::<Box<str>>().map(|text| &**text)), ("text", Some("text")));
    for text in [error("text".into()), error(String::from("text").into())] {
        assert_eq!((&*text.message, text.source.is_none(), text.kind), ("text", true, ErrorKind::Failed));
    }
}

/// `{ v { x } }` with an effect for `x` that sees all the items of `v`.
fn over_items(v: Ty, x: Ty, start: impl for<'d, 's> Fn(&mut Frame<'d, 's>) + Send + Sync + 'static) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    schema.pure(query, "v", v, list(|root: &Root| &root.items)).child(item);
    schema.effect(item, "x", x, effect(move |frame, _| start(frame)));
    (schema.build(), query)
}

fn sources(response: &Response) -> Vec<&Source> {
    response.errors.iter().filter_map(|error| error.source.as_ref()).collect()
}

/// A failure can be given to any number of values, in every way, and they share what it kept.
#[test]
fn clones_of_a_failure_share_its_value() {
    let drops = Drops::default();
    let token = drops.clone();
    let (ready, at) = over_items(Ty::OBJECT.list(), Ty::INT.list(), move |frame| {
        let failure = Failure::from(Denied { code: 9, _token: token.token() });
        assert_eq!(failure.message(), "denied with 9");
        let _ = frame.at(0).fail(failure.clone());
        let _ = frame.at(1).list(|items| items.item().fail(failure.clone()));
        let _ = frame.at(2).leaf(|s| s.error(failure.clone()));
    });
    let response = ready.run(at, &root());
    assert_eq!(codes(&response), [Some(9); 3]);
    let sources = sources(&response);
    assert!(sources.iter().all(|source| Arc::ptr_eq(source, sources[0])));
    assert_eq!(drops.get(), [0]);
    drop(response);
    assert_eq!(drops.get(), [1]);
}

/// A row that is reached by two paths is written twice, and so is its error.
#[test]
fn a_row_written_twice_has_its_error_with_its_value_twice() {
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    let shared = effect(|frame, _| {
        let root = frame.row(0).get::<Root>();
        let row = frame.file(&root.items[0]).expect("the field has one position");
        let _ = frame.at(0).list(|items| items.item().one(row).and_then(|()| items.item().one(row)));
    });
    schema.effect(query, "v", Ty::OBJECT.list(), shared).child(item);
    let drops = Drops::default();
    let token = drops.clone();
    schema.effect(item, "x", Ty::INT, effect(move |frame, _| _ = frame.at(0).fail(Failure::from(Denied { code: 1, _token: token.token() }))));
    let response = schema.build().run(query, &root());
    check(&response, r#"{"v":[{"x":null},{"x":null}]}"#, &[r#"denied with 1 @ ["v",0,"x"]"#, r#"denied with 1 @ ["v",1,"x"]"#]);
    let [one, other] = sources(&response)[..] else { panic!("both errors keep a value") };
    assert!(Arc::ptr_eq(one, other));
    assert_eq!(drops.get(), [0]);
    drop(response);
    assert_eq!(drops.get(), [1]);
}

/// A violation in the first item: the second is not written, and what it kept goes with the scope.
#[test]
fn a_value_kept_for_a_row_that_is_not_written_is_dropped_with_the_scope() {
    let drops = Drops::default();
    let token = drops.clone();
    let fail = move |frame: &mut Frame<'_, '_>| {
        for row in 0..frame.len() {
            let _ = frame.at(row).fail(Failure::from(Denied { code: row as i64, _token: token.token() }));
        }
    };
    let (ready, at) = over_items(Ty::OBJECT.non_null().list(), Ty::INT.non_null(), fail);
    let response = ready.run(at, &root());
    check(&response, r#"{"v":null}"#, &[r#"denied with 0 @ ["v",0,"x"]"#]);
    assert_eq!((codes(&response), drops.get()), (vec![Some(0)], vec![0, 1, 1]));
    drop(response);
    assert_eq!(drops.get(), [1; 3]);
}

/// Nobody reads a failure of a field that the request does not want, or one that another result
/// took the place of.
#[test]
fn a_value_kept_for_nobody_is_dropped() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let fill = effect(|frame, _| {
        let root = frame.row(0).get::<Root>();
        let _ = frame.provided(0).at(0).fail(root.denied(1));
        assert_eq!(root.drops.get(), [1]);
        let _ = frame.at(0).fail(root.denied(2));
        let _ = frame.at(0).leaf(|s| s.int(1));
    });
    let own = schema.effect(query, "own", Ty::INT, fill).id();
    schema.plan.provided(query, "other", Ty::INT, own).when(When::bit(0));
    let root = root();
    let response = schema.build().run(query, &root);
    check(&response, r#"{"own":1}"#, &[]);
    assert_eq!(root.drops.get(), [1, 1]);
}

#[test]
fn a_value_kept_when_the_request_is_dropped_is_dropped_once() {
    let drops = Drops::default();
    let token = drops.clone();
    let gate = Gate::new();
    let (ready, at) = over_items(Ty::OBJECT.list(), Ty::INT, move |frame| {
        let _ = frame.at(0).fail(Failure::from(Denied { code: 0, _token: token.token() }));
        let gate = gate.clone();
        frame.once(async move { gate.wait(1).await }, |frame, ()| _ = frame.at(1).fail("late"));
    });
    let root = root();
    let mut request = Stepped::new(ready.execute(at, &root, Request::default()));
    request.expect_parked();
    assert_eq!(drops.get(), [0]);
    drop(request);
    assert_eq!(drops.get(), [1]);
}

// ---- Errors as values -------------------------------------------------------------------

/// Two errors are equal if they agree in everything, and kept the very same value or none.
#[test]
fn errors_are_compared_with_what_they_kept() {
    let source: Source = Arc::new(1);
    let error = Error { message: "x".into(), path: vec![PathStep::Index(0)], kind: ErrorKind::Failed, source: Some(source), place: None };
    assert_eq!(error, error.clone());
    for other in [
        Error { message: "y".into(), ..error.clone() },
        Error { path: vec![PathStep::Index(1)], ..error.clone() },
        Error { kind: ErrorKind::Mistake, ..error.clone() },
        Error { source: Some(Arc::new(1)), ..error.clone() },
        Error { source: None, ..error.clone() },
        Error { place: Some(Place { line: 1, column: 1 }), ..error.clone() },
    ] {
        assert_ne!(error, other);
        assert_ne!(other, error);
        assert_eq!(other, other.clone());
    }
}

#[test]
fn failures_are_compared_with_what_they_kept() {
    // A `char` is kept, and a text is not.
    let failure = Failure::from('x');
    assert_eq!(failure, failure.clone());
    assert_eq!(failure, failure.clone().of_kind(ErrorKind::Failed));
    assert_eq!(Failure::from("x"), Failure::from("x"));
    assert_ne!(failure, failure.clone().of_kind(ErrorKind::Null));
    assert_ne!(failure, Failure::from('x'));
    assert_ne!(failure, Failure::from("x"));
    assert_ne!(Failure::from("x"), failure);
    assert_ne!(Failure::from("x"), Failure::from("y"));
}

/// What was kept need not be printable: it is only said to be there.
#[test]
fn errors_and_failures_are_printed() {
    let mut error = Error { message: "x".into(), path: vec![PathStep::Index(0)], kind: ErrorKind::Null, source: None, place: None };
    assert_eq!(format!("{error:?}"), r#"Error { message: "x", path: [Index(0)], kind: Null, source: false }"#);
    error.source = Some(Arc::new(1));
    assert_eq!(format!("{error:?}"), r#"Error { message: "x", path: [Index(0)], kind: Null, source: true }"#);
    // A place is said if there is one.
    error.place = Some(Place { line: 3, column: 14 });
    assert_eq!(format!("{error:?}"), r#"Error { message: "x", path: [Index(0)], kind: Null, source: true, place: Place { line: 3, column: 14 } }"#);
    assert_eq!(format!("{:?}", Failure::from("x")), r#"Failure { message: "x", kind: Failed, source: false }"#);
    assert_eq!(format!("{:?}", Failure::from('x').of_kind(ErrorKind::Mistake)), r#"Failure { message: "x", kind: Mistake, source: true }"#);
}
