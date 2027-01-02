//! Rules about objects, asked where an object arrives: each way to a position, what is in the place
//! of an object that is told no, and what does not run for it. What is refused when a plan is built
//! is here too. Rules before a field are in `field_rules.rs`.

mod common;
mod rules_kit;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use common::*;
use manifold_engine::*;
use rules_kit::*;

// ---- Plans ------------------------------------------------------------------------------

/// What is selected of an object: `name`, which is pure, and with `slow` also that, an effect, so that the
/// store has the object and all that leads to it. Each logs the object's number, and `slow` its
/// negative.
fn select(schema: &mut Schema, at: Pos, slow: bool, ran: &Log) {
    let log = ran.clone();
    let name = leaf(move |node: &Node, sink| {
        log.push(node.id);
        sink.str(&format!("secret {}", node.id))
    });
    schema.pure(at, "name", Ty::STRING, name);
    if slow {
        let log = ran.clone();
        let slow = effect_leaf(move |node: &Node, sink| {
            log.push(-node.id);
            sink.int(node.id)
        });
        schema.effect(at, "slow", Ty::INT, slow);
    }
}

/// What the response has for object `id`, if the request may read it.
fn shown(id: i64, slow: bool, no: &[i64]) -> String {
    match (no.contains(&id), slow) {
        (true, _) => "null".to_owned(),
        (false, true) => format!(r#"{{"name":"secret {id}","slow":{id}}}"#),
        (false, false) => format!(r#"{{"name":"secret {id}"}}"#),
    }
}

fn list_of(items: impl IntoIterator<Item = String>) -> String {
    format!("[{}]", items.into_iter().collect::<Vec<_>>().join(","))
}

/// `{ to { <selected> } }`, with a rule before the objects of `to`.
struct Guarded {
    ready: Ready,
    root: Pos,
    below: Pos,
    /// Whether `slow` is selected.
    slow: bool,
    /// Whether the objects are stored, and not written where they are.
    stored: bool,
    asked: Log,
    ran: Log,
}

impl Guarded {
    /// `add` adds the field.
    fn new(slow: bool, add: impl for<'b> FnOnce(&'b mut Schema, Pos) -> FieldRef<'b>) -> Self {
        let (asked, ran, mut schema) = (Log::default(), Log::default(), Schema::new());
        let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
        add(&mut schema, root).child(below);
        select(&mut schema, below, slow, &ran);
        schema.plan.rules(below, [yours(&asked)]);
        Guarded { ready: schema.build(), root, below, slow, stored: slow, asked, ran }
    }

    /// The same for a field that is an effect, whose objects are stored whatever is selected of them.
    fn effect(slow: bool, ty: Ty, kernel: impl EffectKernel + 'static) -> Self {
        Guarded { stored: true, ..Guarded::new(slow, |schema, root| schema.effect(root, "to", ty, kernel)) }
    }

    /// The same for a field that is pure.
    fn pure(slow: bool, ty: Ty, kernel: impl PureKernel + 'static) -> Self {
        Guarded::new(slow, |schema, root| schema.pure(root, "to", ty, kernel))
    }

    /// Runs the plan for a request that may not read `no`. The rule is asked about `asked`, in this
    /// order. The objects that it says no to are errors at the paths of `errors`, in this order, and
    /// nothing else of them is anywhere: nothing ran below them, and the request had room enough for
    /// the others.
    #[track_caller]
    fn holds(&self, tree: &Node, no_to: &[i64], data: &str, errors: &[(i64, String)], asked: &[i64]) {
        let (context, frames) = (no(no_to), Frames::default());
        let errors: Vec<String> = errors.iter().map(|(id, path)| denied(*id, path)).collect();
        let errors: Vec<&str> = errors.iter().map(String::as_str).collect();
        let before = (self.asked.get().len(), self.ran.get().len());
        let response = self.ready.run_with(self.root, tree, Request::new(&context).observer(&frames));
        answers(&response, data, &errors);
        assert!(response.errors.iter().all(|error| matches!(error.source::<NotYours>(), Some(NotYours(id)) if no_to.contains(id))));
        assert_eq!(self.asked.get()[before.0..], *asked);
        for id in no_to {
            assert!(!data.contains(&format!("secret {id}")), "{data}");
            assert!(!self.ran.get()[before.1..].iter().any(|ran| ran.abs() == *id), "something ran below {id}");
        }

        let arrived = asked.iter().filter(|id| !no_to.contains(id)).count();
        let sizes = if self.stored && arrived > 0 { vec![arrived] } else { vec![] };
        assert_eq!(frames.at(self.below), sizes);
        let room = |objects| self.ready.run_with(self.root, tree, Request::new(&context).budget(Budget { objects, ..Budget::UNLIMITED }));
        answers(&room(if self.stored { arrived } else { 0 }), data, &errors);
        if self.stored && arrived > 0 {
            assert_eq!(room(arrived - 1).cut, Some(Cut::Objects));
        }
    }

    /// `to` is the first kid of the root.
    #[track_caller]
    fn holds_for_one(&self) {
        let tree = node(9, &[1]);
        self.holds(&tree, &[], &format!(r#"{{"to":{}}}"#, shown(1, self.slow, &[])), &[], &[1]);
        self.holds(&tree, &[1], r#"{"to":null}"#, &[(1, r#"["to"]"#.to_owned())], &[1]);
    }

    /// `to` is a list of the kids of the root.
    #[track_caller]
    fn holds_for_all(&self) {
        let tree = node(9, &[1, 2, 3, 4]);
        for no in [&[][..], &[1], &[4], &[2, 3], &[2, 4], &[1, 2, 3], &[1, 2, 3, 4]] {
            let data = format!(r#"{{"to":{}}}"#, list_of((1..=4).map(|id| shown(id, self.slow, no))));
            let errors: Vec<(i64, String)> = no.iter().map(|id| (*id, format!(r#"["to",{}]"#, id - 1))).collect();
            self.holds(&tree, no, &data, &errors, &[1, 2, 3, 4]);
        }
        self.holds(&node(9, &[]), &[1], r#"{"to":[]}"#, &[], &[]);
    }
}

/// A list of `objects` that is given whole.
fn whole<'a>(out: Yield<'_, 'a>, objects: &'a [Node]) -> Flow {
    out.list(|items| items.extend(objects))
}

/// An effect that reports with `report`, a function of where the result of a row goes and of its
/// object: at once, after it has waited, or when the request has nothing else to run.
fn effects(report: for<'y, 'a> fn(Yield<'y, 'a>, &'a Node) -> Flow) -> [Box<dyn EffectKernel>; 3] {
    fn all_rows<'s>(frame: &mut Frame<'_, 's>, report: for<'y, 'a> fn(Yield<'y, 'a>, &'a Node) -> Flow) {
        for row in 0..frame.len() {
            let node = frame.row(row).get();
            let _ = report(frame.at(row), node);
        }
    }
    type Waiting = (Target, for<'y, 'a> fn(Yield<'y, 'a>, &'a Node) -> Flow);
    #[derive(Default)]
    struct Queue(Mutex<Vec<Waiting>>);
    impl Batcher for Queue {
        fn waiting(&self) -> usize {
            self.0.lock().unwrap().len()
        }

        fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
            let waiting = std::mem::take(&mut *self.0.lock().unwrap());
            waiting.iter().for_each(|(target, report)| all_rows(&mut scope.frame(*target), *report));
            !waiting.is_empty()
        }
    }
    [
        Box::new(effect(move |frame, _| all_rows(frame, report))),
        Box::new(effect(move |frame, _| frame.once(yield_times(2), move |frame, ()| all_rows(frame, report)))),
        Box::new(effect(move |frame, cx| cx.batcher(Queue::default).0.lock().unwrap().push((frame.target(), report)))),
    ]
}

/// A kernel in a box.
struct Boxed(Box<dyn EffectKernel>);

impl EffectKernel for Boxed {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        self.0.start(frame, cx);
    }
}

// ---- The ways to a position -------------------------------------------------------------

#[test]
fn one_object_that_is_written_in_place() {
    Guarded::pure(false, Ty::OBJECT, object(|node: &Node| &node.kids[0])).holds_for_one();
}

#[test]
fn one_object_that_is_stored() {
    Guarded::pure(true, Ty::OBJECT, object(|node: &Node| &node.kids[0])).holds_for_one();
}

#[test]
fn one_object_from_an_effect() {
    for slow in [false, true] {
        for kernel in effects(|out, node| out.one(&node.kids[0])) {
            Guarded::effect(slow, Ty::OBJECT, Boxed(kernel)).holds_for_one();
        }
    }
}

#[test]
fn a_list_that_is_given_whole_and_written() {
    Guarded::pure(false, Ty::OBJECT.list(), pure_fn(|node: &Node, _, out| whole(out, &node.kids))).holds_for_all();
}

#[test]
fn a_list_that_is_given_whole_and_stored() {
    Guarded::pure(true, Ty::OBJECT.list(), pure_fn(|node: &Node, _, out| whole(out, &node.kids))).holds_for_all();
}

#[test]
fn a_list_that_is_given_item_by_item_and_written() {
    Guarded::pure(false, Ty::OBJECT.list(), list(|node: &Node| &node.kids)).holds_for_all();
}

#[test]
fn a_list_that_is_given_item_by_item_and_stored() {
    Guarded::pure(true, Ty::OBJECT.list(), list(|node: &Node| &node.kids)).holds_for_all();
}

#[test]
fn a_list_from_an_effect() {
    for slow in [false, true] {
        for kernel in effects(|out, node| whole(out, &node.kids)).into_iter().chain(effects(|out, node| all(out, &node.kids))) {
            Guarded::effect(slow, Ty::OBJECT.list(), Boxed(kernel)).holds_for_all();
        }
    }
}

/// `to` has a list for each kid of the root, of that one's kids.
#[test]
fn objects_in_lists_of_lists() {
    let mut tree = node(9, &[7, 8, 7]);
    tree.kids[0].kids = vec![node(1, &[]), node(2, &[])];
    tree.kids[2].kids = vec![node(3, &[])];
    for stored in [false, true] {
        for at_once in [false, true] {
            let kernel = pure_fn(move |root: &Node, _, out| {
                out.list(|lists| {
                    root.kids.iter().try_for_each(|kid| match at_once {
                        true => whole(lists.item(), &kid.kids),
                        false => all(lists.item(), &kid.kids),
                    })
                })
            });
            let guarded = Guarded::pure(stored, Ty::OBJECT.list().list(), kernel);
            for no in [&[][..], &[1], &[2, 3], &[1, 2, 3]] {
                let [one, two, three] = [1, 2, 3].map(|id| shown(id, stored, no));
                let paths = [r#"["to",0,0]"#, r#"["to",0,1]"#, r#"["to",2,0]"#];
                let errors: Vec<(i64, String)> = no.iter().map(|id| (*id, paths[*id as usize - 1].to_owned())).collect();
                guarded.holds(&tree, no, &format!(r#"{{"to":[[{one},{two}],[],[{three}]]}}"#), &errors, &[1, 2, 3]);
            }
        }
    }
}

/// The objects of the second type of an abstract field.
struct Tag(i64);

const NODE: ObjectId = ObjectId(100);
const TAG: ObjectId = ObjectId(101);

/// `{ kids { it { ... on Node { name slow } ... on Tag { tag } } } }`. `it` is a tag for a kid with an
/// even number and the kid itself for another. A rule stands before the nodes, and none before the tags.
fn abstract_plan(stored: bool, asked: &Log, ran: &Log, named: bool) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let (root, kid) = (schema.position::<Node>(), schema.position::<Node>());
    let nodes = schema.plan.position(NODE, RowType::of::<Node>());
    let tags = schema.plan.position(TAG, RowType::of::<Tag>());
    schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
    let it = pure_fn(move |node: &Node, _, out| {
        let of = |object: ObjectId| move |it: Object<'static>| if named { it.of(object) } else { it };
        static TAGGED: Tag = Tag(50);
        match node.id % 2 {
            0 => out.one(of(TAG)(Object::from(&TAGGED))),
            _ if named => out.one(Object::from(node).of(NODE)),
            _ => out.one(node),
        }
    });
    schema.pure(kid, "it", Ty::OBJECT, it).child(nodes).child(tags);
    select(&mut schema, nodes, stored, ran);
    schema.pure(tags, "tag", Ty::INT, leaf(|tag: &Tag, sink| sink.int(tag.0)));
    schema.plan.rules(nodes, [yours(asked)]);
    (schema.build(), root)
}

/// Runs [`abstract_plan`] and checks that the rule was asked about the nodes, and about them alone.
fn abstract_field_holds(named: bool) {
    for stored in [false, true] {
        let (asked, ran) = (Log::default(), Log::default());
        let (ready, root) = abstract_plan(stored, &asked, &ran, named);
        let context = no(&[3, 2]);
        let request = |objects| Request::new(&context).budget(Budget { objects, ..Budget::UNLIMITED });
        // Three kids, a tag and a node.
        for objects in [usize::MAX, if stored { 3 + 2 } else { 0 }] {
            let response = ready.run_with(root, &node(9, &[1, 2, 3]), request(objects));
            let data = format!(r#"{{"kids":[{{"it":{}}},{{"it":{{"tag":50}}}},{{"it":null}}]}}"#, shown(1, stored, &[]));
            answers(&response, &data, &[&denied(3, r#"["kids",2,"it"]"#)]);
        }
        assert_eq!(asked.get(), [1, 3, 1, 3]);
        assert!(!ran.get().iter().any(|id| id.abs() == 3));
    }
}

#[test]
fn an_object_of_an_abstract_field_that_names_its_type() {
    abstract_field_holds(true);
}

/// Its Rust type says which it is.
#[test]
fn an_object_of_an_abstract_field_that_names_no_type() {
    abstract_field_holds(false);
}

/// `{ kids { owner { name slow } } }`: the kids of the root, whose first kids are their owners. `own`
/// gives every kid of a frame its owner.
fn owned_plan(asked: &Log, ran: &Log, own: impl EffectKernel + 'static) -> (Ready, Pos, Pos) {
    let mut schema = Schema::new();
    let [root, kid, owner] = [(); 3].map(|()| schema.position::<Node>());
    schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
    schema.effect(kid, "owner", Ty::OBJECT, own).child(owner);
    select(&mut schema, owner, true, ran);
    schema.plan.rules(owner, [yours(asked)]);
    (schema.build(), root, owner)
}

/// A root with a kid for each of `owners`.
fn owned(owners: &[i64]) -> Node {
    Node { id: 9, kids: owners.iter().map(|owner| node(8, &[*owner])).collect() }
}

/// One that may not be read is no row. Handed over as itself it is told so, for each row.
#[test]
fn an_object_that_is_filed_for_several_rows() {
    let (asked, ran) = (Log::default(), Log::default());
    let own = effect(|frame, _| {
        let mut filed: Vec<(i64, Option<RowId>)> = Vec::new();
        for row in 0..frame.len() {
            let owner = &frame.row(row).get::<Node>().kids[0];
            let known = filed.iter().find(|(id, _)| *id == owner.id).map(|(_, known)| *known);
            let known = known.unwrap_or_else(|| {
                let known = frame.file(owner);
                filed.push((owner.id, known));
                known
            });
            let _ = match known {
                Some(filed) => frame.at(row).one(filed),
                None => frame.at(row).one(owner),
            };
        }
    });
    let (ready, root, owner) = owned_plan(&asked, &ran, own);
    let (tree, context, frames) = (owned(&[5, 6, 5, 6]), no(&[6]), Frames::default());
    let five = shown(5, true, &[]);
    let data = format!(r#"{{"kids":[{{"owner":{five}}},{{"owner":null}},{{"owner":{five}}},{{"owner":null}}]}}"#);
    let errors = [denied(6, r#"["kids",1,"owner"]"#), denied(6, r#"["kids",3,"owner"]"#)];
    answers(&ready.run_with(root, &tree, Request::new(&context).observer(&frames)), &data, &errors.each_ref().map(String::as_str));
    assert_eq!((frames.at(owner), ran.get()), (vec![1], vec![-5, 5, 5]));
    // When it is filed, and then for each row that is given it.
    assert_eq!(asked.get(), [5, 6, 6, 6]);
    // Four kids and the one owner.
    let request = Request::new(&context).budget(Budget { objects: 5, ..Budget::UNLIMITED });
    answers(&ready.run_with(root, &tree, request), &data, &errors.each_ref().map(String::as_str));
}

/// The first row is given the object, and the others what the first has: an object, or the error.
#[test]
fn a_result_that_several_rows_share() {
    for list in [false, true] {
        let (asked, ran) = (Log::default(), Log::default());
        let own = effect(move |frame, _| {
            let owner = &frame.row(0).get::<Node>().kids[0];
            let _ = if list { whole(frame.at(0), std::slice::from_ref(owner)) } else { frame.at(0).one(owner) };
            let result = frame.result(0).expect("it was reported");
            (1..frame.len()).for_each(|row| frame.share(row, result));
        });
        let mut schema = Schema::new();
        let [root, kid, owner] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), common::list(|node: &Node| &node.kids)).child(kid);
        schema.effect(kid, "owner", if list { Ty::OBJECT.list() } else { Ty::OBJECT }, own).child(owner);
        select(&mut schema, owner, true, &ran);
        schema.plan.rules(owner, [yours(&asked)]);
        let (ready, tree) = (schema.build(), owned(&[5, 5, 5]));
        for no_to in [&[][..], &[5]] {
            let (context, before) = (no(no_to), asked.get().len());
            let item = shown(5, true, no_to);
            let item = if list { format!("[{item}]") } else { item };
            let data = format!(r#"{{"kids":{}}}"#, list_of([0; 3].map(|_| format!(r#"{{"owner":{item}}}"#))));
            let step = if list { ",0" } else { "" };
            let errors: Vec<String> = no_to.iter().flat_map(|id| (0..3).map(move |kid| denied(*id, &format!(r#"["kids",{kid},"owner"{step}]"#)))).collect();
            // Three kids, and the owner if the request may read it.
            let request = Request::new(&context).budget(Budget { objects: 4 - no_to.len(), ..Budget::UNLIMITED });
            answers(&ready.run_with(root, &tree, request), &data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
            assert_eq!(asked.get()[before..], [5]);
        }
        assert_eq!(ran.get(), [-5, 5, 5, 5]);
    }
}

#[test]
fn an_object_that_is_kept_by_value() {
    for stored in [false, true] {
        Guarded::pure(stored, Ty::OBJECT, pure_fn(|root: &Node, _, out| common::owned(out, node(root.kids[0].id, &[])))).holds_for_one();
        let kernel = pure_fn(|root: &Node, _, out| all_owned(out, root.kids.iter().map(|kid| node(kid.id, &[])).collect()));
        Guarded::pure(stored, Ty::OBJECT.list(), kernel).holds_for_all();
    }
    let keeps = effect(|frame, _| {
        let id = frame.row(0).get::<Node>().kids[0].id;
        let kept = frame.scope().keep(node(id, &[]));
        let _ = frame.at(0).one(kept);
    });
    Guarded::effect(true, Ty::OBJECT, keeps).holds_for_one();
}

// ---- The object that an operation starts at ---------------------------------------------

/// A plan of one position with a rule: `name`, and if it is `stored` also `slow` and `paid`, effects.
fn root_plan(stored: bool, asked: &Log, ran: &Log) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    select(&mut schema, root, stored, ran);
    if stored {
        schema.effect(root, "paid", Ty::INT, effect_leaf(|node: &Node, sink| sink.int(node.id))).cost(7);
    }
    schema.plan.rules(root, [yours(asked)]);
    (schema.build(), root)
}

/// Checks a run from the root, which `execute` starts: there are no data, one error that is at no
/// field, and nothing ran.
fn root_holds(stored: bool, execute: impl Fn(&Ready, Pos, &Node, Request<'_>) -> Response) {
    let (asked, ran) = (Log::default(), Log::default());
    let (ready, root) = root_plan(stored, &asked, &ran);
    let (tree, context) = (node(1, &[]), no(&[1]));
    let response = execute(&ready, root, &tree, Request::new(&context));
    answers(&response, "null", &[&denied(1, "[]")]);
    assert_eq!((response.spent, response.errors[0].place), (0, None));
    assert_eq!(response.errors[0].source::<NotYours>(), Some(&NotYours(1)));
    assert_eq!((asked.get(), ran.get()), (vec![1], vec![]));
    // Where no error is listed it is counted.
    let response = execute(&ready, root, &tree, Request::new(&context).budget(Budget { errors: 0, ..Budget::UNLIMITED }));
    assert_eq!((said(&response).as_str(), response.errors.len(), response.unlisted), ("null", 0, 1));

    let response = execute(&ready, root, &tree, Request::new(&no(&[2])));
    let data = if stored { r#"{"name":"secret 1","slow":1,"paid":1}"# } else { r#"{"name":"secret 1"}"# };
    answers(&response, data, &[]);
    // Once for each run, however many fields there are.
    assert_eq!((asked.get(), response.spent), (vec![1; 3], if stored { 7 } else { 0 }));
}

#[test]
fn the_object_that_execute_starts_at_with_nothing_stored() {
    root_holds(false, |ready, root, tree, request| ready.run_with(root, tree, request));
}

#[test]
fn the_object_that_execute_starts_at_with_something_stored() {
    root_holds(true, |ready, root, tree, request| ready.run_with(root, tree, request));
}

#[test]
fn the_object_that_execute_serial_starts_at() {
    for stored in [false, true] {
        root_holds(stored, |ready, root, tree, request| block_on(ready.execute_serial(root, tree, request)));
    }
}

/// The objects below a root field of a serial run are asked about as they are in any other.
#[test]
fn objects_below_a_field_of_a_serial_run() {
    for stored in [false, true] {
        let guarded = Guarded::pure(stored, Ty::OBJECT.list(), list(|node: &Node| &node.kids));
        let (context, tree) = (no(&[2]), node(9, &[1, 2]));
        let response = block_on(guarded.ready.execute_serial(guarded.root, &tree, Request::new(&context)));
        answers(&response, &format!(r#"{{"to":[{},null]}}"#, shown(1, stored, &[])), &[&denied(2, r#"["to",1]"#)]);
    }
}

// ---- Null -------------------------------------------------------------------------------

/// The null of an object that may not be read takes the place of the nearest value that may be null.
#[test]
fn a_no_takes_as_much_with_it_as_it_must() {
    let object = Ty::OBJECT;
    let (one, two) = (denied(2, r#"["kids",0,"to"]"#), denied(2, r#"["kids",1,"to"]"#));
    // The type of the kids, that of the object below them, and what is left.
    let cases = [
        (object.list(), object, r#"{"kids":[{"to":null},{"to":null}]}"#, vec![&one, &two]),
        (object.list(), object.non_null(), r#"{"kids":[null,null]}"#, vec![&one, &two]),
        (object.non_null().list(), object.non_null(), r#"{"kids":null}"#, vec![&one]),
        (object.non_null().list().non_null(), object.non_null(), "null", vec![&one]),
    ];
    for stored in [false, true] {
        for (kids, to, data, errors) in &cases {
            let (asked, ran) = (Log::default(), Log::default());
            let mut schema = Schema::new();
            let [root, kid, below] = [(); 3].map(|()| schema.position::<Node>());
            schema.pure(root, "kids", *kids, list(|node: &Node| &node.kids)).child(kid);
            schema.pure(kid, "to", *to, common::object(|node: &Node| &node.kids[0])).child(below);
            select(&mut schema, below, stored, &ran);
            schema.plan.rules(below, [yours(&asked)]);
            let response = schema.build().run_with(root, &owned(&[2, 2]), Request::new(&no(&[2])));
            answers(&response, data, &errors.iter().map(|error| error.as_str()).collect::<Vec<_>>());
            assert_eq!(ran.get(), [0i64; 0]);
        }
    }
}

/// A field of the root that is never null leaves no data, and is told of itself.
#[test]
fn a_no_at_a_field_of_the_root_that_is_never_null() {
    for stored in [false, true] {
        let guarded = Guarded::pure(stored, Ty::OBJECT.non_null(), object(|node: &Node| &node.kids[0]));
        guarded.holds(&node(9, &[1]), &[1], "null", &[(1, r#"["to"]"#.to_owned())], &[1]);
    }
}

/// An item that may not be read is a null with an error, and takes a list that has no nulls. It never
/// makes the list shorter.
#[test]
fn a_no_in_a_list() {
    let object = Ty::OBJECT;
    let (second, third) = ((2, r#"["to",1]"#.to_owned()), (3, r#"["to",2]"#.to_owned()));
    let cases = [(object.list(), false, false), (object.list().non_null(), false, false), (object.non_null().list(), true, false), (object.non_null().list().non_null(), true, true)];
    for stored in [false, true] {
        for at_once in [false, true] {
            for (ty, strict, all) in cases {
                let kernel = pure_fn(move |node: &Node, _, out| if at_once { whole(out, &node.kids) } else { common::all(out, &node.kids) });
                let guarded = Guarded::pure(stored, ty, kernel);
                let response = guarded.ready.run_with(guarded.root, &node(9, &[1, 2, 3]), Request::new(&no(&[2, 3])));
                let (data, errors) = match (strict, all) {
                    (false, _) => (format!(r#"{{"to":[{},null,null]}}"#, shown(1, stored, &[])), vec![&second, &third]),
                    (true, false) => (r#"{"to":null}"#.to_owned(), vec![&second]),
                    (true, true) => ("null".to_owned(), vec![&second]),
                };
                let errors: Vec<String> = errors.into_iter().map(|(id, path)| denied(*id, path)).collect();
                answers(&response, &data, &errors.iter().map(String::as_str).collect::<Vec<_>>());
            }
        }
    }
}

// ---- What is asked ----------------------------------------------------------------------

/// Each rule is asked when those before it have said yes, and the first that says no is the one that
/// is told. One about the request is asked about each object, in its turn.
#[test]
fn rules_are_asked_in_their_order_until_one_says_no() {
    for stored in [false, true] {
        for (first, last, answer, errors, asked) in [
            (Ok(()), Ok(()), r#""secret 1""#, vec![], [100, 1, 200].as_slice()),
            (Err("first"), Ok(()), "null", vec![r#"Denied: first @ ["to"]"#], &[100]),
            (Ok(()), Err("last"), "null", vec![r#"Denied: last @ ["to"]"#], &[100, 1, 200]),
            (Err("first"), Err("last"), "null", vec![r#"Denied: first @ ["to"]"#], &[100]),
        ] {
            let (log, ran, mut schema) = (Log::default(), Log::default(), Schema::new());
            let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
            schema.pure(root, "to", Ty::OBJECT, object(|node: &Node| &node.kids[0])).child(below);
            select(&mut schema, below, stored, &ran);
            schema.plan.rules(below, [answers_with(first, 100, &log), yours(&log), answers_with(last, 200, &log)]);
            let response = schema.build().run_with(root, &node(9, &[1]), Request::new(&no(&[])));
            let data = if answer == "null" { r#"{"to":null}"#.to_owned() } else { format!(r#"{{"to":{}}}"#, shown(1, stored, &[])) };
            answers(&response, &data, &errors);
            assert_eq!(log.get(), asked);
        }
    }
}

/// One that comes to two fields is asked about at each, since a plan may have other rules there.
#[test]
fn an_object_is_asked_about_wherever_it_arrives() {
    let (asked, ran, mut schema) = (Log::default(), Log::default(), Schema::new());
    let [root, open, closed] = [(); 3].map(|()| schema.position::<Node>());
    for (key, below) in [("open", open), ("closed", closed)] {
        schema.pure(root, key, Ty::OBJECT, object(|node: &Node| &node.kids[0])).child(below);
        select(&mut schema, below, false, &ran);
    }
    schema.plan.rules(closed, [yours(&asked)]);
    let response = schema.build().run_with(root, &node(9, &[1]), Request::new(&no(&[1])));
    answers(&response, r#"{"open":{"name":"secret 1"},"closed":null}"#, &[&denied(1, r#"["closed"]"#)]);
    assert_eq!(asked.get(), [1]);
}

/// An object of another type than the position has is a mistake of its kernel, and no question for a
/// rule.
#[test]
fn an_object_of_another_type_is_not_asked_about() {
    for slow in [false, true] {
        for at_once in [false, true] {
            static TAGS: [Tag; 1] = [Tag(1)];
            let kernel = pure_fn(move |_: &Node, _, out| out.list(|items| if at_once { items.extend(&TAGS) } else { items.item().one(&TAGS[0]) }));
            let guarded = Guarded::pure(slow, Ty::OBJECT.list(), kernel);
            let run = || guarded.ready.run_with(guarded.root, &node(9, &[]), Request::new(&no(&[])));
            let panic = catch_unwind(AssertUnwindSafe(run)).err().expect("the kernel yields other rows");
            let message = "rows do not match the position's type: the position holds `rules::rules_kit::Node`, the rows are `rules::Tag`";
            assert_eq!(*panic.downcast::<String>().unwrap(), message);
            assert_eq!(guarded.asked.get(), [0i64; 0]);
        }
    }
}

// ---- What a rule says -------------------------------------------------------------------

/// The error is of the rule's kind whatever the failure was called, and has its value. A rule that
/// says that it was cut short has still said no: the response is as whole as any.
#[test]
fn whatever_a_rule_fails_with_is_a_no() {
    let kinds = [ErrorKind::Failed, ErrorKind::Denied, ErrorKind::Null, ErrorKind::Unrepresentable, ErrorKind::Mistake, ErrorKind::Cut];
    for kind in kinds {
        for stored in [false, true] {
            let mut schema = Schema::new();
            let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
            schema.pure(root, "to", Ty::OBJECT, object(|node: &Node| &node.kids[0])).child(below);
            select(&mut schema, below, stored, &Log::default());
            schema.plan.rules(below, [of_node(move |node, _| Err(Failure::from(NotYours(node.id)).of_kind(kind)))]);
            let response = schema.build().run(root, &node(9, &[1]));
            answers(&response, r#"{"to":null}"#, &[&denied(1, r#"["to"]"#)]);
            assert_eq!(response.errors[0].source::<NotYours>(), Some(&NotYours(1)));
        }
    }
}

// ---- Requests that end early ------------------------------------------------------------

/// The kids come to the request one by one, and the third has no room. What the rule was not asked
/// about by then is not decided, and is not shown: neither the third, nor the fourth, which it would
/// have said no to.
#[test]
fn what_is_not_decided_when_the_room_is_used_up_is_cut() {
    for at_once in [false, true] {
        let (asked, ran, mut schema) = (Log::default(), Log::default(), Schema::new());
        let [root, kid, below] = [(); 3].map(|()| schema.position::<Node>());
        schema.pure(root, "kids", Ty::OBJECT.list(), list(|node: &Node| &node.kids)).child(kid);
        let own = effect(move |frame, _| {
            for row in 0..frame.len() {
                let node: &Node = frame.row(row).get();
                let _ = if at_once { whole(frame.at(row), &node.kids) } else { all(frame.at(row), &node.kids) };
            }
        });
        schema.effect(kid, "own", Ty::OBJECT.list(), own).child(below);
        select(&mut schema, below, true, &ran);
        schema.plan.rules(below, [yours(&asked)]);
        let context = no(&[1, 4]);
        // Four kids, and one object below them.
        let request = Request::new(&context).budget(Budget { objects: 5, ..Budget::UNLIMITED });
        let response = schema.build().run_with(root, &owned(&[1, 2, 3, 4]), request);
        let cut = |kid: usize| format!(r#"Cut: field `own` was not resolved: the request had gathered as many objects as its budget allows @ ["kids",{kid},"own"]"#);
        // The second was there before, and what is below it was not resolved any more.
        let slow = r#"Cut: field `slow` was not resolved: the request had gathered as many objects as its budget allows @ ["kids",1,"own",0,"slow"]"#;
        assert_eq!(said(&response), r#"{"kids":[{"own":[null]},{"own":[{"name":"secret 2","slow":null}]},{"own":null},{"own":null}]}"#);
        assert_eq!(listed(&response), [denied(1, r#"["kids",0,"own",0]"#), slow.to_owned(), cut(2), cut(3)]);
        assert_eq!(response.cut, Some(Cut::Objects));
        assert_eq!(asked.get(), [1, 2, 3]);
    }
}

/// An object that a request was stopped before it arrived is not there, and the rule is not asked.
#[test]
fn what_is_not_decided_when_the_request_is_stopped_is_cut() {
    let (gate, stop, asked, ran) = (Gate::new(), Stop::new(), Log::default(), Log::default());
    let waits = gate.clone();
    let own = effect(move |frame, _| {
        let of = |row: Row<'_>| {
            let (gate, id) = (waits.clone(), row.get::<Node>().kids[0].id);
            async move { gate.wait(id).await }
        };
        frame.each(of, |frame, row, ()| {
            let node: &Node = frame.row(row).get();
            let _ = frame.at(row).one(&node.kids[0]);
        });
    });
    let (ready, root, _) = owned_plan(&asked, &ran, own);
    let (tree, context) = (owned(&[1, 2, 3, 4]), no(&[1, 4]));
    let mut request = Stepped::new(ready.execute(root, &tree, Request::new(&context).stop(&stop)));
    request.expect_parked();
    gate.open(1);
    request.expect_parked();
    stop.now();
    gate.open(2);
    let response = request.expect_done();
    let cut = |kid: usize| format!(r#"Cut: field `owner` was not resolved: the request was stopped @ ["kids",{kid},"owner"]"#);
    assert_eq!(said(&response), r#"{"kids":[{"owner":null},{"owner":null},{"owner":null},{"owner":null}]}"#);
    assert_eq!(listed(&response), [denied(1, r#"["kids",0,"owner"]"#), cut(1), cut(2), cut(3)]);
    assert_eq!((response.cut, asked.get(), ran.get()), (Some(Cut::Stop), vec![1], vec![]));
}

/// A request that has run out of points asks about the objects that still come.
#[test]
fn an_object_that_comes_after_the_points_have_run_out_is_asked_about() {
    let (asked, ran, mut schema) = (Log::default(), Log::default(), Schema::new());
    let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
    let later = effect(|frame, _| {
        frame.once(yield_times(2), |frame, ()| {
            let node: &Node = frame.row(0).get();
            let _ = whole(frame.at(0), &node.kids);
        });
    });
    schema.effect(root, "to", Ty::OBJECT.list(), later).child(below);
    schema.effect(root, "dear", Ty::INT, effect_leaf(|node: &Node, sink| sink.int(node.id))).cost(5);
    select(&mut schema, below, false, &ran);
    schema.plan.rules(below, [yours(&asked)]);
    let context = no(&[2]);
    let response = schema.build().run_with(root, &node(9, &[1, 2]), Request::new(&context).budget(Budget { points: 4, ..Budget::UNLIMITED }));
    assert_eq!(said(&response), r#"{"to":[{"name":"secret 1"},null],"dear":null}"#);
    assert_eq!(listed(&response), [denied(2, r#"["to",1]"#).as_str(), r#"Cut: field `dear` was not resolved: the request had not enough points left @ ["dear"]"#]);
    assert_eq!((response.cut, response.spent, asked.get(), ran.get()), (Some(Cut::Points), 0, vec![1, 2], vec![1]));
}

// ---- Text -------------------------------------------------------------------------------

/// Where a rule stands, of a field that delivers text.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Where {
    /// Nowhere.
    None,
    /// Before the field itself, which is no matter of what is in the text.
    Before,
    /// Before the objects of the field.
    At,
    /// Before a field of theirs, about the request.
    Request,
    /// The same, about the object.
    Object,
    /// Before the objects of a field of theirs.
    Below,
}

/// `{ to { name self { name } } }`, with a rule that says yes at `place`, if there is one.
fn text_plan(ty: Ty, place: Where, effects: bool, give: for<'y, 'a> fn(Yield<'y, 'a>) -> Flow) -> (Ready, Pos) {
    let yes = || [answers_with(Ok(()), 1, &Log::default())];
    let mut schema = Schema::new();
    let [root, to, below] = [(); 3].map(|()| schema.position::<Node>());
    let field = match effects {
        true => schema.effect(root, "to", ty, effect(move |frame, _| _ = give(frame.at(0)))),
        false => schema.pure(root, "to", ty, pure_fn(move |_: &Node, _, out| give(out))),
    };
    field.child(to).rules(yes().into_iter().filter(|_| place == Where::Before));
    let rule = match place {
        Where::Request => yes().into(),
        Where::Object => vec![of_node(|_, _| Ok(()))],
        _ => vec![],
    };
    schema.pure(to, "name", Ty::STRING, leaf(|_: &Node, sink| sink.str("a"))).rules(rule);
    schema.pure(to, "self", Ty::OBJECT, object(|node: &Node| node)).child(below);
    schema.pure(below, "name", Ty::STRING, leaf(|_: &Node, sink| sink.str("b")));
    match place {
        Where::At => schema.plan.rules(to, yes()),
        Where::Below => schema.plan.rules(below, yes()),
        _ => {}
    }
    (schema.build(), root)
}

const TEXT: &str = r#"{"name":"text","self":null}"#;
const REFUSED: &str = "Mistake: the resolver delivered text, and there are rules about what is in it that would not be asked";

/// Nobody would ask about what is in the text, so it is none: whatever way it is delivered.
#[test]
fn text_is_refused_where_rules_are_about_what_is_in_it() {
    let (one, list) = (Ty::OBJECT, Ty::OBJECT.list());
    type Give = for<'y, 'a> fn(Yield<'y, 'a>) -> Flow;
    let ways: [(Ty, Give, &str, &str); 6] = [
        (one, |out| out.raw(TEXT), TEXT, r#"["to"]"#),
        (one, |out| out.raw(Raw::new(TEXT).trusted()), TEXT, r#"["to"]"#),
        (one, |out| out.leaf(|sink| sink.json(TEXT)), TEXT, r#"["to"]"#),
        (one, |out| out.leaf(|sink| sink.json_trusted(TEXT)), TEXT, r#"["to"]"#),
        (list, |out| out.raw("[]"), "[]", r#"["to"]"#),
        (list, |out| out.list(|items| items.item().raw(TEXT)), r#"[{"name":"text","self":null}]"#, r#"["to",0]"#),
    ];
    for effects in [false, true] {
        for (ty, give, text, path) in ways {
            for place in [Where::None, Where::Before] {
                let (ready, root) = text_plan(ty, place, effects, give);
                answers(&ready.run(root, &node(1, &[])), &format!(r#"{{"to":{text}}}"#), &[]);
            }
            for place in [Where::At, Where::Request, Where::Object, Where::Below] {
                let (ready, root) = text_plan(ty, place, effects, give);
                let data = if path.contains('0') { r#"{"to":[null]}"# } else { r#"{"to":null}"# };
                answers(&ready.run(root, &node(1, &[])), data, &[&format!("{REFUSED} @ {path}")]);
            }
        }
    }
}

/// A null is no object, and nobody has to be asked about it.
#[test]
fn text_that_is_null_is_a_null_all_the_same() {
    for effects in [false, true] {
        for place in [Where::None, Where::At, Where::Request, Where::Object, Where::Below] {
            let (ready, root) = text_plan(Ty::OBJECT, place, effects, |out| out.raw(" null "));
            answers(&ready.run(root, &node(1, &[])), r#"{"to":null}"#, &[]);
            let (ready, root) = text_plan(Ty::OBJECT, place, effects, |out| out.raw(Raw::new("null").error("it was lost", vec![PathStep::Key("name".to_owned())])));
            answers(&ready.run(root, &node(1, &[])), r#"{"to":null}"#, &[r#"Failed: it was lost @ ["to","name"]"#]);
            let (ready, root) = text_plan(Ty::OBJECT.non_null(), place, effects, |out| out.raw("null"));
            answers(&ready.run(root, &node(1, &[])), "null", &[r#"Null: a non-null field resolved to null @ ["to"]"#]);
        }
    }
}

/// One of the object types of an abstract field has a rule. Whether the text has one of its objects is
/// not known.
#[test]
fn text_is_refused_if_one_of_its_types_has_a_rule() {
    for guarded in [false, true] {
        let mut schema = Schema::new();
        let (root, nodes, tags) = (schema.position::<Node>(), schema.position::<Node>(), schema.position::<Tag>());
        schema.pure(root, "it", Ty::OBJECT, pure_fn(|_: &Node, _, out| out.raw(r#"{"tag":1}"#))).child(tags).child(nodes);
        schema.pure(nodes, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id)));
        schema.pure(tags, "tag", Ty::INT, leaf(|tag: &Tag, sink| sink.int(tag.0)));
        if guarded {
            schema.plan.rules(nodes, [of_node(|_, _| Ok(()))]);
        }
        let response = schema.build().run(root, &node(1, &[]));
        match guarded {
            true => answers(&response, r#"{"it":null}"#, &[&format!(r#"{REFUSED} @ ["it"]"#)]),
            false => answers(&response, r#"{"it":{"tag":1}}"#, &[]),
        }
    }
}

/// A leaf has no objects: the rule of a field beside it does not matter, and neither does its own.
#[test]
fn text_of_a_leaf_is_taken_beside_rules() {
    let (asked, mut schema) = (Log::default(), Schema::new());
    let root = schema.position::<Node>();
    schema.pure(root, "any", Ty::SCALAR, leaf(|_: &Node, sink| sink.json("[1]"))).rules([yours(&asked)]);
    schema.pure(root, "other", Ty::SCALAR.list(), pure_fn(|_: &Node, _, out| out.raw("[2]")));
    schema.plan.rules(root, [yours(&asked)]);
    answers(&schema.build().run_with(root, &node(1, &[]), Request::new(&no(&[]))), r#"{"any":[1],"other":[2]}"#, &[]);
}

/// What a kernel is told of the type is what was declared, whatever the plan keeps with it.
#[test]
fn the_declared_type_is_as_it_was_declared() {
    let declared = Ty::OBJECT.non_null().list();
    for guarded in [false, true] {
        for effects in [false, true] {
            let (seen, mut schema) = (Arc::new(Mutex::new(Vec::new())), Schema::new());
            let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
            let types = seen.clone();
            let note = move |ty: Ty| types.lock().unwrap().push(ty);
            let give = move |cx: FieldCx<'_>, out: Yield<'_, '_>| {
                note(cx.ty());
                out.list(|items| {
                    items.item().leaf(|sink| {
                        note(sink.ty());
                        sink.int(1)
                    })
                })
            };
            let whole = seen.clone();
            let other = pure_fn(move |_: &Node, _, out| {
                out.leaf(|sink| {
                    whole.lock().unwrap().push(sink.ty());
                    sink.int(1)
                })
            });
            match effects {
                true => schema.effect(root, "to", declared, effect(move |frame, _| _ = give(frame.cx(), frame.at(0)))),
                false => schema.pure(root, "to", declared, pure_fn(move |_: &Node, cx, out| give(cx, out))),
            }
            .child(below);
            schema.pure(root, "other", declared, other).child(below);
            select(&mut schema, below, false, &Log::default());
            if guarded {
                schema.plan.rules(below, [of_node(|_, _| Ok(()))]);
            }
            // And so is what a mistake is told with.
            let errors = [
                r#"Mistake: the resolver returned an integer where the field is declared as `Object!` @ ["to",0]"#,
                r#"Mistake: the resolver returned an integer where the field is declared as `[Object!]` @ ["other"]"#,
            ];
            answers(&schema.build().run(root, &node(1, &[])), r#"{"to":null,"other":null}"#, &errors);
            assert_eq!(*seen.lock().unwrap(), [declared, Ty::OBJECT.non_null(), declared], "{guarded} {effects}");
        }
    }
}

// ---- Plans that are refused, and what one says ------------------------------------------

#[test]
#[should_panic(expected = "the position holds rows of type `rules::Tag`, the rule asks about `rules::rules_kit::Node`")]
fn a_rule_about_other_rows_than_the_position_has_panics() {
    let mut schema = Schema::new();
    let tags = schema.position::<Tag>();
    // One about the request is about no rows.
    schema.plan.rules(tags, [answers_with(Ok(()), 1, &Log::default()), yours(&Log::default())]);
}

#[test]
#[should_panic(expected = "field `tag` is of rows of type `rules::Tag`, the rule asks about `rules::rules_kit::Node`")]
fn a_rule_about_other_rows_than_the_field_is_of_panics() {
    let mut schema = Schema::new();
    let tags = schema.position::<Tag>();
    schema.pure(tags, "tag", Ty::INT, leaf(|tag: &Tag, sink| sink.int(tag.0))).rules([answers_with(Ok(()), 1, &Log::default()), yours(&Log::default())]);
}

#[test]
#[should_panic(expected = "field `second` is provided by an effect, and that is what a rule about its object stands before")]
fn a_rule_about_the_object_of_a_provided_field_panics() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let first = schema.effect(root, "first", Ty::INT, effect(|_, _| {})).id();
    schema.plan.provided(root, "second", Ty::INT, first).rules([yours(&Log::default())]);
}

#[test]
#[should_panic(expected = "this position belongs to another plan")]
fn rules_for_a_position_of_another_plan_panic() {
    let elsewhere = Schema::new().position::<Node>();
    let mut schema = Schema::new();
    schema.position::<Node>();
    schema.plan.rules(elsewhere, [yours(&Log::default())]);
}

/// A rule that needs a context value and says so.
struct Needs<T>(std::marker::PhantomData<fn(T)>);

impl<T: 'static> Needs<T> {
    fn new() -> Self {
        Needs(std::marker::PhantomData)
    }
}

impl<T: 'static> RequestRule for Needs<T> {
    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<T>();
    }

    fn ask(&self, context: &Context) -> Result<(), Failure> {
        context.get::<T>().map(|_| ()).ok_or_else(|| "it was checked before the request ran".into())
    }
}

impl<T: 'static> ObjectRule for Needs<T> {
    fn row_type(&self) -> RowType {
        RowType::of::<Node>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context::<T>();
    }

    fn ask(&self, _: Row<'_>, context: &Context) -> Result<(), Failure> {
        RequestRule::ask(self, context)
    }
}

struct Viewer;
struct Team;
struct Clock;

/// A plan says of its rules what they need, as it does of its kernels, and a request without it does not
/// start.
#[test]
fn a_plan_says_what_a_request_lacks_for_its_rules() {
    let plan = |add: fn(&mut Schema, Pos)| {
        let mut schema = Schema::new();
        let root = schema.position::<Node>();
        schema.pure(root, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id)));
        add(&mut schema, root);
        (schema.build(), root)
    };
    fn ten() -> impl PureKernel {
        leaf(|_: &Node, sink| sink.int(10))
    }
    type Add = fn(&mut Schema, Pos);
    let cases: [(Add, &str); 4] = [
        (|schema, root| schema.plan.rules(root, [RuleKernel::request(Needs::<Viewer>::new())]), "a rule about `rules::rules_kit::Node`"),
        (|schema, root| schema.plan.rules(root, [RuleKernel::object(Needs::<Viewer>::new())]), "a rule about `rules::rules_kit::Node`"),
        (|schema, root| _ = schema.pure(root, "ten", Ty::INT, ten()).rules([RuleKernel::request(Needs::<Viewer>::new())]), "field `ten`"),
        (|schema, root| _ = schema.pure(root, "ten", Ty::INT, ten()).rules([RuleKernel::object(Needs::<Viewer>::new())]), "field `ten`"),
    ];
    for (add, by) in cases {
        let (ready, root) = plan(add);
        let lacking = format!("the request has no context value of type `rules::Viewer`, which {by} needs");
        assert_eq!(ready.plan.lacking(&Context::new()).as_deref(), Some(&*lacking));
        let execute = || drop(ready.execute(root, &node(1, &[]), Request::default()));
        assert_eq!(*catch_unwind(AssertUnwindSafe(execute)).unwrap_err().downcast::<String>().unwrap(), lacking);

        let context = Context::new().with(Viewer);
        assert_eq!(ready.plan.lacking(&context), None);
        let response = ready.run_with(root, &node(1, &[]), Request::new(&context));
        assert_eq!((response.data.first(), response.errors.len()), (Some(&b'{'), 0));
    }
}

/// Of several that a request lacks the first is said, and each has the first that needs it.
#[test]
fn what_several_rules_need_is_said_one_at_a_time() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    let needs = [RuleKernel::request(Needs::<Team>::new()), RuleKernel::object(Needs::<Viewer>::new())];
    let id = schema.pure(root, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id)));
    id.rules([needs[1].clone()]).rules([RuleKernel::request(Needs::<Clock>::new()), needs[0].clone()]);
    schema.plan.rules(root, needs);
    let plan = schema.build().plan;
    let lacks = |context: &Context| plan.lacking(context).map(|lacking| lacking.split_once("type ").unwrap().1.to_owned());
    assert_eq!(lacks(&Context::new()).as_deref(), Some("`rules::Team`, which a rule about `rules::rules_kit::Node` needs"));
    assert_eq!(lacks(&Context::new().with(Team)).as_deref(), Some("`rules::Viewer`, which a rule about `rules::rules_kit::Node` needs"));
    assert_eq!(lacks(&Context::new().with(Team).with(Viewer)).as_deref(), Some("`rules::Clock`, which field `id` needs"));
    assert_eq!(lacks(&Context::new().with(Team).with(Viewer).with(Clock)), None);
}

/// Rules of a position that are given again are in the place of those before. None are no rules, and text
/// is taken again.
#[test]
fn rules_that_are_given_again_replace_the_others() {
    let (first, second) = (Log::default(), Log::default());
    for last in [0, 1, 2] {
        let mut schema = Schema::new();
        let (root, to) = (schema.position::<Node>(), schema.position::<Node>());
        let kernel = pure_fn(|node: &Node, _, out| if node.kids.is_empty() { out.raw(r#"{"id":7}"#) } else { out.one(&node.kids[0]) });
        schema.pure(root, "to", Ty::OBJECT, kernel).child(to);
        schema.pure(to, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id)));
        schema.plan.rules(to, [yours(&first)]);
        match last {
            0 => schema.plan.rules(to, []),
            1 => schema.plan.rules(to, [answers_with(Err("closed"), 1, &second)]),
            _ => {}
        }
        let (ready, context) = (schema.build(), no(&[1]));
        let object = ready.run_with(root, &node(9, &[1]), Request::new(&context));
        let text = ready.run_with(root, &node(9, &[]), Request::new(&context));
        match last {
            0 => answers(&object, r#"{"to":{"id":1}}"#, &[]),
            1 => answers(&object, r#"{"to":null}"#, &[r#"Denied: closed @ ["to"]"#]),
            _ => answers(&object, r#"{"to":null}"#, &[&denied(1, r#"["to"]"#)]),
        }
        match last {
            0 => answers(&text, r#"{"to":{"id":7}}"#, &[]),
            _ => answers(&text, r#"{"to":null}"#, &[&format!(r#"{REFUSED} @ ["to"]"#)]),
        }
    }
    assert_eq!((first.get(), second.get()), (vec![1], vec![1]));
}

/// A rule that stands nowhere any more needs nothing from a request.
#[test]
#[ignore = "`PlanBuilder::rules` notes what rules need when it is called, and keeps that for those that are replaced"]
fn rules_that_were_replaced_need_nothing() {
    let mut schema = Schema::new();
    let root = schema.position::<Node>();
    schema.pure(root, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id)));
    schema.plan.rules(root, [RuleKernel::request(Needs::<Viewer>::new())]);
    schema.plan.rules(root, [RuleKernel::request(Needs::<Team>::new())]);
    let plan = schema.build().plan;
    assert_eq!(plan.lacking(&Context::new().with(Team)), None);
}

/// A rule is the one that it was copied from, and no other, whatever that says.
#[test]
fn a_rule_is_itself_wherever_it_stands() {
    let log = Log::default();
    let rules = [answers_with(Ok(()), 1, &log), answers_with(Ok(()), 1, &log), yours(&log), yours(&log)];
    for (at, one) in rules.iter().enumerate() {
        for (other_at, other) in rules.iter().enumerate() {
            assert_eq!(one.is(&other.clone()), at == other_at);
        }
    }
}

#[test]
fn a_plan_prints_where_rules_are() {
    let mut schema = Schema::new();
    let (root, below) = (schema.position::<Node>(), schema.position::<Node>());
    let log = Log::default();
    let to = schema.effect(root, "to", Ty::OBJECT, effect(|_, _| {})).child(below).cost(3);
    to.rules([answers_with(Ok(()), 1, &log), yours(&log), yours(&log)]).when(When::bit(0));
    schema.pure(root, "asks", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id))).rules([answers_with(Ok(()), 1, &log)]);
    schema.pure(below, "id", Ty::INT, leaf(|node: &Node, sink| sink.int(node.id))).rules([yours(&log)]);
    schema.plan.rules(below, [yours(&log), answers_with(Ok(()), 1, &log)]);
    let printed = schema.build().plan.to_string();
    let lines: Vec<String> = printed.lines().map(|line| line.split_whitespace().collect::<Vec<_>>().join(" ")).collect();
    let expected = [
        "P0 object 0 rows rules::rules_kit::Node",
        // The type is the declared one.
        "to: Object effect E0 -> P1 costs 3 if c0 asks of each",
        // What asks about the request is a part of how the arguments are made, and is not shown.
        "asks: Int pure K0",
        "P1 object 1 rows rules::rules_kit::Node rules 2",
        "id: Int pure K1 asks of each",
    ];
    assert_eq!(lines, expected);
}

// ---- Panics -----------------------------------------------------------------------------

/// A rule that panics at object 2 ends its request as a kernel that does: the panic comes out of the
/// poll, and every value that the request kept is dropped once. The next request of the thread is none
/// the wiser.
#[test]
fn a_rule_that_panics_unwinds_and_leaks_nothing() {
    struct Kept(i64, #[allow(dead_code)] Token);
    fn panics(row: i64) -> Result<(), Failure> {
        assert!(row != 2, "no answer for {row}");
        Ok(())
    }
    struct OfKept;
    impl ObjectRule for OfKept {
        fn row_type(&self) -> RowType {
            RowType::of::<Kept>()
        }

        fn ask(&self, row: Row<'_>, _: &Context) -> Result<(), Failure> {
            panics(row.get::<Kept>().0)
        }
    }
    // Where the rule stands: before the objects, or before a field of theirs that is pure or an effect.
    for (stored, place) in [(false, 0), (true, 0), (false, 1), (true, 1), (true, 2)] {
        for at_once in [false, true] {
            let (drops, mut schema) = (Drops::default(), Schema::new());
            let (root, kept) = (schema.position::<Node>(), schema.position::<Kept>());
            let tokens = drops.clone();
            let kids = pure_fn(move |root: &Node, _, out| {
                let kids: Vec<Kept> = root.kids.iter().map(|kid| Kept(kid.id, tokens.token())).collect();
                out.keep(kids, |kids, out| out.list(|items| if at_once { items.extend(kids) } else { kids.iter().try_for_each(|kid| items.item().one(kid)) }))
            });
            schema.pure(root, "kids", Ty::OBJECT.list(), kids).child(kept);
            let rule = |here: usize| (here == place).then_some(RuleKernel::object(OfKept));
            schema.plan.rules(kept, rule(0).into_iter().collect::<Vec<_>>());
            schema.pure(kept, "id", Ty::INT, leaf(|kept: &Kept, sink| sink.int(kept.0))).rules(rule(1));
            if stored {
                schema.effect(kept, "slow", Ty::INT, effect_leaf(|kept: &Kept, sink| sink.int(kept.0))).rules(rule(2));
            }
            let ready = schema.build();
            let run = |ids: &[i64]| ready.run(root, &node(9, ids));
            let panic = catch_unwind(AssertUnwindSafe(|| run(&[1, 2, 3]))).err().expect("the rule panics");
            assert_eq!(*panic.downcast::<String>().unwrap(), "no answer for 2");
            assert_eq!(drops.get(), [1; 3], "{stored} {place} {at_once}");

            let item = |id: i64| if stored { format!(r#"{{"id":{id},"slow":{id}}}"#) } else { format!(r#"{{"id":{id}}}"#) };
            answers(&run(&[1, 3]), &format!(r#"{{"kids":[{},{}]}}"#, item(1), item(3)), &[]);
            assert_eq!(drops.get(), [1; 5]);
        }
    }
}

/// The same for the rule of the object that an operation starts at, and for one about the request.
#[test]
fn a_rule_that_panics_before_anything_runs() {
    for (place, serial) in [(0, false), (0, true), (1, false), (1, true)] {
        let (ran, mut schema) = (Log::default(), Schema::new());
        let root = schema.position::<Node>();
        let panics = || [of_request(|_| panic!("no answer"))];
        if place == 0 {
            schema.plan.rules(root, panics());
        }
        let log = ran.clone();
        let slow = schema.effect(
            root,
            "slow",
            Ty::INT,
            effect_leaf(move |node: &Node, sink| {
                log.push(node.id);
                sink.int(node.id)
            }),
        );
        if place == 1 {
            slow.rules(panics());
        }
        let (ready, tree) = (schema.build(), node(1, &[]));
        let run = || match serial {
            true => block_on(ready.execute_serial(root, &tree, Request::default())),
            false => ready.run(root, &tree),
        };
        let panic = catch_unwind(AssertUnwindSafe(run)).err().expect("the rule panics");
        assert_eq!(*panic.downcast::<&str>().unwrap(), "no answer");
        assert_eq!(ran.get(), [0i64; 0]);
    }
}
