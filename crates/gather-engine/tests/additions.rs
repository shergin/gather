//! What kernels written by hand were found to need when real sources and schemas were built
//! on the engine: roots and contexts as a caller has them, whole values as JSON with errors
//! inside, artifacts, lists of references, frames of provided fields, and needs that would
//! wait for each other.

mod common;

use std::any::Any;
use std::sync::{Arc, Mutex};

use common::*;
use gather_engine::*;

struct Thing {
    id: i64,
}

struct Root {
    things: Vec<Thing>,
}

fn root(ids: &[i64]) -> Root {
    Root { things: ids.iter().map(|&id| Thing { id }).collect() }
}

fn id() -> impl PureKernel {
    leaf(|thing: &Thing, s| s.int(thing.id))
}

/// `{ things { <fields> } }`, `things` pure. Returns the root position.
fn things(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (query, thing) = (schema.position::<Root>(), schema.position::<Thing>());
    schema.pure(query, "things", Ty::OBJECT.list(), list(|r: &Root| &r.things[..])).child(thing);
    fields(&mut schema, thing);
    (schema.finish(), query)
}

/// Runs `{ things { v tail } }` with `v` resolved by `resolve`, in place and stored, and
/// compares both with what is expected.
#[track_caller]
fn check_both<F>(ty: Ty, ids: &[i64], resolve: F, data: &str, errors: &[&str])
where
    F: for<'y, 'a> Fn(&'a Thing, FieldCx<'a>, Yield<'y, 'a>) -> Flow + Copy + Send + Sync + 'static,
{
    for stored in [false, true] {
        let (ready, query) = things(|schema, thing| {
            if stored {
                let each = effect(move |frame, cx| {
                    for row in 0..frame.len() {
                        let _ = resolve(frame.row(row).get(), cx, frame.at(row));
                    }
                });
                schema.effect(thing, "v", ty, each);
            } else {
                schema.pure(thing, "v", ty, pure_fn(resolve));
            }
            schema.pure(thing, "tail", Ty::INT, id());
        });
        check(&ready.run(query, &root(ids)), data, errors);
    }
}

/// Lets a closure for [`check_both`] have the signature it needs.
fn resolver<F>(f: F) -> F
where
    F: for<'y, 'a> Fn(&'a Thing, FieldCx<'a>, Yield<'y, 'a>) -> Flow,
{
    f
}

// ---- Contexts ---------------------------------------------------------------------------

struct Shared(Mutex<i64>);

#[derive(Debug, PartialEq)]
struct Viewer(&'static str);

#[test]
fn a_copy_of_a_context_shares_its_values() {
    let shared = Context::new().with(Shared(Mutex::new(1))).with(Viewer("nobody"));
    let copy = shared.clone().with(Viewer("ada"));
    *shared.get::<Shared>().unwrap().0.lock().unwrap() = 2;
    assert_eq!(*copy.get::<Shared>().unwrap().0.lock().unwrap(), 2);
    assert!(std::ptr::eq(shared.get::<Shared>().unwrap(), copy.get::<Shared>().unwrap()));
    // What is put over the copy is not seen by the original.
    assert_eq!((shared.get(), copy.get()), (Some(&Viewer("nobody")), Some(&Viewer("ada"))));
    // The values live for as long as any copy does.
    drop(shared);
    assert_eq!(*copy.get::<Shared>().unwrap().0.lock().unwrap(), 2);
}

#[test]
fn the_value_added_last_is_the_one_a_kernel_reads() {
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    schema.pure(query, "pure", Ty::STRING, pure_fn(|_: &Thing, cx, out| out.leaf(|s| s.str(cx.context::<Viewer>().0))));
    schema.effect(query, "effect", Ty::STRING, effect(|frame, cx| drop(frame.at(0).leaf(|s| s.str(cx.context::<Viewer>().0)))));
    let ready = schema.finish();
    let first = Context::new().with(Viewer("a"));
    let second = first.clone().with(Viewer("b"));
    let third = second.clone().with(Shared(Mutex::new(0))).with(Viewer("c"));
    for (context, name) in [(&first, "a"), (&second, "b"), (&third, "c"), (&first, "a")] {
        let data = format!(r#"{{"pure":"{name}","effect":"{name}"}}"#);
        check(&ready.run_with(query, &Thing { id: 1 }, Request::new(context)), &data, &[]);
    }
}

#[test]
fn a_plan_says_what_a_context_lacks() {
    struct Reads;
    impl EffectKernel for Reads {
        fn describe(&self, needs: &mut Needs) {
            needs.context::<Viewer>();
            needs.context_as::<Shared>("service");
        }
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
            let _ = frame.at(0).null();
        }
    }
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    schema.effect(query, "first", Ty::INT, Reads);
    schema.effect(query, "second", Ty::INT, Reads);
    let ready = schema.finish();
    let (empty, some) = (Context::new(), Context::new().with(Viewer("a")));
    assert_eq!(ready.plan.lacking(&empty).unwrap(), "the request has no context value of type `additions::Viewer`, which field `first` needs");
    let lacking = "the request has no service `additions::Shared`, which field `first` needs";
    assert_eq!(ready.plan.lacking(&some).unwrap(), lacking);
    let all = some.clone().with(Shared(Mutex::new(0)));
    assert_eq!(ready.plan.lacking(&all), None);
    // Executing says the same.
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(ready.execute(query, &Thing { id: 1 }, Request::new(&some))))).unwrap_err();
    assert_eq!(panic.downcast_ref::<String>().unwrap(), lacking);
    check(&ready.run_with(query, &Thing { id: 1 }, Request::new(&all)), r#"{"first":null,"second":null}"#, &[]);
}

