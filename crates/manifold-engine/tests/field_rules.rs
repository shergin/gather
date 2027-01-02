//! Rules before a field, about the request and about the object that the field is of: when each is
//! asked, which kernels are not called, what is not paid for, and what is in the response instead.
//! Rules about the objects that a field returns are in `rules.rs`.

mod common;
mod rules_kit;

use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use common::*;
use manifold_engine::*;
use rules_kit::*;

// ---- Kernels ----------------------------------------------------------------------------

/// The rows of each call of a kernel, by their numbers.
#[derive(Clone, Default)]
struct Calls(Arc<Mutex<Vec<Vec<i64>>>>);

impl Calls {
    fn note(&self, rows: Vec<i64>) {
        self.0.lock().unwrap().push(rows);
    }

    /// The calls since this was last asked.
    fn take(&self) -> Vec<Vec<i64>> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// The ways to resolve a field to ten times the number of its object.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// A pure field, which the writer computes.
    Written,
    /// An effect that answers when it starts.
    AtOnce,
    /// An effect with one future for the frame.
    Later,
    /// An effect with a future for each row, the last of which is ready first.
    Each,
    /// An effect that leaves the frame with a batcher.
    Batched,
}

const WAYS: [Way; 5] = [Way::Written, Way::AtOnce, Way::Later, Way::Each, Way::Batched];
const EFFECTS: [Way; 4] = [Way::AtOnce, Way::Later, Way::Each, Way::Batched];

fn ids(frame: &Frame<'_, '_>) -> Vec<i64> {
    (0..frame.len()).map(|row| frame.row(row).get::<Node>().id).collect()
}

fn write_all(frame: &mut Frame<'_, '_>) {
    for row in 0..frame.len() {
        let id = frame.row(row).get::<Node>().id;
        let _ = frame.at(row).leaf(|sink| sink.int(id * 10));
    }
}

/// Holds frames until the request has nothing else to run.
#[derive(Default)]
struct Queue(Mutex<Vec<Target>>);

impl Batcher for Queue {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let waiting = std::mem::take(&mut *self.0.lock().unwrap());
        waiting.iter().for_each(|target| write_all(&mut scope.frame(*target)));
        !waiting.is_empty()
    }
}

/// What an effect costs here for every row.
const COST: u32 = 3;

/// Adds a field to `at` that is resolved in the way `way`, and notes the calls of its kernel.
fn add<'b>(schema: &'b mut Schema, at: Pos, key: &str, ty: Ty, way: Way, calls: &Calls) -> FieldRef<'b> {
    let calls = calls.clone();
    if way == Way::Written {
        let kernel = leaf(move |node: &Node, sink| {
            calls.note(vec![node.id]);
            sink.int(node.id * 10)
        });
        return schema.pure(at, key, ty, kernel);
    }
    let kernel = effect(move |frame, cx| {
        calls.note(ids(frame));
        let rows = frame.len();
        match way {
            Way::Written | Way::AtOnce => write_all(frame),
            Way::Later => frame.once(yield_times(3), |frame, ()| write_all(frame)),
            Way::Each => {
                let mut left = rows;
                let work = |row: Row<'_>| {
                    left -= 1;
                    let (id, turns) = (row.get::<Node>().id, left);
                    async move {
                        yield_times(turns).await;
                        id * 10
                    }
                };
                frame.each(work, |frame, row, value| _ = frame.at(row).leaf(|sink| sink.int(value)));
            }
            Way::Batched => cx.batcher(Queue::default).0.lock().unwrap().push(frame.target()),
        }
    });
    schema.effect(at, key, ty, kernel).cost(COST)
}

/// `{ kids { <fields> } }`
fn kids_plan(fields: impl FnOnce(&mut Schema, Pos)) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
    fields(&mut schema, kid);
    (schema.build(), root)
}

