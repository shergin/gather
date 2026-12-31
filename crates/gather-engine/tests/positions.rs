//! What a position is built from: fields of objects that were given no position for them, and
//! fields that occur more than once in a selection, or in a selection of many.

mod common;

use std::sync::Mutex;
use std::time::{Duration, Instant};

use common::*;
use gather_engine::*;

struct User {
    id: i64,
}

struct Root(Vec<User>);

fn root() -> Root {
    Root(vec![User { id: 1 }, User { id: 2 }])
}

type Give = for<'y, 'a> fn(&'a Root, Yield<'y, 'a>) -> Flow;

// ---- Objects without a position ---------------------------------------------------------

const NOWHERE: &str = "an object was returned for field `v`, which was planned for none: it has no position for one";

/// Runs `{ before v after }`, where `v` is declared as `ty`, was given no position, and has a
/// kernel that does not say that it yields objects. It is pure or an effect, and so is `after`,
/// so that a pure `v` is written with and without a store. `data` is what the response has for `v`,
/// or `None` if the null goes up to the root. There is an error for each of `errors`, which are
/// messages with paths.
#[track_caller]
fn check_nowhere(ty: Ty, give: Give, data: Option<&str>, errors: &[(&str, &str)]) {
    for (by_effect, stores) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut schema = Schema::new();
        let query = schema.position::<Root>();
        let count = |root: &Root, s: &mut Sink| s.int(root.0.len() as i64);
        schema.pure(query, "before", Ty::INT, leaf(count));
        if by_effect {
            schema.effect(query, "v", ty, effect(move |frame, _| _ = give(frame.row(0).get(), frame.at(0))));
        } else {
            schema.pure(query, "v", ty, pure_fn(move |root: &Root, _, out| give(root, out)));
        }
        if stores {
            schema.effect(query, "after", Ty::INT, effect_leaf(count));
        } else {
            schema.pure(query, "after", Ty::INT, leaf(count));
        }
        let response = schema.build().run(query, &root());
        let how = format!("{ty}, effect {by_effect}, beside an effect {stores}");
        let whole = data.map_or("null".to_owned(), |v| format!(r#"{{"before":2,"v":{v},"after":2}}"#));
        assert_eq!(std::str::from_utf8(&response.data).unwrap(), whole, "{how}");
        let found: Vec<(ErrorKind, &str, String)> = response.errors.iter().map(|error| (error.kind, &*error.message, error.path_json())).collect();
        let expected: Vec<(ErrorKind, &str, String)> = errors.iter().map(|(message, path)| (ErrorKind::Mistake, *message, path.to_string())).collect();
        assert_eq!(found, expected, "{how}");
        assert_eq!((response.unlisted, response.cut), (0, None), "{how}");
    }
}

#[test]
fn one_object_fails_the_field() {
    let ways: [Give; 3] = [|root, out| out.one(&root.0[0]), |root, out| out.one(Row::of(&root.0[0])), |_, out| out.keep(User { id: 3 }, |kept, out| out.one(kept))];
    for give in ways {
        check_nowhere(Ty::OBJECT, give, Some("null"), &[(NOWHERE, r#"["v"]"#)]);
        check_nowhere(Ty::OBJECT.non_null(), give, None, &[(NOWHERE, r#"["v"]"#)]);
    }
}

/// An error for each object, and none for the null between them.
#[test]
fn an_item_fails_at_its_own_place() {
    let give: Give = |root, out| {
        out.list(|items| {
            items.item().one(&root.0[0])?;
            items.item().null()?;
            items.item().one(&root.0[1])
        })
    };
    let [first, last] = [(NOWHERE, r#"["v",0]"#), (NOWHERE, r#"["v",2]"#)];
    check_nowhere(Ty::OBJECT.list(), give, Some("[null,null,null]"), &[first, last]);
    // The first violation takes the list, and what comes after it goes nowhere.
    check_nowhere(Ty::OBJECT.non_null().list(), give, Some("null"), &[first]);
    check_nowhere(Ty::OBJECT.non_null().list().non_null(), give, None, &[first]);
}

#[test]
fn each_of_the_objects_given_together_fails() {
    let lent: Give = |root, out| out.list(|items| items.extend(&root.0));
    let kept: Give = |_, out| out.keep(root().0, |kept, out| out.list(|items| items.extend(kept)));
    let [first, second] = [(NOWHERE, r#"["v",0]"#), (NOWHERE, r#"["v",1]"#)];
    for give in [lent, kept] {
        check_nowhere(Ty::OBJECT.list(), give, Some("[null,null]"), &[first, second]);
        check_nowhere(Ty::OBJECT.non_null().list(), give, Some("null"), &[first]);
        check_nowhere(Ty::OBJECT.non_null().list().non_null(), give, None, &[first]);
    }
}

#[test]
fn an_item_of_a_nested_list_fails_at_its_own_place() {
    let give: Give = |root, out| {
        out.list(|items| {
            items.item().list(|inner| inner.extend(&root.0))?;
            items.item().list(|inner| inner.item().one(&root.0[0]))
        })
    };
    let object = Ty::OBJECT;
    let all = [(NOWHERE, r#"["v",0,0]"#), (NOWHERE, r#"["v",0,1]"#), (NOWHERE, r#"["v",1,0]"#)];
    check_nowhere(object.list().list(), give, Some("[[null,null],[null]]"), &all);
    // The null stops at the inner list, at the outer one, or nowhere.
    check_nowhere(object.non_null().list().list(), give, Some("[null,null]"), &[all[0], all[2]]);
    check_nowhere(object.non_null().list().non_null().list(), give, Some("null"), &all[..1]);
    check_nowhere(object.non_null().list().non_null().list().non_null(), give, None, &all[..1]);
}

/// Without an object there is nothing to find a position for.
#[test]
fn a_field_without_a_position_may_yield_no_object() {
    check_nowhere(Ty::OBJECT, |_, out| out.null(), Some("null"), &[]);
    check_nowhere(Ty::OBJECT.list(), |_, out| out.list(|_| Ok(())), Some("[]"), &[]);
    check_nowhere(Ty::OBJECT.list(), |root, out| out.list(|items| items.extend(&root.0[..0])), Some("[]"), &[]);
}

/// The type it names is what is wrong with it, as at a field with positions for other types.
#[test]
fn an_object_that_names_a_type_is_of_none_of_the_fields() {
    let unplanned = "an object of type 9 is not a possible type of field `v`";
    check_nowhere(Ty::OBJECT, |root, out| out.one(Object::from(&root.0[0]).of(ObjectId(9))), Some("null"), &[(unplanned, r#"["v"]"#)]);
    let list: Give = |root, out| {
        out.list(|items| {
            items.item().one(Object::from(&root.0[0]).of(ObjectId(9)))?;
            items.item().one(&root.0[0])
        })
    };
    check_nowhere(Ty::OBJECT.list(), list, Some("[null,null]"), &[(unplanned, r#"["v",0]"#), (NOWHERE, r#"["v",1]"#)]);
}

/// The object fails for each row where it was yielded, and the other rows and fields stand.
#[test]
fn the_objects_beside_one_that_fails_stand() {
    for by_effect in [false, true] {
        let mut schema = Schema::new();
        let (query, user) = (schema.position::<Root>(), schema.position::<User>());
        schema.pure(query, "users", Ty::OBJECT.list(), list(|root: &Root| &root.0)).child(user);
        schema.pure(user, "id", Ty::INT, leaf(|user: &User, s| s.int(user.id)));
        fn give<'a>(user: &'a User, out: Yield<'_, 'a>) -> Flow {
            if user.id == 1 { out.one(user) } else { out.null() }
        }
        if by_effect {
            schema.effect(user, "v", Ty::OBJECT, effect(|frame, _| (0..frame.len()).for_each(|row| _ = give(frame.row(row).get(), frame.at(row)))));
        } else {
            schema.pure(user, "v", Ty::OBJECT, pure_fn(|user: &User, _, out| give(user, out)));
        }
        let response = schema.build().run(query, &root());
        check(&response, r#"{"users":[{"id":1,"v":null},{"id":2,"v":null}]}"#, &[&format!(r#"{NOWHERE} @ ["users",0,"v"]"#)]);
    }
}

/// A field that an effect provides has no kernel to say what it yields, and an effect that needs
/// the field finds that it failed.
#[test]
fn a_provided_field_without_a_position_fails_and_so_does_what_needs_it() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let kernel = effect(|frame, _| {
        let root: &Root = frame.row(0).get();
        let _ = frame.at(0).leaf(|s| s.int(1));
        let _ = frame.provided(0).at(0).one(&root.0[0]);
    });
    let own = schema.effect(query, "own", Ty::INT, kernel).id();
    let v = schema.plan.provided(query, "v", Ty::OBJECT, own).id();
    let reader = schema.effect(query, "reader", Ty::INT, effect(|frame, _| assert!(matches!(frame.need(0, 0), Needed::Failed)))).id();
    schema.plan.needs(reader, v);
    let errors = [format!(r#"{NOWHERE} @ ["v"]"#), r#"`reader` could not be resolved because `v` failed @ ["reader"]"#.to_owned()];
    check(&schema.build().run(query, &root()), r#"{"own":1,"v":null,"reader":null}"#, &errors.each_ref().map(String::as_str));
}

#[test]
fn nothing_is_filed_for_a_field_without_a_position() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let kernel = effect(|frame, _| {
        let root: &Root = frame.row(0).get();
        assert_eq!((frame.child(None), frame.child(Some(ObjectId(9)))), (None, None));
        assert_eq!(frame.file(&root.0[0]), None);
        assert_eq!(frame.file(Object::from(&root.0[0]).of(ObjectId(9))), None);
        let _ = frame.at(0).null();
    });
    schema.effect(query, "v", Ty::OBJECT, kernel);
    let (response, frames) = schema.build().run_observed(query, &root());
    check(&response, r#"{"v":null}"#, &[]);
    assert_eq!(frames.total(), 1);
}

/// A kernel that says it yields objects has the lack of a position found when the plan is built.
/// The same for a pure one is in `mistakes.rs`.
#[test]
#[should_panic(expected = "field `v` yields objects but has no child position")]
fn an_effect_that_declares_objects_needs_a_position_at_build() {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    schema.effect(query, "v", Ty::OBJECT, effect(|_, _| {}).yields::<User>());
    schema.build();
}

// ---- Occurrences ------------------------------------------------------------------------

/// The keys of the fields here, by number.
const KEYS: [&str; 4] = ["a", "b", "c", "d"];

/// A selection: the number of a field and the condition of each occurrence, in order. The fields in
/// `hidden` are there before it, without an occurrence. Returns the plan and what runs log: each
/// field logs its number. The fields with odd numbers are effects.
fn selection(occurrences: &[(usize, When)], hidden: &[usize]) -> (Ready, Pos, Log) {
    fn add<'b>(schema: &'b mut Schema, at: Pos, field: usize, log: &Log) -> FieldRef<'b> {
        let log = log.clone();
        let write = move |_: &Root, s: &mut Sink| {
            log.push(field as i64);
            s.int(field as i64)
        };
        if field % 2 == 1 { schema.effect(at, KEYS[field], Ty::INT, effect_leaf(write)) } else { schema.pure(at, KEYS[field], Ty::INT, leaf(write)) }
    }
    let (mut schema, log) = (Schema::new(), Log::default());
    let query = schema.position::<Root>();
    let mut ids: [Option<FieldId>; KEYS.len()] = [None; KEYS.len()];
    for &field in hidden {
        ids[field] = Some(add(&mut schema, query, field, &log).hidden().id());
    }
    for &(field, when) in occurrences {
        match ids[field] {
            Some(id) => schema.plan.also(id, when),
            None => ids[field] = Some(add(&mut schema, query, field, &log).when(when).id()),
        }
    }
    (schema.build(), query, log)
}

/// Checks that the fields `emitted` are in the response, in that order, and that each ran once and
/// nothing else did.
#[track_caller]
fn check_emitted(plan: &(Ready, Pos, Log), conditions: &[u32], emitted: &[usize], what: &str) {
    let (ready, query, log) = plan;
    let before = log.get().len();
    let request = conditions.iter().fold(Request::default(), |request, bit| request.condition(*bit));
    let response = ready.run_with(*query, &root(), request);
    let fields: Vec<String> = emitted.iter().map(|&field| format!(r#""{}":{field}"#, KEYS[field])).collect();
    assert_eq!(std::str::from_utf8(&response.data).unwrap(), format!("{{{}}}", fields.join(",")), "{what}, conditions {conditions:?}");
    assert!(response.errors.is_empty(), "{what}: {:?}", response.errors);
    let (mut ran, mut expected) = (log.get()[before..].to_vec(), emitted.iter().map(|&field| field as i64).collect::<Vec<_>>());
    ran.sort_unstable();
    expected.sort_unstable();
    assert_eq!(ran, expected, "{what}, conditions {conditions:?}");
}

/// `{ a @0  b  a @1  c @0  b @2  a  c @1 }`, where `@0` is a condition.
#[test]
fn a_field_stands_at_its_first_included_occurrence() {
    let [zero, one, two] = [0, 1, 2].map(When::bit);
    let (a, b, c) = (0, 1, 2);
    let plan = selection(&[(a, zero), (b, When::ALWAYS), (a, one), (c, zero), (b, two), (a, When::ALWAYS), (c, one)], &[]);
    let cases: [(&[u32], &[usize]); 8] = [
        (&[], &[b, a]),
        (&[0], &[a, b, c]),
        (&[1], &[b, a, c]),
        (&[2], &[b, a]),
        (&[0, 1], &[a, b, c]),
        (&[0, 2], &[a, b, c]),
        (&[1, 2], &[b, a, c]),
        (&[0, 1, 2], &[a, b, c]),
    ];
    for (conditions, emitted) in cases {
        check_emitted(&plan, conditions, emitted, "the selection");
    }
}

/// `{ b @1  a  c @0  b @0  c @0 }`, where `a`, `b` and `c` were hidden before: each is emitted where
/// it was given an occurrence, and a field that was given none is not there.
#[test]
fn a_hidden_field_stands_where_it_was_given_an_occurrence() {
    let (a, b, c, d) = (0, 1, 2, 3);
    let [zero, one] = [0, 1].map(When::bit);
    let plan = selection(&[(b, one), (a, When::ALWAYS), (c, zero), (b, zero), (c, zero)], &[c, d, b, a]);
    let cases: [(&[u32], &[usize]); 4] = [(&[], &[a]), (&[0], &[a, c, b]), (&[1], &[b, a]), (&[0, 1], &[b, a, c])];
    for (conditions, emitted) in cases {
        check_emitted(&plan, conditions, emitted, "the selection");
    }
}

/// Selections of up to nine occurrences, each run under every set of the conditions they use. What
/// is emitted is found by going through the selection: an occurrence whose condition holds is
/// emitted, unless the field was already.
#[test]
fn every_selection_emits_what_it_includes() {
    let whens = [When::ALWAYS, When::NEVER, When::bit(0), When::bit(1), When::bit(62), When::bit(0).or(When::bit(62))];
    let holds = |when: usize, set: &[u32]| match when {
        0 => true,
        1 => false,
        2 => set.contains(&0),
        3 => set.contains(&1),
        4 => set.contains(&62),
        _ => set.contains(&0) || set.contains(&62),
    };
    let mut state = 1_u64;
    let mut below = |bound: usize| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % bound
    };
    for _ in 0..if cfg!(miri) { 10 } else { 400 } {
        let hidden: Vec<usize> = (0..KEYS.len()).filter(|_| below(4) == 0).collect();
        let chosen: Vec<(usize, usize)> = (0..below(10)).map(|_| (below(KEYS.len()), below(whens.len()))).collect();
        let occurrences: Vec<(usize, When)> = chosen.iter().map(|&(field, when)| (field, whens[when])).collect();
        let plan = selection(&occurrences, &hidden);
        for set in 0..8 {
            let conditions: Vec<u32> = [0, 1, 62].into_iter().enumerate().filter(|(at, _)| set >> at & 1 == 1).map(|(_, bit)| bit).collect();
            let mut emitted: Vec<usize> = Vec::new();
            for &(field, when) in &chosen {
                if holds(when, &conditions) && !emitted.contains(&field) {
                    emitted.push(field);
                }
            }
            check_emitted(&plan, &conditions, &emitted, &format!("{occurrences:?}, hidden {hidden:?}"));
        }
    }
}

// ---- Time -------------------------------------------------------------------------------

/// Builds a position with `add(.., n)` and with `add(.., 4 * n)`, and asserts that the larger takes
/// about four times as long as the smaller, and not sixteen times. Each is measured several times
/// and the least is taken, so what else the machine does matters little.
#[track_caller]
fn grows_with_the_size(n: usize, add: impl Fn(&mut PlanBuilder, &KernelSet, Pos, KernelId, usize)) {
    // One measurement at a time.
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut kernels = KernelSet::new();
    let kernel = kernels.pure(leaf(|_: &Root, s| s.int(1)));
    let mut least = [Duration::MAX; 2];
    for _ in 0..7 {
        for (least, n) in least.iter_mut().zip([n, 4 * n]) {
            let start = Instant::now();
            let mut builder = PlanBuilder::new();
            let query = builder.position(ObjectId(0), RowType::of::<Root>());
            add(&mut builder, &kernels, query, kernel, n);
            let plan = builder.build();
            *least = start.elapsed().min(*least);
            assert_eq!(plan.positions(), 1);
        }
    }
    let growth = least[1].as_secs_f64() / least[0].as_secs_f64();
    let shown = format!("{least:?} for {n} and {}: {growth:.1} times as long for 4 times the size", 4 * n);
    eprintln!("{shown}");
    assert!(growth < 8.0, "{shown}");
}

#[test]
#[cfg_attr(miri, ignore = "it measures time")]
fn a_position_of_many_fields_is_built_in_time() {
    grows_with_the_size(10_000, |builder, kernels, at, kernel, n| {
        for field in 0..n {
            builder.field(kernels, at, &format!("f{field}"), Ty::INT, kernel);
        }
    });
}

#[test]
#[cfg_attr(miri, ignore = "it measures time")]
fn a_position_of_many_occurrences_is_built_in_time() {
    grows_with_the_size(10_000, |builder, kernels, at, kernel, n| {
        let fields = ["a", "b", "c"].map(|key| builder.field(kernels, at, key, Ty::INT, kernel).when(When::bit(0)).id());
        for occurrence in 0..n {
            builder.also(fields[occurrence % 3], When::bit(occurrence as u32 % 63));
        }
    });
}
