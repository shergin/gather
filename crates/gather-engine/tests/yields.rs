//! What a kernel may yield, and that it means the same wherever it goes: written into the
//! response, or stored in a frame. Every case runs from a pure kernel written in place, from the
//! same kernel gathered above an effect, and from an effect.

mod common;

use common::*;
use gather_engine::*;

struct Item {
    id: i64,
}

struct Root(Vec<Item>);

fn root() -> Root {
    Root([1, 2, 3].map(|id| Item { id }).into())
}

/// The object types of the positions that `v` has.
const ONE: ObjectId = ObjectId(100);
const OTHER: ObjectId = ObjectId(101);
const UNPLANNED: ObjectId = ObjectId(102);

type Give = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;

/// Runs `{ v { id } w }`, where the objects of `v` go to a position for each of `types`.
#[track_caller]
fn check_everywhere(ty: Ty, types: &[ObjectId], give: Give, data: &str, errors: &[&str]) {
    for (by_effect, below) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let children: Vec<Pos> = types.iter().map(|object| schema.plan.position(*object, RowType::of::<Item>())).collect();
        let v = if by_effect {
            schema.effect(query, "v", ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0))))
        } else {
            schema.pure(query, "v", ty, pure_fn(move |root: &Root, _, out| give(root, out)))
        };
        children.iter().fold(v, |v, child| v.child(*child));
        schema.pure(query, "w", Ty::INT, leaf(|_: &Root, s| s.int(0)));
        for child in children {
            if below {
                schema.effect(child, "id", Ty::ID, effect_leaf(|item: &Item, s| s.int(item.id)));
            } else {
                schema.pure(child, "id", Ty::ID, leaf(|item: &Item, s| s.int(item.id)));
            }
        }
        let response = schema.finish().run(query, &root());
        let found: Vec<String> = response.errors.iter().map(|error| format!("{} @ {}", error.message, error.path_json())).collect();
        let how = format!("effect {by_effect}, effect below {below}");
        assert_eq!((std::str::from_utf8(&response.data).unwrap(), found), (data, errors.iter().map(|error| error.to_string()).collect()), "{how}");
    }
}

// ---- Lists ------------------------------------------------------------------------------

/// An object, a null, a failure and another object.
fn mixed<'a>(root: &'a Root, out: Yield<'_, 'a>) -> Flow {
    out.list(|items| {
        items.push(Object::from(&root.0[0]).of(ONE))?;
        items.null()?;
        items.fail("boom")?;
        items.push(Object::from(&root.0[1]).of(ONE))
    })
}