/// The data of `{ kids { <keys> } }` for these kids: a field is what `value` says of its key and its
/// kid, or null.
fn kids_data(kids: &[i64], keys: &[&str], value: impl Fn(&str, i64) -> Option<i64>) -> String {
    let field = |key: &str, id: i64| format!(r#""{key}":{}"#, value(key, id).map_or("null".to_owned(), |value| value.to_string()));
    let kid = |id: &i64| format!("{{{}}}", keys.iter().map(|key| field(key, *id)).collect::<Vec<_>>().join(","));
    format!(r#"{{"kids":[{}]}}"#, kids.iter().map(kid).collect::<Vec<_>>().join(","))
}

fn refs(errors: &[String]) -> Vec<&str> {
    errors.iter().map(String::as_str).collect()
}

/// Notes how many rows each effect is said to be started on.
#[derive(Default)]
struct Starts(Mutex<Vec<usize>>);

impl Observer for Starts {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        if work.kind == WorkKind::Effect {
            self.0.lock().unwrap().push(work.size);
        }
        None
    }
}

// ---- Arguments --------------------------------------------------------------------------

struct Times(i64);

/// Whether the arguments can be made, a context value.
struct Variable(Option<i64>);

/// Takes the argument from [`Variable`], and counts how often it was asked.
#[derive(Clone, Default)]
struct FromVariable(Arc<AtomicUsize>);

impl Recipe for FromVariable {
    type Args = Times;

    fn make(&self, context: &Context) -> Result<Times, Failure> {
        self.0.fetch_add(1, SeqCst);
        context.get::<Variable>().and_then(|variable| variable.0).map(Times).ok_or_else(|| "the variable is null".into())
    }
}

// ---- About the request ------------------------------------------------------------------

/// It is asked once, however many objects there are. At a no the field fails for each, and its kernel
/// is neither called nor paid for.
#[test]
fn a_rule_about_the_request_is_asked_once_for_all_objects() {
    for way in WAYS {
        for answer in [Ok(()), Err("closed")] {
            let (asked, calls) = (Log::default(), Calls::default());
            let (ready, root) = kids_plan(|schema, kid| {
                add(schema, kid, "f", Ty::INT, way, &calls).rules([answers_with(answer, 1, &asked)]);
                add(schema, kid, "open", Ty::INT, Way::Written, &Calls::default());
            });
            let response = ready.run(root, &node(9, &[1, 2, 3]));
            let data = kids_data(&[1, 2, 3], &["f", "open"], |key, id| (key == "open" || answer.is_ok()).then_some(id * 10));
            let errors: Vec<String> = (0..3).filter(|_| answer.is_err()).map(|kid| format!(r#"Denied: closed @ ["kids",{kid},"f"]"#)).collect();
            answers(&response, &data, &refs(&errors));
            let expected = match (answer, way) {
                (Err(_), _) => vec![],
                (_, Way::Written) => vec![vec![1], vec![2], vec![3]],
                _ => vec![vec![1, 2, 3]],
            };
            assert_eq!((asked.get(), calls.take()), (vec![1], expected), "{way:?}");
            assert_eq!(response.spent, if answer.is_ok() && way != Way::Written { u64::from(COST) * 3 } else { 0 });
        }
        // A field of no object asks nobody.
        let asked = Log::default();
        let (ready, root) = kids_plan(|schema, kid| _ = add(schema, kid, "f", Ty::INT, way, &Calls::default()).rules([answers_with(Ok(()), 1, &asked)]));
        answers(&ready.run(root, &node(9, &[])), r#"{"kids":[]}"#, &[]);
        assert_eq!(asked.get(), [0i64; 0]);
    }
}

/// `{ kids { self { name slow } } }`: `self` is pure, and is stored for the effect below it.
#[test]
fn nothing_starts_below_a_stored_field_that_is_told_no() {
    for about_the_request in [false, true] {
        let (asked, calls, below) = (Log::default(), Calls::default(), Calls::default());
        let mut schema = Schema::new();
        let [root, kid, object] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
        let called = calls.clone();
        let itself = pure_fn(move |node: &Node, _, out| {
            called.note(vec![node.id]);
            out.one(node)
        });
        let rule = if about_the_request { answers_with(Err("closed"), 1, &asked) } else { yours(&asked) };
        schema.pure(kid, "self", Ty::OBJECT, itself).child(object).rules([rule]);
        add(&mut schema, object, "slow", Ty::INT, Way::Later, &below);
        let (ready, context, frames) = (schema.build(), no(&[1, 3]), Frames::default());
        let response = ready.run_with(root, &node(9, &[1, 2, 3]), Request::new(&context).observer(&frames));
        if about_the_request {
            let errors = [0, 1, 2].map(|kid| format!(r#"Denied: closed @ ["kids",{kid},"self"]"#));
            answers(&response, r#"{"kids":[{"self":null},{"self":null},{"self":null}]}"#, &refs(&errors));
            assert_eq!((asked.get(), calls.take(), below.take(), frames.at(object)), (vec![1], vec![], vec![], vec![]));
        } else {
            let errors = [denied(1, r#"["kids",0,"self"]"#), denied(3, r#"["kids",2,"self"]"#)];
            answers(&response, r#"{"kids":[{"self":null},{"self":{"slow":20}},{"self":null}]}"#, &refs(&errors));
            assert_eq!((asked.get(), calls.take(), below.take(), frames.at(object)), (vec![1, 2, 3], vec![vec![2]], vec![vec![2]], vec![1]));
        }
    }
}

/// The arguments are made when the rule has said yes, and a request that is told no is not told what is
/// wrong with its arguments.
#[test]
fn a_rule_is_asked_before_the_arguments_are_made() {
    for way in WAYS {
        for (answer, variable, error) in
            [(Ok(()), Some(2), None), (Ok(()), None, Some("Failed: the variable is null")), (Err("closed"), Some(2), Some("Denied: closed")), (Err("closed"), None, Some("Denied: closed"))]
        {
            // It does not matter which is said first.
            for rules_first in [false, true] {
                let (asked, calls, recipe) = (Log::default(), Calls::default(), FromVariable::default());
                let rules = [answers_with(answer, 1, &asked), yours(&asked)];
                let (ready, root) = kids_plan(|schema, kid| {
                    let field = add(schema, kid, "f", Ty::INT, way, &calls);
                    _ = if rules_first { field.rules(rules).args_from(recipe.clone()) } else { field.args_from(recipe.clone()).rules(rules) };
                });
                let response = ready.run_with(root, &node(9, &[1, 2]), Request::new(&no(&[2]).with(Variable(variable))));
                let errors = match error {
                    Some(error) => [0, 1].map(|kid| format!(r#"{error} @ ["kids",{kid},"f"]"#)).to_vec(),
                    None => vec![denied(2, r#"["kids",1,"f"]"#)],
                };
                answers(&response, &kids_data(&[1, 2], &["f"], |_, id| (error.is_none() && id == 1).then_some(10)), &refs(&errors));
                assert_eq!(recipe.0.load(SeqCst), usize::from(answer.is_ok()), "{way:?}");
                // Where there are no arguments, nobody is asked about the objects.
                assert_eq!(asked.get(), if error.is_none() { vec![1, 1, 2] } else { vec![1] });
                assert_eq!(calls.take(), if error.is_none() { vec![vec![1]] } else { vec![] });
            }
        }
    }
}

/// A kernel reads its arguments as ever: the plan's own, and what a recipe makes.
#[test]
fn a_field_with_rules_has_its_arguments() {
    let times = || {
        effect(|frame, cx| {
            for row in 0..frame.len() {
                let id = frame.row(row).get::<Node>().id;
                let _ = frame.at(row).leaf(|sink| sink.int(id * cx.args::<Times>().0));
            }
        })
    };
    let written = || pure_fn(|node: &Node, cx, out| out.leaf(|sink| sink.int(node.id * cx.args::<Times>().0)));
    let (asked, recipe) = (Log::default(), FromVariable::default());
    let rules = || [answers_with(Ok(()), 1, &asked), yours(&asked)];
    let (ready, root) = kids_plan(|schema, kid| {
        schema.effect(kid, "a", Ty::INT, times()).args(Times(5)).rules(rules());
        schema.effect(kid, "b", Ty::INT, times()).rules(rules()).args(Times(6));
        schema.effect(kid, "c", Ty::INT, times()).args_from(recipe.clone()).rules(rules());
        schema.pure(kid, "d", Ty::INT, written()).args(Times(7)).rules(rules());
        schema.pure(kid, "e", Ty::INT, written()).rules(rules()).args_from(recipe.clone());
    });
    let response = ready.run_with(root, &node(9, &[1, 2]), Request::new(&no(&[]).with(Variable(Some(8)))));
    answers(&response, r#"{"kids":[{"a":5,"b":6,"c":8,"d":7,"e":8},{"a":10,"b":12,"c":16,"d":14,"e":16}]}"#, &[]);
    assert_eq!(recipe.0.load(SeqCst), 2);
}

/// Each field of the root of a serial run has a scope of its own, so each asks for itself, when its turn
/// comes: the second field is told no for what the first one did.
#[test]
fn a_serial_run_asks_at_each_field_of_the_root() {
    struct Left(AtomicI64);
    let asked = Log::default();
    let rule = || {
        let asked = asked.clone();
        of_request(move |context| {
            let left = context.get::<Left>().unwrap().0.load(SeqCst);
            asked.push(left);
            if left > 0 { Ok(()) } else { Err("nothing is left".into()) }
        })
    };
    let takes = || {
        effect(|frame, cx| {
            let left = cx.context::<Left>().0.fetch_sub(1, SeqCst) - 1;
            frame.once(yield_times(2), move |frame, ()| _ = frame.at(0).leaf(|sink| sink.int(left)));
        })
    };
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    for key in ["a", "b", "c"] {
        schema.effect(root, key, Ty::INT, takes()).cost(1).rules([rule()]);
    }
    schema.pure(root, "d", Ty::INT, leaf(|_: &Node, sink| sink.int(0))).rules([rule()]);
    let ready = schema.build();
    let errors = ["c", "d"].map(|key| format!(r#"Denied: nothing is left @ ["{key}"]"#));

    let context = Context::new().with(Left(AtomicI64::new(2)));
    let response = block_on(ready.execute_serial(root, &node(9, &[]), Request::new(&context)));
    answers(&response, r#"{"a":1,"b":0,"c":null,"d":null}"#, &refs(&errors));
    assert_eq!((asked.get(), response.spent), (vec![2, 1, 0, 0], 2));

    // In one scope all effects start before the writer comes to the pure field.
    let context = Context::new().with(Left(AtomicI64::new(2)));
    let response = ready.run_with(root, &node(9, &[]), Request::new(&context));
    answers(&response, r#"{"a":1,"b":0,"c":null,"d":null}"#, &refs(&errors));
    assert_eq!((asked.get()[4..].to_vec(), response.spent), (vec![2, 1, 0, 0], 2));
}

// ---- About the object -------------------------------------------------------------------

/// Each object is asked about, in order, and the kernel is given those that are told yes, in the same
/// order, and paid for them. Where there are none of those it is not called.
#[test]
fn a_kernel_has_the_rows_that_are_told_yes() {
    let kids = [1, 2, 3, 4];
    for way in WAYS {
        let (asked, calls) = (Log::default(), Calls::default());
        let (ready, root) = kids_plan(|schema, kid| {
            add(schema, kid, "f", Ty::INT, way, &calls).rules([yours(&asked)]);
            add(schema, kid, "open", Ty::INT, Way::Written, &Calls::default());
        });
        for some in 0..1 << kids.len() {
            let (no_to, yes): (Vec<i64>, Vec<i64>) = kids.into_iter().partition(|id| some >> (id - 1) & 1 == 1);
            let (context, starts, before) = (no(&no_to), Starts::default(), asked.get().len());
            let paid = if way == Way::Written { 0 } else { u64::from(COST) * yes.len() as u64 };
            // With as many points as it takes for those, and no more.
            let request = Request::new(&context).observer(&starts).budget(Budget { points: paid, ..Budget::UNLIMITED });
            let response = ready.run_with(root, &node(9, &kids), request);
            let data = kids_data(&kids, &["f", "open"], |key, id| (key == "open" || yes.contains(&id)).then_some(id * 10));
            let errors: Vec<String> = no_to.iter().map(|id| denied(*id, &format!(r#"["kids",{},"f"]"#, id - 1))).collect();
            answers(&response, &data, &refs(&errors));
            assert!(response.errors.iter().zip(&no_to).all(|(error, id)| error.source::<NotYours>() == Some(&NotYours(*id))));
            assert_eq!((&asked.get()[before..], response.spent), (&kids[..], paid));
            if way == Way::Written {
                assert_eq!(calls.take(), yes.iter().map(|id| vec![*id]).collect::<Vec<_>>());
            } else {
                let sizes: Vec<usize> = Some(yes.len()).filter(|len| *len > 0).into_iter().collect();
                assert_eq!((calls.take(), starts.0.into_inner().unwrap()), (Some(yes).filter(|yes| !yes.is_empty()).into_iter().collect(), sizes), "{way:?}");
            }
        }
    }
}

/// A field that is never null takes its object with it, and no others.
#[test]
fn a_no_at_a_field_that_is_never_null() {
    for way in WAYS {
        for item in [Ty::OBJECT, Ty::OBJECT.non_null()] {
            let mut schema = Schema::new();
            let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
            schema.pure(root, "kids", item.list(), list(|node: &Node| &node.kids)).child(kid);
            add(&mut schema, kid, "f", Ty::INT.non_null(), way, &Calls::default()).rules([yours(&Log::default())]);
            let response = schema.build().run_with(root, &node(9, &[1, 2, 3]), Request::new(&no(&[2, 3])));
            let errors = [denied(2, r#"["kids",1,"f"]"#), denied(3, r#"["kids",2,"f"]"#)];
            match item == Ty::OBJECT {
                true => answers(&response, r#"{"kids":[{"f":10},null,null]}"#, &refs(&errors)),
                false => answers(&response, r#"{"kids":null}"#, &refs(&errors[..1])),
            }
        }
    }
}

// ---- Several rules ----------------------------------------------------------------------

/// Those about the request come first, whichever were given first, and then those about the object.
/// Among each they are asked in the order in which they were given, and the first no is the one that is
/// told.
#[test]
fn rules_are_asked_in_order_until_one_says_no() {
    let object = |name: i64, asked: &Log| {
        let asked = asked.clone();
        of_node(move |node, context| {
            asked.push(name + node.id);
            let no = &context.get::<No>().unwrap().0;
            if no.contains(&(name + node.id)) { Err(format!("object {name}").into()) } else { Ok(()) }
        })
    };
    let request = |name: i64, asked: &Log| {
        let asked = asked.clone();
        of_request(move |context| {
            asked.push(name);
            if context.get::<No>().unwrap().0.contains(&name) { Err(format!("request {name}").into()) } else { Ok(()) }
        })
    };
    type Said = [Option<&'static str>; 2];
    // What is told no, what is asked, and what is said of the two kids.
    let cases: [(&[i64], &[i64], Said); 7] = [
        (&[], &[100, 200, 11, 21, 12, 22], [None, None]),
        (&[100], &[100], [Some("request 100"); 2]),
        (&[200], &[100, 200], [Some("request 200"); 2]),
        (&[100, 200, 11], &[100], [Some("request 100"); 2]),
        (&[11], &[100, 200, 11, 12, 22], [Some("object 10"), None]),
        (&[22], &[100, 200, 11, 21, 12, 22], [None, Some("object 20")]),
        (&[11, 21, 12], &[100, 200, 11, 12], [Some("object 10"); 2]),
    ];
    for way in WAYS {
        let asked = Log::default();
        let (ready, root) = kids_plan(|schema, kid| {
            let field = add(schema, kid, "f", Ty::INT, way, &Calls::default());
            field.rules([object(10, &asked), request(100, &asked)]).rules([request(200, &asked), object(20, &asked)]);
        });
        for (no_to, order, said) in cases {
            let before = asked.get().len();
            let response = ready.run_with(root, &node(9, &[1, 2]), Request::new(&no(no_to)));
            let errors: Vec<String> = said.iter().enumerate().filter_map(|(kid, said)| said.map(|said| format!(r#"Denied: {said} @ ["kids",{kid},"f"]"#))).collect();
            answers(&response, &kids_data(&[1, 2], &["f"], |_, id| said[id as usize - 1].is_none().then_some(id * 10)), &refs(&errors));
            assert_eq!(asked.get()[before..], *order, "{way:?}");
        }
    }
}

/// The value that the rule failed with is kept, and one no for the whole request is one value.
#[test]
fn a_no_keeps_what_the_rule_failed_with() {
    for way in WAYS {
        for kind in [ErrorKind::Failed, ErrorKind::Mistake, ErrorKind::Cut] {
            let (ready, root) = kids_plan(|schema, kid| {
                add(schema, kid, "f", Ty::INT, way, &Calls::default()).rules([of_request(move |_| Err(Failure::from(NotYours(7)).of_kind(kind)))]);
                add(schema, kid, "g", Ty::INT, way, &Calls::default()).rules([of_node(move |node, _| Err(Failure::from(NotYours(node.id)).of_kind(kind)))]);
            });
            let response = ready.run(root, &node(9, &[1, 2]));
            let errors = [denied(7, r#"["kids",0,"f"]"#), denied(1, r#"["kids",0,"g"]"#), denied(7, r#"["kids",1,"f"]"#), denied(2, r#"["kids",1,"g"]"#)];
            answers(&response, r#"{"kids":[{"f":null,"g":null},{"f":null,"g":null}]}"#, &refs(&errors));
            let sources: Vec<&NotYours> = response.errors.iter().map(|error| error.source().expect("it is kept")).collect();
            assert_eq!(sources, [&NotYours(7), &NotYours(1), &NotYours(7), &NotYours(2)]);
            assert!(std::ptr::eq(sources[0], sources[2]));
        }
    }
}

// ---- Fields that go together ------------------------------------------------------------

/// `{ own second third }`, all filled by the effect of `own`, which costs 3. `own` is under condition 0
/// and `third` under condition 1.
fn provides(calls: &Calls, own: Vec<RuleKernel>, third: Vec<RuleKernel>) -> (Ready, Pos) {
    let calls = calls.clone();
    kids_plan(|schema, kid| {
        let kernel = effect(move |frame, _| {
            calls.note(ids(frame));
            write_all(frame);
            write_all(&mut frame.provided(0));
            write_all(&mut frame.provided(1));
        });
        let by = schema.effect(kid, "own", Ty::INT, kernel).when(When::bit(0)).cost(COST).rules(own).id();
        schema.plan.provided(kid, "second", Ty::INT, by);
        schema.plan.provided(kid, "third", Ty::INT, by).when(When::bit(1)).rules(third);
    })
}

/// The requests that [`provides`] is run with: their conditions, and the keys that they have.
const WANTED: [(&[u32], &[&str]); 4] = [(&[0, 1], &["own", "second", "third"]), (&[0], &["own", "second"]), (&[1], &["second", "third"]), (&[], &["second"])];

fn under<'r>(context: &'r Context, conditions: &[u32]) -> Request<'r> {
    conditions.iter().fold(Request::new(context), |request, bit| request.condition(*bit))
}

/// What an effect provides stands behind the rules of the effect, also where its own field is not
/// wanted.
#[test]
fn what_an_effect_provides_is_told_no_with_it() {
    let (asked, calls) = (Log::default(), Calls::default());
    let (ready, root) = provides(&calls, vec![answers_with(Ok(()), 100, &asked), yours(&asked)], vec![]);
    let (closed, never) = provides(&calls, vec![answers_with(Err("closed"), 100, &asked), yours(&asked)], vec![]);
    let (tree, context) = (node(9, &[1, 2, 3]), no(&[1, 3]));
    for (conditions, keys) in WANTED {
        let before = asked.get().len();
        let response = ready.run_with(root, &tree, under(&context, conditions));
        let errors: Vec<String> = [(1, 0), (3, 2)].iter().flat_map(|(id, kid)| keys.iter().map(move |key| denied(*id, &format!(r#"["kids",{kid},"{key}"]"#)))).collect();
        answers(&response, &kids_data(&[1, 2, 3], keys, |_, id| (id == 2).then_some(20)), &refs(&errors));
        assert_eq!((calls.take(), response.spent), (vec![vec![2]], u64::from(COST)));
        // Once for each object, and not for each field.
        assert_eq!(asked.get()[before..], [100, 1, 2, 3]);

        let response = closed.run_with(never, &tree, under(&context, conditions));
        let errors: Vec<String> = (0..3).flat_map(|kid| keys.iter().map(move |key| format!(r#"Denied: closed @ ["kids",{kid},"{key}"]"#))).collect();
        answers(&response, &kids_data(&[1, 2, 3], keys, |_, _| None), &refs(&errors));
        assert_eq!((calls.take(), response.spent, asked.get()[before + 4..].to_vec()), (vec![], 0, vec![100]));
    }
}

/// One call answers all the fields, so a no at one of them is a no to the call, if the request wants that
/// one. If not, nobody asks.
#[test]
fn a_rule_of_a_provided_field_stands_before_all_of_the_effect() {
    for answer in [Ok(()), Err("closed")] {
        let (asked, calls) = (Log::default(), Calls::default());
        let (ready, root) = provides(&calls, vec![], vec![answers_with(answer, 100, &asked)]);
        for (conditions, keys) in WANTED {
            let (context, before) = (Context::new(), asked.get().len());
            let response = ready.run_with(root, &node(9, &[1, 2]), under(&context, conditions));
            let wanted = keys.contains(&"third");
            let closed = wanted && answer.is_err();
            let errors: Vec<String> = (0..2).filter(|_| closed).flat_map(|kid| keys.iter().map(move |key| format!(r#"Denied: closed @ ["kids",{kid},"{key}"]"#))).collect();
            answers(&response, &kids_data(&[1, 2], keys, |_, id| (!closed).then_some(id * 10)), &refs(&errors));
            assert_eq!((calls.take(), response.spent), if closed { (vec![], 0) } else { (vec![vec![1, 2]], u64::from(COST) * 2) });
            assert_eq!(asked.get().len() - before, usize::from(wanted));
        }
    }
}

/// `dependent` needs `needed`, which may be one that the client did not select, and is five more than
/// what that holds.
fn needs(way: Way, hidden: bool, calls: &[Calls; 2], dependent: Vec<RuleKernel>, needed: Vec<RuleKernel>) -> (Ready, Pos) {
    kids_plan(|schema, kid| {
        let called = calls[0].clone();
        let kernel = effect(move |frame, _| {
            called.note(ids(frame));
            for row in 0..frame.len() {
                let value = match frame.need(0, row) {
                    Needed::Value(value) => std::str::from_utf8(value.as_bytes()).unwrap().parse::<i64>().unwrap(),
                    _ => continue,
                };
                let _ = frame.at(row).leaf(|sink| sink.int(value + 5));
            }
        });
        let dependent = schema.effect(kid, "dependent", Ty::INT, kernel).cost(COST).rules(dependent).id();
        let needed = add(schema, kid, "needed", Ty::INT, way, &calls[1]).rules(needed);
        let needed = if hidden { needed.hidden() } else { needed }.id();
        schema.plan.needs(dependent, needed);
    })
}

const UNMET: &str = "Failed: `dependent` could not be resolved because `needed` failed";

/// What is told no holds nothing for the effect that needs it. The client is told why where it selected
/// the field.
#[test]
fn an_effect_fails_that_needs_a_field_that_is_told_no() {
    for way in EFFECTS {
        for hidden in [false, true] {
            let keys = if hidden { &["dependent"][..] } else { &["dependent", "needed"] };
            let errors = |nos: &[i64], no: &str| -> Vec<String> {
                let of = |id: &i64| [(UNMET, "dependent"), (no, "needed")].map(|(said, key)| (key, format!(r#"{said} @ ["kids",{},"{key}"]"#, id - 1)));
                nos.iter().flat_map(of).filter(|(key, _)| keys.contains(key)).map(|(_, error)| error).collect()
            };
            let value = |key: &str, id: i64| id * 10 + if key == "dependent" { 5 } else { 0 };
            let calls = [(); 2].map(|()| Calls::default());

            let (ready, root) = needs(way, hidden, &calls, vec![], vec![of_node(|node, _| if node.id == 2 { Err("not this".into()) } else { Ok(()) })]);
            let response = ready.run(root, &node(9, &[1, 2, 3]));
            answers(&response, &kids_data(&[1, 2, 3], keys, |key, id| (id != 2).then(|| value(key, id))), &refs(&errors(&[2], "Denied: not this")));
            // An effect is paid for where its need failed, and not where it is told no.
            assert_eq!((calls[0].take(), calls[1].take(), response.spent), (vec![vec![1, 2, 3]], vec![vec![1, 3]], u64::from(COST) * 5));

            let (ready, root) = needs(way, hidden, &calls, vec![], vec![answers_with(Err("closed"), 1, &Log::default())]);
            let response = ready.run(root, &node(9, &[1, 2, 3]));
            answers(&response, &kids_data(&[1, 2, 3], keys, |_, _| None), &refs(&errors(&[1, 2, 3], "Denied: closed")));
            assert_eq!((calls[0].take(), calls[1].take(), response.spent), (vec![vec![1, 2, 3]], vec![], u64::from(COST) * 3));
        }
    }
}

/// An effect with a rule of its own reads what its rows need, and those rows alone. Of an object that is
/// told no nothing is said of its need.
#[test]
fn an_effect_that_is_told_no_for_some_reads_what_the_others_need() {
    for way in EFFECTS {
        let (asked, calls) = (Log::default(), [(); 2].map(|()| Calls::default()));
        let needed = of_node(|node, _| if node.id <= 2 { Err("not this".into()) } else { Ok(()) });
        let (ready, root) = needs(way, false, &calls, vec![yours(&asked)], vec![needed]);
        let response = ready.run_with(root, &node(9, &[1, 2, 3, 4]), Request::new(&no(&[1, 3])));
        let errors = [
            denied(1, r#"["kids",0,"dependent"]"#),
            r#"Denied: not this @ ["kids",0,"needed"]"#.to_owned(),
            format!(r#"{UNMET} @ ["kids",1,"dependent"]"#),
            r#"Denied: not this @ ["kids",1,"needed"]"#.to_owned(),
            denied(3, r#"["kids",2,"dependent"]"#),
        ];
        let data = r#"{"kids":[{"dependent":null,"needed":null},{"dependent":null,"needed":null},{"dependent":null,"needed":30},{"dependent":45,"needed":40}]}"#;
        answers(&response, data, &refs(&errors));
        assert_eq!((calls[0].take(), calls[1].take(), response.spent), (vec![vec![2, 4]], vec![vec![3, 4]], u64::from(COST) * 4));
    }
}

/// A field that nothing needs and nobody selected asks nobody.
#[test]
fn a_hidden_field_that_does_not_run_asks_nothing() {
    let asked = Log::default();
    for way in EFFECTS {
        let (ready, root) = kids_plan(|schema, kid| {
            add(schema, kid, "unasked", Ty::INT, way, &Calls::default()).rules([answers_with(Err("closed"), 1, &asked), yours(&asked)]).hidden();
            add(schema, kid, "f", Ty::INT, way, &Calls::default());
        });
        answers(&ready.run_with(root, &node(9, &[1]), Request::new(&no(&[1]))), r#"{"kids":[{"f":10}]}"#, &[]);
    }
    assert_eq!(asked.get(), [0i64; 0]);
}

// ---- Conditions -------------------------------------------------------------------------

/// A field that a request leaves out asks nothing.
#[test]
fn a_field_that_is_not_included_asks_nothing() {
    for way in WAYS {
        let (asked, calls) = (Log::default(), Calls::default());
        let (ready, root) = kids_plan(|schema, kid| {
            add(schema, kid, "f", Ty::INT, way, &calls).rules([answers_with(Ok(()), 100, &asked), yours(&asked)]).when(When::bit(0));
            add(schema, kid, "open", Ty::INT, Way::Written, &Calls::default());
        });
        let context = no(&[1]);
        answers(&ready.run_with(root, &node(9, &[1, 2]), Request::new(&context)), r#"{"kids":[{"open":10},{"open":20}]}"#, &[]);
        assert_eq!((asked.get(), calls.take()), (vec![], vec![]), "{way:?}");
        let response = ready.run_with(root, &node(9, &[1, 2]), Request::new(&context).condition(0));
        answers(&response, r#"{"kids":[{"f":null,"open":10},{"f":20,"open":20}]}"#, &[&denied(1, r#"["kids",0,"f"]"#)]);
        assert_eq!((asked.get(), calls.take()), (vec![100, 1, 2], vec![vec![2]]), "{way:?}");
    }
}

/// Selected in two places the field is one, and is asked about once, wherever it then stands.
#[test]
fn a_field_that_is_selected_twice_is_asked_about_once() {
    for way in WAYS {
        let asked = Log::default();
        let (ready, root) = kids_plan(|schema, kid| {
            let field = add(schema, kid, "f", Ty::INT, way, &Calls::default()).rules([answers_with(Ok(()), 100, &asked), yours(&asked)]).when(When::bit(0)).id();
            add(schema, kid, "open", Ty::INT, Way::Written, &Calls::default());
            schema.plan.also(field, When::bit(1));
        });
        let (context, first, last) = (no(&[1]), r#"{"kids":[{"f":null,"open":10},{"f":20,"open":20}]}"#, r#"{"kids":[{"open":10,"f":null},{"open":20,"f":20}]}"#);
        for (conditions, data) in [(&[0][..], first), (&[1], last), (&[0, 1], first)] {
            let before = asked.get().len();
            let response = ready.run_with(root, &node(9, &[1, 2]), under(&context, conditions));
            answers(&response, data, &[&denied(1, r#"["kids",0,"f"]"#)]);
            assert_eq!(asked.get()[before..], [100, 1, 2], "{way:?}");
        }
    }
}

// ---- Requests that end early ------------------------------------------------------------

const SPENT: &str = "the request had not enough points left";

fn cut(key: &str, why: &str, path: &str) -> String {
    format!("Cut: field `{key}` was not resolved: {why} @ {path}")
}

/// With a point too few for those that are told yes, they are fields that the request did not get to. The
/// others were decided before.
#[test]
fn without_the_points_for_the_others_those_are_cut() {
    for way in EFFECTS {
        let (asked, calls) = (Log::default(), Calls::default());
        let (ready, root) = kids_plan(|schema, kid| _ = add(schema, kid, "f", Ty::INT, way, &calls).rules([yours(&asked)]));
        let context = no(&[2, 3]);
        let request = Request::new(&context).budget(Budget { points: u64::from(COST) * 2 - 1, ..Budget::UNLIMITED });
        let response = ready.run_with(root, &node(9, &[1, 2, 3, 4]), request);
        assert_eq!(said(&response), r#"{"kids":[{"f":null},{"f":null},{"f":null},{"f":null}]}"#);
        let errors = [cut("f", SPENT, r#"["kids",0,"f"]"#), denied(2, r#"["kids",1,"f"]"#), denied(3, r#"["kids",2,"f"]"#), cut("f", SPENT, r#"["kids",3,"f"]"#)];
        assert_eq!(listed(&response), errors);
        assert_eq!((response.cut, response.spent, calls.take(), asked.get()), (Some(Cut::Points), 0, vec![], vec![1, 2, 3, 4]));
    }
}

/// Once the points have run out no effect starts, and nobody is asked for one: what was not decided is
/// told as that. A pure field is computed all the same, and its rules are asked.
#[test]
fn what_is_not_decided_when_the_points_run_out_is_cut() {
    for stored in [false, true] {
        let asked = [(); 2].map(|()| Log::default());
        let mut schema = Schema::new();
        let [root, kid, below] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
        add(&mut schema, kid, "dear", Ty::INT, Way::AtOnce, &Calls::default()).cost(1_000);
        add(&mut schema, kid, "f", Ty::INT, Way::AtOnce, &Calls::default()).rules([answers_with(Ok(()), 100, &asked[0]), yours(&asked[0])]);
        schema.pure(kid, "self", Ty::OBJECT, object(|node: &Node| node)).child(below).rules([answers_with(Ok(()), 100, &asked[1]), yours(&asked[1])]);
        add(&mut schema, below, "id", Ty::INT, if stored { Way::AtOnce } else { Way::Written }, &Calls::default());
        let context = no(&[1]);
        let response = schema.build().run_with(root, &node(9, &[1, 2]), Request::new(&context).budget(Budget { points: 999, ..Budget::UNLIMITED }));
        let id = if stored { "null" } else { "20" };
        assert_eq!(said(&response), format!(r#"{{"kids":[{{"dear":null,"f":null,"self":null}},{{"dear":null,"f":null,"self":{{"id":{id}}}}}]}}"#));
        let of = |kid: usize| ["dear", "f"].map(|key| cut(key, SPENT, &format!(r#"["kids",{kid},"{key}"]"#)));
        let mut errors = of(0).to_vec();
        errors.push(denied(1, r#"["kids",0,"self"]"#));
        errors.extend(of(1));
        errors.extend(stored.then(|| cut("id", SPENT, r#"["kids",1,"self","id"]"#)));
        assert_eq!(listed(&response), errors);
        assert_eq!((response.cut, response.spent), (Some(Cut::Points), 0));
        assert_eq!(asked.map(|asked| asked.get()), [vec![], vec![100, 1, 2]]);
    }
}

/// The same for a request that is stopped before anything of it ran.
#[test]
fn what_is_not_decided_when_the_request_is_stopped_is_cut() {
    for way in EFFECTS {
        let (asked, stop, calls) = (Log::default(), Stop::new(), Calls::default());
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        for (key, way) in [("slow", way), ("fast", Way::Written)] {
            add(&mut schema, root, key, Ty::INT, way, &calls).rules([answers_with(Ok(()), 100, &asked), yours(&asked)]);
        }
        let ready = schema.build();
        stop.now();
        let context = no(&[1]);
        let response = ready.run_with(root, &node(1, &[]), Request::new(&context).stop(&stop));
        assert_eq!(said(&response), r#"{"slow":null,"fast":null}"#);
        assert_eq!(listed(&response), [cut("slow", "the request was stopped", r#"["slow"]"#), denied(1, r#"["fast"]"#)]);
        assert_eq!((response.cut, asked.get(), calls.take()), (Some(Cut::Stop), vec![100, 1], vec![]));

        // In a serial run nothing at all runs after it.
        let response = block_on(ready.execute_serial(root, &node(1, &[]), Request::new(&context).stop(&stop)));
        assert_eq!(listed(&response), ["slow", "fast"].map(|key| cut(key, "the request was stopped", &format!(r#"["{key}"]"#))));
        assert_eq!((response.cut, asked.get(), calls.take()), (Some(Cut::Stop), vec![100, 1], vec![]));
    }
}

// ---- Many frames ------------------------------------------------------------------------

/// Each field has a frame of its own of the rows that it is told yes for, so there are more rows in
/// frames than there are rows. The frames that open after that have theirs in the right places.
#[test]
fn many_fields_are_told_no_for_different_rows() {
    const FIELDS: i64 = 12;
    let kids: Vec<i64> = (0..5).collect();
    let calls = Calls::default();
    let mut schema = Schema::new();
    let [root, kid, below] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
    // Field number `n` is told no for every fifth row from `n` on.
    let rule = |n: i64| of_node(move |node, _| if node.id % 5 == n % 5 { Err(NotYours(node.id).into()) } else { Ok(()) });
    for n in 0..FIELDS {
        add(&mut schema, kid, &format!("f{n}"), Ty::INT, EFFECTS[n as usize % 4], &calls).rules([rule(n)]);
    }
    // Objects that arrive below, after all those.
    let itself = effect(|frame, _| {
        for row in 0..frame.len() {
            let node: &Node = frame.row(row).get();
            let _ = frame.at(row).one(node);
        }
    });
    schema.effect(kid, "self", Ty::OBJECT, itself).child(below).rules([rule(4)]);
    for n in 0..FIELDS {
        add(&mut schema, below, &format!("f{n}"), Ty::INT, EFFECTS[n as usize % 4], &calls).rules([rule(n)]);
    }
    let (ready, frames) = (schema.build(), Frames::default());
    let response = ready.run_with(root, &node(9, &kids), Request::default().observer(&frames));

    let value = |n: i64, id: i64| if id % 5 == n % 5 { "null".to_owned() } else { (id * 10).to_string() };
    let fields = |id: i64| (0..FIELDS).map(|n| format!(r#""f{n}":{}"#, value(n, id))).collect::<Vec<_>>().join(",");
    let itself = |id: i64| if id == 4 { "null".to_owned() } else { format!("{{{}}}", fields(id)) };
    let object = |id: &i64| format!(r#"{{{},"self":{}}}"#, fields(*id), itself(*id));
    let mut errors = Vec::new();
    for id in &kids {
        let of = |path: &str| -> Vec<String> { (0..FIELDS).filter(|n| id % 5 == n % 5).map(|n| denied(*id, &format!(r#"["kids",{id},{path}"f{n}"]"#))).collect() };
        errors.extend(of(""));
        errors.extend(if *id == 4 { vec![denied(4, r#"["kids",4,"self"]"#)] } else { of(r#""self","#) });
    }
    answers(&response, &format!(r#"{{"kids":[{}]}}"#, kids.iter().map(object).collect::<Vec<_>>().join(",")), &refs(&errors));
    assert_eq!((frames.at(kid), frames.at(below)), (vec![5], vec![4]));
    // Every kernel had its rows in order, and none that it was told no for.
    let calls = calls.take();
    assert_eq!(calls.len() as i64, 2 * FIELDS);
    for n in 0..FIELDS {
        let rows = |from: &[i64]| from.iter().copied().filter(|id| id % 5 != n % 5).collect::<Vec<_>>();
        assert!(calls[..FIELDS as usize].contains(&rows(&kids)) && calls[FIELDS as usize..].contains(&rows(&kids[..4])), "{calls:?}");
    }
}

/// A frame of some rows is as good as any: a batcher finds its rows again, and results are shared from
/// one row of it to another.
#[test]
fn a_frame_of_some_rows_shares_results_among_them() {
    let (asked, below_asked, mut schema) = (Log::default(), Log::default(), Schema::new());
    let [root, kid, below] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
    let first_for_all = effect(|frame, _| {
        frame.once(yield_times(1), |frame, ()| {
            let node: &Node = frame.row(0).get();
            let _ = frame.at(0).one(node);
            let result = frame.result(0).unwrap();
            (1..frame.len()).for_each(|row| frame.share(row, result));
        });
    });
    schema.effect(kid, "first", Ty::OBJECT, first_for_all).child(below).rules([yours(&asked)]);
    add(&mut schema, below, "id", Ty::INT, Way::Batched, &Calls::default());
    let closed = below_asked.clone();
    schema.plan.rules(
        below,
        [of_node(move |node, _| {
            closed.push(node.id);
            if node.id == 2 { Err("not two".into()) } else { Ok(()) }
        })],
    );
    let ready = schema.build();
    let run = |no_to: &[i64]| ready.run_with(root, &node(9, &[1, 2, 3, 4]), Request::new(&no(no_to)));
    // The first row that is told yes is the third.
    let errors = [denied(1, r#"["kids",0,"first"]"#), denied(2, r#"["kids",1,"first"]"#)];
    answers(&run(&[1, 2]), r#"{"kids":[{"first":null},{"first":null},{"first":{"id":30}},{"first":{"id":30}}]}"#, &refs(&errors));
    // And here it is one that may not be seen below, so that all the others share that no.
    let errors = [denied(1, r#"["kids",0,"first"]"#), r#"Denied: not two @ ["kids",1,"first"]"#.into(), r#"Denied: not two @ ["kids",2,"first"]"#.into(), denied(4, r#"["kids",3,"first"]"#)];
    answers(&run(&[1, 4]), r#"{"kids":[{"first":null},{"first":null},{"first":null},{"first":null}]}"#, &refs(&errors));
    assert_eq!((asked.get(), below_asked.get()), (vec![1, 2, 3, 4, 1, 2, 3, 4], vec![3, 2]));
}