// ---- Roots ------------------------------------------------------------------------------

#[test]
fn a_root_is_given_by_reference_or_erased() {
    for stored in [false, true] {
        let mut schema = Schema::new();
        let query = schema.position::<Thing>();
        if stored {
            schema.effect(query, "id", Ty::INT, effect_leaf(|thing: &Thing, s| s.int(thing.id)));
        } else {
            schema.pure(query, "id", Ty::INT, id());
        }
        let Ready { kernels, plan } = schema.finish();
        let (thing, boxed): (Thing, Box<dyn AnyRow>) = (Thing { id: 1 }, Box::new(Thing { id: 2 }));
        let request = Request::default();
        check(&block_on(execute(&kernels, &plan, query, &thing, request)), r#"{"id":1}"#, &[]);
        check(&block_on(execute(&kernels, &plan, query, Row::of(&thing), request)), r#"{"id":1}"#, &[]);
        check(&block_on(execute(&kernels, &plan, query, &*boxed, request)), r#"{"id":2}"#, &[]);
        check(&block_on(execute_serial(&kernels, &plan, query, &thing, request)), r#"{"id":1}"#, &[]);
        check(&block_on(execute_serial(&kernels, &plan, query, Row::of(&thing), request)), r#"{"id":1}"#, &[]);
        check(&block_on(execute_serial(&kernels, &plan, query, &*boxed, request)), r#"{"id":2}"#, &[]);
    }
}

/// The type is the value's, not `dyn AnyRow`.
#[test]
fn a_row_knows_its_type() {
    let thing = Thing { id: 1 };
    let erased: &dyn AnyRow = &thing;
    for row in [Row::of(&thing), Row::from(&thing), Row::from(erased)] {
        assert_eq!(row.row_type(), RowType::of::<Thing>());
        assert_ne!(row.row_type(), RowType::of::<Root>());
        assert_eq!(row.row_type().name(), "additions::Thing");
        assert!(std::ptr::eq(row.get::<Thing>(), &thing));
    }
}

fn run_erased_root_of_another_type(serial: bool) {
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    schema.pure(query, "id", Ty::INT, id());
    let Ready { kernels, plan } = schema.finish();
    let other: Box<dyn AnyRow> = Box::new(root(&[]));
    if serial {
        drop(execute_serial(&kernels, &plan, query, &*other, Request::default()));
    } else {
        drop(execute(&kernels, &plan, query, &*other, Request::default()));
    }
}

#[test]
#[should_panic(expected = "the position holds `additions::Thing`, the rows are `additions::Root`")]
fn an_erased_root_of_another_type_panics() {
    run_erased_root_of_another_type(false);
}

#[test]
#[should_panic(expected = "the position holds `additions::Thing`, the rows are `additions::Root`")]
fn an_erased_root_of_another_type_panics_in_a_serial_operation() {
    run_erased_root_of_another_type(true);
}

// ---- Needs that wait for each other -----------------------------------------------------

/// A position with an effect for each of `keys`, which provides a field for each key that
/// `provides` lists after it. `needs` is pairs of keys.
fn effects(keys: &[&str], provides: &[(&str, &str)], needs: &[(&str, &str)]) -> (Schema, Pos, Log) {
    let (mut schema, log) = (Schema::new(), Log::default());
    let query = schema.position::<Thing>();
    let mut fields: Vec<(&str, FieldId)> = Vec::new();
    for (number, key) in keys.iter().enumerate() {
        let log = log.clone();
        let provided = provides.iter().filter(|(by, _)| by == key).count();
        let writes = effect(move |frame, _| {
            log.push(number as i64);
            // Late, so that whoever needs it has to wait.
            frame.once(yield_times(2), move |frame, ()| {
                let _ = frame.at(0).leaf(|s| s.int(number as i64));
                for index in 0..provided {
                    let _ = frame.provided(index).at(0).leaf(|s| s.int(100 + number as i64));
                }
            });
        });
        fields.push((*key, schema.effect(query, key, Ty::INT, writes).id()));
    }
    let find = |fields: &[(&str, FieldId)], key: &str| fields.iter().find(|(known, _)| *known == key).unwrap().1;
    for (by, key) in provides {
        let by = find(&fields, by);
        fields.push((*key, schema.plan.provided(query, key, Ty::INT, by).id()));
    }
    for (effect, needed) in needs {
        schema.plan.needs(find(&fields, effect), find(&fields, needed));
    }
    (schema, query, log)
}

#[test]
#[should_panic(expected = "effects of one position need each other: `b` needs `a`, which waits for `b`")]
fn two_effects_that_need_each_other_panic() {
    effects(&["a", "b"], &[], &[("a", "b"), ("b", "a")]).0.finish();
}

#[test]
#[should_panic(expected = "effects of one position need each other: `c` needs `a`, which waits for `c`")]
fn a_cycle_of_three_panics() {
    effects(&["a", "b", "c"], &[], &[("a", "b"), ("b", "c"), ("c", "a")]).0.finish();
}

/// The cycle is found behind an effect that is not part of it.
#[test]
#[should_panic(expected = "effects of one position need each other: `c` needs `b`, which waits for `c`")]
fn a_cycle_that_another_effect_leads_to_panics() {
    effects(&["a", "b", "c"], &[], &[("a", "b"), ("b", "c"), ("c", "b")]).0.finish();
}

#[test]
#[should_panic(expected = "effects of one position need each other: `b` needs `p`, which waits for `b`")]
fn a_cycle_through_a_provided_field_panics() {
    effects(&["a", "b"], &[("a", "p")], &[("a", "b"), ("b", "p")]).0.finish();
}

#[test]
#[should_panic(expected = "effects of one position need each other: `a` needs `p`, which waits for `a`")]
fn an_effect_that_needs_what_it_provides_panics() {
    effects(&["a"], &[("a", "p")], &[("a", "p")]).0.finish();
}

#[test]
#[should_panic(expected = "effects of one position need each other: `a` needs `a`, which waits for `a`")]
fn an_effect_that_needs_itself_panics() {
    effects(&["a"], &[], &[("a", "a")]).0.finish();
}

/// Each starts after what it needs, whatever the order of the fields.
#[test]
fn a_chain_of_needs_runs() {
    let (schema, query, log) = effects(&["a", "b", "c"], &[], &[("a", "b"), ("b", "c")]);
    check(&schema.finish().run(query, &Thing { id: 1 }), r#"{"a":0,"b":1,"c":2}"#, &[]);
    assert_eq!(log.get(), [2, 1, 0]);
}

/// Two ways to one effect are not a cycle, and nor is a chain through a provided field.
#[test]
fn needs_that_meet_again_run() {
    let (schema, query, log) = effects(&["a", "b", "c", "d"], &[("d", "p")], &[("a", "b"), ("a", "c"), ("b", "p"), ("c", "d")]);
    check(&schema.finish().run(query, &Thing { id: 1 }), r#"{"a":0,"b":1,"c":2,"d":3,"p":103}"#, &[]);
    let log = log.get();
    assert_eq!((log.len(), log[0], log[3]), (4, 3, 0));
}

// ---- Frames of provided fields ----------------------------------------------------------

/// A field that the others need: a value, null for 2, and a failure for 3.
fn base() -> impl EffectKernel {
    effect(|frame, _| {
        for row in 0..frame.len() {
            match frame.row(row).get::<Thing>().id {
                2 => drop(frame.at(row).null()),
                3 => drop(frame.at(row).fail("no base")),
                id => drop(frame.at(row).leaf(|s| s.int(id * 10))),
            }
        }
    })
}

/// Writes for every row what the first need of the frame's effect holds. A row for which it
/// failed is failed already.
fn copy_need(frame: &mut Frame<'_, '_>) {
    for row in 0..frame.len() {
        let text = match frame.need(0, row) {
            Needed::Value(value) => String::from_utf8(value.as_bytes().to_vec()).unwrap(),
            Needed::Null => "none".to_owned(),
            Needed::Object => "object".to_owned(),
            Needed::Failed => continue,
        };
        let key = frame.cx().key();
        let _ = frame.at(row).leaf(|s| s.str(&format!("{key} {text}")));
    }
}

/// Needs belong to the effect, and are read alike from the frame of each field it fills. A
/// failure names the field of the frame, and is reported at its place.
#[test]
fn a_provided_field_reads_the_needs_of_its_effect() {
    let (ready, query) = things(|schema, thing| {
        let own = effect(|frame, _| {
            assert_eq!(frame.cx().key(), "own");
            for index in 0..2 {
                copy_need(&mut frame.provided(index));
            }
            copy_need(frame);
        });
        let own = schema.effect(thing, "own", Ty::STRING, own).id();
        schema.plan.provided(thing, "p", Ty::STRING, own);
        schema.plan.provided(thing, "q", Ty::STRING, own);
        let base = schema.effect(thing, "base", Ty::INT, base()).id();
        schema.plan.needs(own, base);
    });
    let data = concat!(
        r#"{"things":[{"own":"own 10","p":"p 10","q":"q 10","base":10},{"own":"own none","p":"p none","q":"q none","base":null},"#,
        r#"{"own":null,"p":null,"q":null,"base":null}]}"#
    );
    let failed = ["own", "p", "q"].map(|key| format!(r#"`{key}` could not be resolved because `base` failed @ ["things",2,"{key}"]"#));
    check(&ready.run(query, &root(&[1, 2, 3])), data, &[&failed[0], &failed[1], &failed[2], r#"no base @ ["things",2,"base"]"#]);
}

/// The frame of a provided field gives the frames of the others that its effect provides.
#[test]
fn a_provided_frame_leads_to_its_siblings() {
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    let own = effect(|frame, _| {
        let _ = frame.at(0).null();
        let mut first = frame.provided(0);
        for index in 0..2 {
            let mut frame = first.provided(index);
            let key = frame.cx().key();
            let _ = frame.at(0).leaf(|s| s.str(key));
        }
    });
    let own = schema.effect(query, "own", Ty::STRING, own).id();
    schema.plan.provided(query, "p", Ty::STRING, own);
    schema.plan.provided(query, "q", Ty::STRING, own);
    check(&schema.finish().run(query, &Thing { id: 1 }), r#"{"own":null,"p":"p","q":"q"}"#, &[]);
}

/// Collects targets, and reads what each field was planned with once everything has arrived.
#[derive(Default)]
struct Late(Mutex<Vec<Target>>);

impl Batcher for Late {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let targets = std::mem::take(&mut *self.0.lock().unwrap());
        for target in &targets {
            let mut frame = scope.frame(*target);
            // It outlives the borrow of the scope.
            let cx = frame.cx();
            let (args, artifact, viewer) = (cx.args::<i64>(), cx.artifact::<&str>(), cx.context::<Viewer>());
            let text = format!("{} {} {args} {artifact} {} {}", cx.key(), cx.ty(), viewer.0, cx.holds(When::bit(4)));
            for row in 0..frame.len() {
                let _ = frame.at(row).leaf(|s| s.str(&text));
            }
        }
        !targets.is_empty()
    }
}

#[test]
fn a_batcher_reads_what_each_field_was_planned_with() {
    let mut schema = Schema::new();
    let (query, thing) = (schema.position::<Root>(), schema.position::<Thing>());
    schema.pure(query, "things", Ty::OBJECT.list(), list(|r: &Root| &r.things[..])).child(thing);
    let waits = |provided: usize| {
        effect(move |frame, cx| {
            let late = cx.batcher(Late::default);
            late.0.lock().unwrap().push(frame.target());
            for index in 0..provided {
                late.0.lock().unwrap().push(frame.provided(index).target());
            }
        })
    };
    schema.effect(query, "a", Ty::STRING, waits(0)).args(1i64).artifact("x");
    let b = schema.effect(thing, "b", Ty::STRING.non_null(), waits(1)).args(2i64).artifact("y").id();
    schema.plan.provided(thing, "p", Ty::ID, b).args(3i64).artifact("z");
    let (ready, context) = (schema.finish(), Context::new().with(Viewer("ada")));
    for (bit, holds) in [(4, true), (5, false)] {
        let response = ready.run_with(query, &root(&[1, 2]), Request::new(&context).condition(bit));
        let thing = format!(r#"{{"b":"b String! 2 y ada {holds}","p":"p ID 3 z ada {holds}"}}"#);
        check(&response, &format!(r#"{{"things":[{thing},{thing}],"a":"a String 1 x ada {holds}"}}"#), &[]);
    }
}

// ---- Filing at a position ---------------------------------------------------------------

/// `{ things { v } }`, where `v` is of an abstract type: things with an even number are of
/// one object type and the others of another.
fn filed(kernel: impl EffectKernel + 'static) -> (Ready, Pos, [Pos; 2]) {
    let mut at = None;
    let (ready, query) = things(|schema, thing| {
        let children = [schema.position::<Thing>(), schema.position::<Thing>()];
        schema.effect(thing, "v", Ty::OBJECT, kernel).child(children[0]).child(children[1]);
        for (child, key) in children.into_iter().zip(["even", "odd"]) {
            schema.pure(child, key, Ty::INT, id());
            schema.effect(child, "later", Ty::INT, effect_leaf(|thing: &Thing, s| s.int(-thing.id)));
        }
        at = Some(children);
    });
    (ready, query, at.unwrap())
}

#[test]
fn a_child_is_filed_at_one_of_the_fields_positions() {
    let (ready, query, [even, odd]) = filed(effect(|frame, _| {
        // Object types are numbered as the positions are: 2 and 3 are the field's.
        let children = [2, 3].map(|object| frame.child(Some(ObjectId(object))).map(Pos::index));
        assert_eq!(children, [Some(2), Some(3)]);
        assert_eq!([0, 1, 9].map(|object| frame.child(Some(ObjectId(object)))), [None; 3]);
        assert_eq!(frame.child(None), None, "it has two");
        let mut known: Vec<(i64, RowId)> = Vec::new();
        for row in 0..frame.len() {
            let thing = frame.row(row).get::<Thing>();
            let child = match known.iter().find(|(id, _)| *id == thing.id) {
                Some((_, child)) => *child,
                None => frame.file(Object::from(thing).of(ObjectId(2 + (thing.id % 2) as u32))).expect("the field has a position for both types"),
            };
            known.push((thing.id, child));
            let _ = frame.at(row).one(child);
        }
    }));
    let (response, frames) = ready.run_observed(query, &root(&[1, 2, 1, 4, 2, 1]));
    let (one, two, four) = (r#"{"v":{"odd":1,"later":-1}}"#, r#"{"v":{"even":2,"later":-2}}"#, r#"{"v":{"even":4,"later":-4}}"#);
    check(&response, &format!(r#"{{"things":[{one},{two},{one},{four},{two},{one}]}}"#), &[]);
    assert_eq!((frames.at(even), frames.at(odd)), (vec![2], vec![1]));
}

/// A field that has no position for an object files nothing, whatever the reason.
#[test]
fn an_object_that_the_field_has_no_position_for_is_not_filed() {
    let (ready, query, positions) = filed(effect(|frame, _| {
        for row in 0..frame.len() {
            let thing = frame.row(row).get::<Thing>();
            assert_eq!(frame.file(thing), None, "it does not say which of two types it is");
            assert_eq!(frame.file(Object::from(thing).of(ObjectId(9))), None, "the field was not planned for that type");
            let _ = frame.at(row).null();
        }
    }));
    let (response, frames) = ready.run_observed(query, &root(&[1, 2]));
    check(&response, r#"{"things":[{"v":null},{"v":null}]}"#, &[]);
    assert_eq!(positions.map(|at| frames.at(at)), [vec![], vec![]]);
}

// ---- Lists of references ----------------------------------------------------------------

/// `{ things { id } }` from references, last first. Thing 0 stands for a null item. If
/// something below is stored, so is the list.
fn each(ty: Ty, by_effect: bool, below: bool, ids: &[i64]) -> (Response, Vec<usize>) {
    fn optional<'a>(out: Yield<'_, 'a>, mut children: impl Iterator<Item = Option<&'a Thing>>) -> Flow {
        out.list(|items| {
            children.try_for_each(|child| match child {
                Some(child) => items.item().one(child),
                None => items.item().null(),
            })
        })
    }
    fn items(root: &Root) -> impl Iterator<Item = Option<&Thing>> {
        root.things.iter().rev().map(|thing| (thing.id != 0).then_some(thing))
    }
    let mut schema = Schema::new();
    let (query, thing) = (schema.position::<Root>(), schema.position::<Thing>());
    if by_effect {
        let each = effect(|frame, _| {
            let root = frame.row(0).get();
            let _ = optional(frame.at(0), items(root));
        });
        schema.effect(query, "things", ty, each).child(thing);
    } else {
        schema.pure(query, "things", ty, pure_fn(|root: &Root, _, out| optional(out, items(root)))).child(thing);
    }
    if below {
        schema.effect(thing, "id", Ty::INT, effect_leaf(|thing: &Thing, s| s.int(thing.id)));
    } else {
        schema.pure(thing, "id", Ty::INT, id());
    }
    let (response, frames) = schema.finish().run_observed(query, &root(ids));
    (response, frames.at(thing))
}

#[test]
fn a_list_of_references() {
    let error = r#"a non-null list item resolved to null @ ["things",1]"#;
    for (by_effect, below) in [(false, false), (false, true), (true, false), (true, true)] {
        let run = |ty, ids: &[i64]| each(ty, by_effect, below, ids);
        let rows = |count| if by_effect || below { vec![count] } else { vec![] };
        for ty in [Ty::OBJECT.list(), Ty::OBJECT.list().non_null()] {
            let (response, frames) = run(ty, &[1, 0, 2]);
            check(&response, r#"{"things":[{"id":2},null,{"id":1}]}"#, &[]);
            assert_eq!(frames, rows(2));
            check(&run(ty, &[]).0, r#"{"things":[]}"#, &[]);
            check(&run(ty, &[0]).0, r#"{"things":[null]}"#, &[]);
        }
        check(&run(Ty::OBJECT.non_null().list(), &[1, 0, 2]).0, r#"{"things":null}"#, &[error]);
        check(&run(Ty::OBJECT.non_null().list().non_null(), &[1, 0, 2]).0, "null", &[error]);
        check(&run(Ty::OBJECT.non_null().list().non_null(), &[1, 2]).0, r#"{"things":[{"id":2},{"id":1}]}"#, &[]);
        // Not a list, or a list of something else.
        for (ty, name) in [(Ty::INT, "Int"), (Ty::OBJECT, "Object")] {
            let error = format!(r#"the resolver returned a list where the field is declared as `{name}` @ ["things"]"#);
            check(&run(ty, &[1, 0, 2]).0, r#"{"things":null}"#, &[&error]);
        }
        let errors = [0, 2].map(|item| format!(r#"the resolver returned an object where the field is declared as `[Object]` @ ["things",{item}]"#));
        check(&run(Ty::OBJECT.list().list(), &[1, 0, 2]).0, r#"{"things":[null,null,null]}"#, &errors.each_ref().map(String::as_str));
    }
}

// ---- Whole values as JSON ---------------------------------------------------------------

const NOT_JSON: &str = "the resolver delivered text that is not JSON";

/// The declared type does not matter, but for whether the value may be null.
#[test]
fn json_is_written_whatever_the_declared_type() {
    for ty in [Ty::OBJECT, Ty::OBJECT.list(), Ty::INT, Ty::STRING.list(), Ty::OBJECT.non_null().list()] {
        let whole = resolver(|thing, _, out| match thing.id {
            1 => out.leaf(|s| s.json("\r\n {\"a\": [1, null]}\t ")),
            2 => out.leaf(|s| s.json(" null ")),
            3 => out.leaf(|s| s.json("{\"a\":")),
            4 => out.leaf(|s| s.json("")),
            _ => out.leaf(|s| s.json("7")),
        });
        let data = r#"{"things":[{"v":{"a": [1, null]},"tail":1},{"v":null,"tail":2},{"v":null,"tail":3},{"v":null,"tail":4},{"v":7,"tail":5}]}"#;
        check_both(ty, &[1, 2, 3, 4, 5], whole, data, &[&format!(r#"{NOT_JSON} @ ["things",2,"v"]"#), &format!(r#"{NOT_JSON} @ ["things",3,"v"]"#)]);
        let errors = [r#"a non-null field resolved to null @ ["things",1,"v"]"#.to_owned(), format!(r#"{NOT_JSON} @ ["things",2,"v"]"#)];
        check_both(ty.non_null(), &[1, 2, 3], whole, r#"{"things":[{"v":{"a": [1, null]},"tail":1},null,null]}"#, &errors.each_ref().map(|error| &**error));
    }
}

#[test]
fn trusted_json_is_not_looked_at() {
    let whole = resolver(|thing, _, out| match thing.id {
        1 => out.leaf(|s| s.json_trusted(" {\"a\": ")),
        2 => out.leaf(|s| s.json_trusted("\nnull")),
        3 => out.leaf(|s| s.json_trusted(" \t")),
        _ => out.raw(Raw::new("[1] ").trusted()),
    });
    let data = r#"{"things":[{"v":{"a":,"tail":1},{"v":null,"tail":2},{"v":null,"tail":3},{"v":[1],"tail":4}]}"#;
    check_both(Ty::OBJECT, &[1, 2, 3, 4], whole, data, &[r#"the resolver wrote no value @ ["things",2,"v"]"#]);
}

/// Items of a list may be whole values, each held to the nullability of an item.
#[test]
fn json_as_the_items_of_a_list() {
    const ITEMS: [&str; 4] = [r#"{"a":1}"#, "null", "}", "[]"];
    let items = resolver(|_, _, out| out.leaf(|s| s.list(ITEMS, |s, item| s.json(item))));
    let not_json = format!(r#"{NOT_JSON} @ ["things",0,"v",2]"#);
    check_both(Ty::OBJECT.list(), &[1], items, r#"{"things":[{"v":[{"a":1},null,null,[]],"tail":1}]}"#, &[&not_json]);
    let null = r#"a non-null list item resolved to null @ ["things",0,"v",1]"#;
    check_both(Ty::OBJECT.non_null().list(), &[1], items, r#"{"things":[{"v":null,"tail":1}]}"#, &[null]);
}

#[test]
fn json_is_one_value() {
    let two = resolver(|thing, _, out| {
        out.leaf(|s| {
            s.json("[1]")?;
            if thing.id == 1 { s.json("[2]") } else { s.json_trusted("[2]") }
        })
    });
    let errors = [0, 1].map(|row| format!(r#"the resolver wrote more than one value @ ["things",{row},"v"]"#));
    check_both(Ty::OBJECT, &[1, 2], two, r#"{"things":[{"v":null,"tail":1},{"v":null,"tail":2}]}"#, &errors.each_ref().map(|error| &**error));
}

// ---- Errors inside a whole value --------------------------------------------------------

fn key(key: &str) -> PathStep {
    PathStep::Key(key.to_owned())
}

/// `{ things { v tail } }`, where the `v` of every thing is `json` with `errors`. Thing 2
/// has the value `[2]` and no errors, so that nothing is taken for another row's.
fn with_errors(ty: Ty, json: &'static str, errors: &[(&str, Vec<PathStep>)]) -> Response {
    let errors: Vec<(String, Vec<PathStep>)> = errors.iter().map(|(message, path)| (message.to_string(), path.clone())).collect();
    let (ready, query) = things(|schema, thing| {
        let reports = effect(move |frame, _| {
            for row in (0..frame.len()).rev() {
                let raw = match frame.row(row).get::<Thing>().id {
                    2 => Raw::new("[2]"),
                    _ => errors.iter().fold(Raw::new(json), |raw, (message, path)| raw.error(message.as_str(), path.clone())),
                };
                let _ = frame.at(row).raw(raw);
            }
        });
        schema.effect(thing, "v", ty, reports);
        schema.pure(thing, "tail", Ty::INT, leaf(|thing: &Thing, s| if thing.id == 3 { s.error("no tail") } else { s.int(thing.id) }));
    });
    ready.run(query, &root(&[1, 2, 3]))
}

#[test]
fn errors_inside_a_value_go_on_from_the_fields_path() {
    let errors = [
        ("at a key", vec![key("a")]),
        ("at an index", vec![key("b"), PathStep::Index(1)]),
        ("deeper", vec![key("b"), PathStep::Index(2), key("c \"d\""), PathStep::Index(0), PathStep::Index(4)]),
        ("at the field", vec![]),
        ("at a key of the plan", vec![key("tail")]),
    ];
    let json = r#"{"a":null,"b":[1,null,{}]}"#;
    let at = |row: usize| {
        [
            format!(r#"at a key @ ["things",{row},"v","a"]"#),
            format!(r#"at an index @ ["things",{row},"v","b",1]"#),
            format!(r#"deeper @ ["things",{row},"v","b",2,"c \"d\"",0,4]"#),
            format!(r#"at the field @ ["things",{row},"v"]"#),
            format!(r#"at a key of the plan @ ["things",{row},"v","tail"]"#),
        ]
    };
    // In the order they were given, between the errors of the fields around.
    let expected: Vec<String> = at(0).into_iter().chain(at(2)).chain([r#"no tail @ ["things",2,"tail"]"#.to_owned()]).collect();
    let expected: Vec<&str> = expected.iter().map(|error| &**error).collect();
    let data = format!(r#"{{"things":[{{"v":{json},"tail":1}},{{"v":[2],"tail":2}},{{"v":{json},"tail":null}}]}}"#);
    // The value is not null, so it does not matter whether it may be.
    for ty in [Ty::OBJECT, Ty::OBJECT.non_null(), Ty::OBJECT.non_null().list().non_null()] {
        check(&with_errors(ty, json, &errors), &data, &expected);
    }
}

#[test]
fn a_nullable_value_that_is_null_with_its_errors() {
    let data = r#"{"things":[{"v":null,"tail":1},{"v":[2],"tail":2},{"v":null,"tail":null}]}"#;
    let errors = [
        r#"first @ ["things",0,"v","a"]"#,
        r#"second @ ["things",0,"v",3]"#,
        r#"first @ ["things",2,"v","a"]"#,
        r#"second @ ["things",2,"v",3]"#,
        r#"no tail @ ["things",2,"tail"]"#,
    ];
    for null in ["null", " null\n"] {
        check(&with_errors(Ty::OBJECT, null, &[("first", vec![key("a")]), ("second", vec![PathStep::Index(3)])]), data, &errors);
    }
}

/// The null has its reason already: the errors that came with it are all there are, as for a
/// field that failed.
#[test]
fn a_non_null_value_that_is_null_with_its_errors() {
    let errors = [r#"first @ ["things",0,"v","a"]"#, r#"first @ ["things",2,"v","a"]"#];
    let data = r#"{"things":[null,{"v":[2],"tail":2},null]}"#;
    check(&with_errors(Ty::OBJECT.non_null(), "null", &[("first", vec![key("a")])]), data, &errors);
}

/// Without errors it is the same as `raw`.
#[test]
fn a_value_with_no_errors() {
    let data = r#"{"things":[{"v":[],"tail":1},{"v":[2],"tail":2},{"v":[],"tail":null}]}"#;
    check(&with_errors(Ty::OBJECT, "[]", &[]), data, &[r#"no tail @ ["things",2,"tail"]"#]);
    let errors = [0, 2].map(|row| format!(r#"a non-null field resolved to null @ ["things",{row},"v"]"#));
    let data = r#"{"things":[null,{"v":[2],"tail":2},null]}"#;
    check(&with_errors(Ty::OBJECT.non_null(), "null", &[]), data, &errors.each_ref().map(|error| &**error));
}

/// Text that is not JSON is an error of its own, before the ones that came with it.
#[test]
fn text_that_is_not_json_with_errors() {
    let inside = [("first", vec![key("a")]), ("second", vec![])];
    let at = |row: usize| [format!(r#"{NOT_JSON} @ ["things",{row},"v"]"#), format!(r#"first @ ["things",{row},"v","a"]"#), format!(r#"second @ ["things",{row},"v"]"#)];
    let all: Vec<String> = at(0).into_iter().chain(at(2)).chain([r#"no tail @ ["things",2,"tail"]"#.to_owned()]).collect();
    let mut all: Vec<&str> = all.iter().map(|error| &**error).collect();
    check(&with_errors(Ty::OBJECT, "{", &inside), r#"{"things":[{"v":null,"tail":1},{"v":[2],"tail":2},{"v":null,"tail":null}]}"#, &all);
    all.pop();
    check(&with_errors(Ty::OBJECT.non_null(), "{", &inside), r#"{"things":[null,{"v":[2],"tail":2},null]}"#, &all);
}

/// An effect that needs the field sees a value that has errors inside as a value, and a null
/// that came with errors as a failure. A provided field reports the same way.
#[test]
fn a_value_with_errors_is_needed_and_provided() {
    let (ready, query) = things(|schema, thing| {
        let reader = effect(|frame, _| copy_need(frame)).on::<Thing>();
        let reader = schema.effect(thing, "reader", Ty::STRING, reader).id();
        let own = effect(|frame, _| {
            let values: Vec<&str> = (0..frame.len()).map(|row| ["[null]", "null", "[]"][frame.row(row).get::<Thing>().id as usize]).collect();
            for row in 0..frame.len() {
                let _ = frame.at(row).null();
            }
            let mut frame = frame.provided(0);
            for (row, value) in values.into_iter().enumerate() {
                let raw = Raw::new(value);
                let _ = frame.at(row).raw(if value == "[]" { raw } else { raw.error("inside", vec![PathStep::Index(0)]) });
            }
        });
        let own = schema.effect(thing, "own", Ty::INT, own).id();
        let provided = schema.plan.provided(thing, "p", Ty::OBJECT.list(), own).id();
        schema.plan.needs(reader, provided);
    });
    let data = r#"{"things":[{"reader":"reader [null]","own":null,"p":[null]},{"reader":null,"own":null,"p":null},{"reader":"reader []","own":null,"p":[]}]}"#;
    let errors = [
        r#"inside @ ["things",0,"p",0]"#,
        r#"`reader` could not be resolved because `p` failed @ ["things",1,"reader"]"#,
        r#"inside @ ["things",1,"p",0]"#,
    ];
    check(&ready.run(query, &root(&[0, 1, 2])), data, &errors);
}

// ---- Artifacts --------------------------------------------------------------------------

struct Statement(Vec<&'static str>);

/// One kernel at two fields, each with what was compiled for it, in place and stored.
#[test]
fn an_artifact_is_read_beside_the_arguments() {
    fn write(cx: FieldCx<'_>, sink: &mut Sink) -> Flow {
        sink.str(&format!("{} limit {}", cx.artifact::<Statement>().0.join("+"), cx.args::<i64>()))
    }
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    let pure = schema.kernels.pure(pure_fn(|_: &Thing, cx, out| out.leaf(|s| write(cx, s))));
    let stored = schema.kernels.effect(effect(|frame, cx| drop(frame.at(0).leaf(|s| write(cx, s)))));
    for (key, kernel, columns, limit) in [("a", pure, vec!["x"], 1i64), ("b", stored, vec!["x", "y"], 2), ("c", pure, vec!["z"], 3), ("d", stored, vec![], 4)] {
        schema.plan.field(&schema.kernels, query, key, Ty::STRING, kernel).artifact(Statement(columns)).args(limit);
    }
    schema.pure(query, "plain", Ty::INT, id());
    let ready = schema.finish();
    let data = r#"{"a":"x limit 1","b":"x+y limit 2","c":"z limit 3","d":" limit 4","plain":1}"#;
    check(&ready.run(query, &Thing { id: 1 }), data, &[]);
    let display = ready.plan.to_string();
    let marked: Vec<bool> = display.lines().skip(1).map(|line| line.ends_with("  artifact")).collect();
    assert_eq!(marked, [true, true, true, true, false], "{display}");
}

fn read_artifact(describe: impl FnOnce(FieldRef<'_>)) {
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    describe(schema.effect(query, "v", Ty::INT, effect(|frame, cx| drop(frame.at(0).leaf(|s| s.int(cx.artifact::<Statement>().0.len() as i64))))));
    schema.finish().run(query, &Thing { id: 1 });
}

#[test]
#[should_panic(expected = "field `v` has no artifact of type `additions::Statement`")]
fn a_missing_artifact_panics() {
    read_artifact(|_| ());
}

/// Arguments are not looked at for it.
#[test]
#[should_panic(expected = "field `v` has no artifact of type `additions::Statement`")]
fn an_artifact_of_another_type_panics() {
    read_artifact(|field| _ = field.artifact(1i64).args(Statement(vec![])));
}

/// A kernel that says it reads an artifact has it checked before anything runs.
fn declared_artifact(describe: impl FnOnce(FieldRef<'_>)) {
    struct Compiled;
    impl EffectKernel for Compiled {
        fn describe(&self, needs: &mut Needs) {
            needs.artifact::<Statement>();
        }
        fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
            let _ = frame.at(0).leaf(|s| s.int(cx.artifact::<Statement>().0.len() as i64));
        }
    }
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    describe(schema.effect(query, "v", Ty::INT, Compiled));
    let ready = schema.finish();
    check(&ready.run(query, &Thing { id: 1 }), r#"{"v":1}"#, &[]);
}

#[test]
fn a_declared_artifact_that_is_there() {
    declared_artifact(|field| _ = field.artifact(Statement(vec!["x"])));
}

#[test]
#[should_panic(expected = "field `v` reads an artifact of type `additions::Statement` and was given none")]
fn a_declared_artifact_that_is_missing_panics_at_finish() {
    declared_artifact(|field| _ = field.args(Statement(vec!["x"])));
}

#[test]
#[should_panic(expected = "field `v` reads an artifact of type `additions::Statement` and was given `i64`")]
fn a_declared_artifact_of_another_type_panics_at_finish() {
    declared_artifact(|field| _ = field.artifact(1i64));
}

/// The plan owns it, and drops it once.
#[test]
fn an_artifact_lives_as_long_as_the_plan() {
    struct Held(Arc<dyn Any + Send + Sync>);
    let value: Arc<dyn Any + Send + Sync> = Arc::new(1i64);
    let mut schema = Schema::new();
    let query = schema.position::<Thing>();
    schema.effect(query, "v", Ty::INT, effect(|frame, cx| drop(frame.at(0).leaf(|s| s.int(*cx.artifact::<Held>().0.downcast_ref().unwrap()))))).artifact(Held(value.clone()));
    let ready = schema.finish();
    for _ in 0..2 {
        check(&ready.run(query, &Thing { id: 1 }), r#"{"v":1}"#, &[]);
    }
    assert_eq!(Arc::strong_count(&value), 2);
    drop(ready);
    assert_eq!(Arc::strong_count(&value), 1);
}