#[test]
fn a_list_has_objects_nulls_and_failures() {
    for types in [&[ONE][..], &[OTHER, ONE]] {
        check_everywhere(Ty::OBJECT.list(), types, mixed, r#"{"v":[{"id":1},null,null,{"id":2}],"w":0}"#, &[r#"boom @ ["v",2]"#]);
        let null = r#"a non-null list item resolved to null @ ["v",1]"#;
        check_everywhere(Ty::OBJECT.non_null().list(), types, mixed, r#"{"v":null,"w":0}"#, &[null]);
        check_everywhere(Ty::OBJECT.non_null().list().non_null(), types, mixed, "null", &[null]);
    }
}

/// The items after a violation go nowhere, and the list is lost even if its kernel goes on and
/// says that all is well.
#[test]
fn a_kernel_that_ignores_a_violation_does_not_save_its_list() {
    let deaf: Give = |root, out| {
        out.list(|items| {
            let _ = items.push(&root.0[0]);
            let _ = items.fail("first");
            let _ = items.fail("second");
            let _ = items.null();
            let _ = items.push(&root.0[1]);
            Ok(())
        })
    };
    check_everywhere(Ty::OBJECT.non_null().list(), &[ONE], deaf, r#"{"v":null,"w":0}"#, &[r#"first @ ["v",1]"#]);
    let all = [r#"first @ ["v",1]"#, r#"second @ ["v",2]"#];
    check_everywhere(Ty::OBJECT.list(), &[ONE], deaf, r#"{"v":[{"id":1},null,null,null,{"id":2}],"w":0}"#, &all);
}

// ---- Lists of objects that lie together ----------------------------------------------------

/// Many at a time, one at a time and any mix of the two make the same list.
#[test]
fn a_run_of_objects_is_the_same_however_it_is_cut() {
    let cuts: [Give; 7] = [
        |root, out| out.list(|items| root.0.iter().try_for_each(|item| items.push(item))),
        |root, out| out.list(|items| items.extend(&root.0)),
        |root, out| out.list(|items| root.0.chunks(1).try_for_each(|item| items.extend(item))),
        |root, out| {
            out.list(|items| {
                items.extend(&root.0[..2])?;
                items.extend(&root.0[2..])
            })
        },
        |root, out| {
            out.list(|items| {
                items.push(&root.0[0])?;
                items.extend(&root.0[1..])
            })
        },
        |root, out| {
            out.list(|items| {
                items.extend(&root.0[..2])?;
                items.push(&root.0[2])
            })
        },
        |root, out| {
            out.list(|items| {
                items.extend(&root.0[..0])?;
                items.extend(&root.0[..1])?;
                items.extend(&root.0[..0])?;
                items.extend(&root.0[1..])?;
                items.extend(&root.0[..0])
            })
        },
    ];
    for give in cuts {
        check_everywhere(Ty::OBJECT.non_null().list(), &[ONE], give, r#"{"v":[{"id":1},{"id":2},{"id":3}],"w":0}"#, &[]);
    }
    let empty: [Give; 2] = [|_, out| out.list(|_| Ok(())), |root, out| out.list(|items| items.extend(&root.0[..0]))];
    for give in empty {
        check_everywhere(Ty::OBJECT.non_null().list().non_null(), &[ONE], give, r#"{"v":[],"w":0}"#, &[]);
    }
}

/// A null or a failure before the first object, between two, after the last one, and in several
/// of these places.
#[test]
fn a_run_of_objects_is_broken_by_a_null_or_a_failure_anywhere() {
    let first: Give = |root, out| {
        out.list(|items| {
            items.null()?;
            items.extend(&root.0)
        })
    };
    check_everywhere(Ty::OBJECT.list(), &[ONE], first, r#"{"v":[null,{"id":1},{"id":2},{"id":3}],"w":0}"#, &[]);
    let middle: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.0[..2])?;
            items.fail("boom")?;
            items.extend(&root.0[2..])
        })
    };
    check_everywhere(Ty::OBJECT.list(), &[ONE], middle, r#"{"v":[{"id":1},{"id":2},null,{"id":3}],"w":0}"#, &[r#"boom @ ["v",2]"#]);
    let last: Give = |root, out| {
        out.list(|items| {
            items.extend(&root.0)?;
            items.null()
        })
    };
    check_everywhere(Ty::OBJECT.list(), &[ONE], last, r#"{"v":[{"id":1},{"id":2},{"id":3},null],"w":0}"#, &[]);
    let everywhere: Give = |root, out| {
        out.list(|items| {
            items.fail("a")?;
            items.push(&root.0[0])?;
            items.null()?;
            items.extend(&root.0[1..])?;
            items.fail("b")
        })
    };
    let errors = [r#"a @ ["v",0]"#, r#"b @ ["v",5]"#];
    check_everywhere(Ty::OBJECT.list(), &[ONE], everywhere, r#"{"v":[null,{"id":1},null,{"id":2},{"id":3},null],"w":0}"#, &errors);
    // Where items may not be null, the objects that come after the violation go nowhere.
    check_everywhere(Ty::OBJECT.non_null().list(), &[ONE], middle, r#"{"v":null,"w":0}"#, &[r#"boom @ ["v",2]"#]);
}

/// Objects given together do not say their type, so at a field of an abstract type each of them
/// is an error at its own place.
#[test]
fn objects_given_together_have_no_type_of_their_own() {
    let give: Give = |root, out| {
        out.list(|items| {
            items.push(Object::from(&root.0[0]).of(OTHER))?;
            items.extend(&root.0[..0])?;
            items.extend(&root.0[1..])
        })
    };
    let silent = |index| format!(r#"the resolver did not say which type of object it returned for field `v` @ ["v",{index}]"#);
    let errors = [silent(1), silent(2)];
    check_everywhere(Ty::OBJECT.list(), &[ONE, OTHER], give, r#"{"v":[{"id":1},null,null],"w":0}"#, &errors.each_ref().map(String::as_str));
    check_everywhere(Ty::OBJECT.non_null().list(), &[ONE, OTHER], give, r#"{"v":null,"w":0}"#, &[&errors[0]]);
}

/// A row filed before is an item like any other: first, in the middle, last, and more than once.
/// Its work runs once, and every object is in the one frame.
#[test]
fn a_filed_row_goes_anywhere_among_new_ones() {
    type Fill = for<'i, 'a> fn(&'a Root, RowId, &mut Items<'i, 'a>) -> Flow;
    let ways: [(Fill, &str); 4] = [
        (
            |root, filed, items| {
                items.push(filed)?;
                items.extend(&root.0[1..])
            },
            "1,2,3",
        ),
        (
            |root, filed, items| {
                items.push(&root.0[1])?;
                items.push(filed)?;
                items.push(&root.0[2])
            },
            "2,1,3",
        ),
        (
            |root, filed, items| {
                items.extend(&root.0[1..])?;
                items.push(filed)
            },
            "2,3,1",
        ),
        (
            |root, filed, items| {
                items.push(filed)?;
                items.extend(&root.0[1..])?;
                items.push(filed)
            },
            "1,2,3,1",
        ),
    ];
    for (fill, ids) in ways {
        let log = Log::default();
        let mut schema = Schema::new();
        let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
        let give = effect(move |frame, _| {
            let root: &Root = frame.row(0).get();
            let filed = frame.file(&root.0[0]).expect("the field has a position for it");
            let _ = frame.at(0).list(|items| fill(root, filed, items));
        });
        schema.effect(query, "v", Ty::OBJECT.list(), give).child(item);
        let ran = log.clone();
        let id = effect_leaf(move |item: &Item, s| {
            ran.push(item.id);
            s.int(item.id)
        });
        schema.effect(item, "id", Ty::ID, id);
        let (ready, root, frames) = (schema.finish(), root(), Frames::default());
        let response = ready.run_with(query, &root, Request::default().observer(&frames));
        let expected: Vec<String> = ids.split(',').map(|id| format!(r#"{{"id":{id}}}"#)).collect();
        check(&response, &format!(r#"{{"v":[{}]}}"#, expected.join(",")), &[]);
        assert_eq!((frames.at(item), log.get()), (vec![3], vec![1, 2, 3]), "{ids}");
    }
}

// ---- Values that are kept ---------------------------------------------------------------

#[test]
fn a_kept_value_lends_its_objects() {
    let one: Give = |_, out| out.keep(Item { id: 7 }, |kept, out| out.one(kept));
    check_everywhere(Ty::OBJECT, &[ONE], one, r#"{"v":{"id":7},"w":0}"#, &[]);
    // A value kept while another one is lent.
    let some: Give = |root, out| {
        out.keep(root.0.len() as i64, |count, out| {
            out.keep(Item { id: *count }, |kept, out| {
                out.list(|items| {
                    items.push(kept)?;
                    items.null()
                })
            })
        })
    };
    check_everywhere(Ty::OBJECT.list(), &[ONE], some, r#"{"v":[{"id":3},null],"w":0}"#, &[]);
    let none: Give = |_, out| out.keep(Item { id: 7 }, |_, out| out.null());
    check_everywhere(Ty::OBJECT.non_null(), &[ONE], none, "null", &[r#"a non-null field resolved to null @ ["v"]"#]);
}

// ---- Object types -----------------------------------------------------------------------

#[test]
fn an_object_says_its_type_where_there_are_several() {
    let named: Give = |root, out| out.one(Object::from(&root.0[0]).of(OTHER));
    let unnamed: Give = |root, out| out.one(&root.0[0]);
    let erased: Give = |root, out| out.one(Row::of(&root.0[0]));
    check_everywhere(Ty::OBJECT, &[ONE, OTHER], named, r#"{"v":{"id":1},"w":0}"#, &[]);
    let silent = &[r#"the resolver did not say which type of object it returned for field `v` @ ["v"]"#][..];
    check_everywhere(Ty::OBJECT, &[ONE, OTHER], unnamed, r#"{"v":null,"w":0}"#, silent);
    check_everywhere(Ty::OBJECT, &[ONE, OTHER], erased, r#"{"v":null,"w":0}"#, silent);
    check_everywhere(Ty::OBJECT.non_null(), &[ONE, OTHER], unnamed, "null", silent);
    // With one position, the type may be left out. If it is given, it has to be the right one.
    check_everywhere(Ty::OBJECT, &[ONE], unnamed, r#"{"v":{"id":1},"w":0}"#, &[]);
    check_everywhere(Ty::OBJECT, &[ONE], named, r#"{"v":null,"w":0}"#, &[r#"an object of type 101 is not a possible type of field `v` @ ["v"]"#]);
}

#[test]
fn each_item_says_its_type() {
    let give: Give = |root, out| {
        out.list(|items| {
            items.push(Object::from(&root.0[0]).of(ONE))?;
            items.push(&root.0[1])?;
            items.push(Object::from(&root.0[1]).of(UNPLANNED))?;
            items.push(Object::from(&root.0[2]).of(OTHER))
        })
    };
    let errors = [
        r#"the resolver did not say which type of object it returned for field `v` @ ["v",1]"#,
        r#"an object of type 102 is not a possible type of field `v` @ ["v",2]"#,
    ];
    check_everywhere(Ty::OBJECT.list(), &[ONE, OTHER], give, r#"{"v":[{"id":1},null,null,{"id":3}],"w":0}"#, &errors);
}

// ---- JSON with errors inside ------------------------------------------------------------

#[test]
fn raw_text_brings_its_errors_along() {
    fn inside(text: &str) -> Raw<'_> {
        Raw::new(text).error("first", vec![PathStep::Key("a".into()), PathStep::Index(1)]).error("second".to_owned(), vec![])
    }
    let errors = [r#"first @ ["v","a",1]"#, r#"second @ ["v"]"#];
    let value: Give = |_, out| out.raw(inside(r#"{"a":[0,null]}"#));
    let null: Give = |_, out| out.raw(inside(" null "));
    let trusted: Give = |_, out| out.raw(inside("[1]").trusted());
    check_everywhere(Ty::OBJECT.non_null(), &[], value, r#"{"v":{"a":[0,null]},"w":0}"#, &errors);
    check_everywhere(Ty::OBJECT, &[], null, r#"{"v":null,"w":0}"#, &errors);
    check_everywhere(Ty::OBJECT.non_null(), &[], null, "null", &errors);
    check_everywhere(Ty::OBJECT, &[], trusted, r#"{"v":[1],"w":0}"#, &errors);
}

/// Text that is not JSON is an error of its own, before the ones that came with it.
#[test]
fn raw_text_that_is_not_json_says_so_first() {
    let broken: Give = |_, out| out.raw(Raw::new("{").error("inside", vec![PathStep::Index(0)]));
    let errors = [r#"the resolver delivered text that is not JSON @ ["v"]"#, r#"inside @ ["v",0]"#];
    check_everywhere(Ty::OBJECT, &[], broken, r#"{"v":null,"w":0}"#, &errors);
    check_everywhere(Ty::OBJECT.non_null(), &[], broken, "null", &errors);
}

// ---- Fields that are not wanted ---------------------------------------------------------

/// Runs `{ own @include(if: $0)  other { id } @include(if: $1) }`, both filled by one effect.
fn run_provided(conditions: &[u32], fill: impl for<'d, 's> Fn(&mut Frame<'d, 's>) + Send + Sync + 'static) -> (Response, Vec<usize>, Vec<i64>) {
    let log = Log::default();
    let mut schema = Schema::new();
    let (query, item) = (schema.position::<Root>(), schema.position::<Item>());
    let own = schema.effect(query, "own", Ty::INT, effect(move |frame, _| fill(frame))).when(When::bit(0)).id();
    let _ = schema.plan.provided(query, "other", Ty::OBJECT.list(), own).child(item).when(When::bit(1));
    let ran = log.clone();
    let id = effect_leaf(move |item: &Item, s| {
        ran.push(item.id);
        s.int(item.id)
    });
    schema.effect(item, "id", Ty::ID, id);
    let (ready, root, frames) = (schema.finish(), root(), Frames::default());
    let request = conditions.iter().fold(Request::default().observer(&frames), |request, bit| request.condition(*bit));
    let response = ready.run_with(query, &root, request);
    let opened = frames.at(item);
    (response, opened, log.get())
}

/// Nothing that is yielded for it is looked at, so nothing below it starts.
#[test]
fn what_is_yielded_for_an_unwanted_field_goes_nowhere() {
    fn fill(frame: &mut Frame<'_, '_>) {
        let root: &Root = frame.row(0).get();
        let _ = frame.at(0).leaf(|s| s.int(1));
        let mut other = frame.provided(0);
        let wanted = other.wanted();
        let called = |what: &str| assert!(wanted, "{what} was called for a field that is not wanted");
        let _ = other.at(0).leaf(|s| {
            called("leaf");
            s.null()
        });
        let _ = other.at(0).keep(Item { id: 9 }, |_, out| {
            called("keep");
            out.null()
        });
        let _ = other.at(0).list(|items| {
            called("list");
            items.push(&root.0[0])
        });
        for result in [other.at(0).fail("no"), other.at(0).raw("}"), other.at(0).null()] {
            assert!(result.is_ok());
        }
        let _ = all(other.at(0), &root.0);
    }
    let all = r#""other":[{"id":1},{"id":2},{"id":3}]"#;
    let (response, frames, ran) = run_provided(&[0, 1], fill);
    check(&response, &format!(r#"{{"own":1,{all}}}"#), &[]);
    // The list that was yielded first is a row as well: a result is yielded once by rights.
    assert_eq!((frames, ran), (vec![4], vec![1, 1, 2, 3]));
    let (response, frames, ran) = run_provided(&[0], fill);
    check(&response, r#"{"own":1}"#, &[]);
    assert_eq!((frames, ran), (vec![], vec![]));
}

/// Filing makes a row that others can share, and no field that is wanted can get at this one.
#[test]
fn an_object_filed_for_an_unwanted_field_starts_nothing() {
    let (response, frames, ran) = run_provided(&[0], |frame| {
        let root: &Root = frame.row(0).get();
        let _ = frame.at(0).leaf(|s| s.int(1));
        let mut other = frame.provided(0);
        if let Some(filed) = other.file(&root.0[0]) {
            let _ = other.at(0).list(|items| items.push(filed));
        }
    });
    check(&response, r#"{"own":1}"#, &[]);
    assert_eq!((frames, ran), (vec![], vec![]));
}

/// "`None` if the field has no position for such an object."
#[test]
fn an_object_is_not_filed_for_a_field_of_leaves() {
    let (response, ..) = run_provided(&[0], |frame| {
        let root: &Root = frame.row(0).get();
        assert_eq!(frame.child(None), None);
        assert_eq!(frame.file(&root.0[0]), None);
        assert_eq!(frame.file(Object::from(&root.0[0]).of(ONE)), None);
        let _ = frame.at(0).one(&root.0[0]);
    });
    check(&response, r#"{"own":null}"#, &[r#"the resolver returned an object where the field is declared as `Int` @ ["own"]"#]);
}

// ---- Needs ------------------------------------------------------------------------------

/// Objects at a field of leaves are a failure at once, given one by one or as a list, so an effect
/// that needs the field finds that it failed.
#[test]
fn objects_at_a_needed_leaf_are_a_failure() {
    let ways: [Give; 3] = [|root, out| out.one(&root.0[0]), |root, out| all(out, &root.0), |_, out| out.list(|_| Ok(()))];
    for (give, what) in ways.into_iter().zip(["an object", "a list of objects", "a list of objects"]) {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let needed = schema.effect(query, "needed", Ty::INT, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0)))).id();
        let reader = effect(|frame, _| {
            assert!(matches!(frame.need(0, 0), Needed::Failed));
        });
        let reader = schema.effect(query, "reader", Ty::INT, reader).id();
        schema.plan.needs(reader, needed);
        let errors = [
            format!(r#"the resolver returned {what} where the field is declared as `Int` @ ["needed"]"#),
            r#"`reader` could not be resolved because `needed` failed @ ["reader"]"#.to_owned(),
        ];
        check(&schema.finish().run(query, &root()), r#"{"needed":null,"reader":null}"#, &errors.each_ref().map(String::as_str));
    }
}

/// The engine fails the row for the effect and for everything it provides, and names the first
/// need that failed in the order in which they were declared.
#[test]
fn a_failed_need_fails_the_row_before_the_effect_starts() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let failing = |message: &'static str| effect(move |frame, _| _ = frame.at(0).fail(message));
    let fine = schema.effect(query, "fine", Ty::INT, effect(|frame, _| _ = frame.at(0).leaf(|s| s.int(1)))).hidden().id();
    let first = schema.effect(query, "first", Ty::INT, failing("1")).hidden().id();
    let second = schema.effect(query, "second", Ty::INT, failing("2")).hidden().id();
    let starts = Log::default();
    let log = starts.clone();
    let own = schema.effect(query, "own", Ty::INT, effect(move |_, _| log.push(1))).id();
    schema.plan.provided(query, "other", Ty::STRING, own);
    for needed in [fine, second, first] {
        schema.plan.needs(own, needed);
    }
    let errors = ["own", "other"].map(|key| format!(r#"`{key}` could not be resolved because `second` failed @ ["{key}"]"#));
    check(&schema.finish().run(query, &root()), r#"{"own":null,"other":null}"#, &errors.each_ref().map(String::as_str));
    assert_eq!(starts.get(), [1], "the effect starts all the same");
}
