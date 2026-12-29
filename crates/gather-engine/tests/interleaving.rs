//! Rows of several positions that arrive in turns. The scope numbers rows as they come,
//! whatever their position, so the rows of a frame need not be neighbours.

mod common;

use std::sync::Arc;

use common::*;
use gather_engine::*;

struct Parent {
    id: i64,
    gate: Arc<Gate>,
}

struct Root(Vec<Parent>);

struct Left(i64);
struct Right(i64);
struct Leaf(i64);

const LEFT: ObjectId = ObjectId(100);
const RIGHT: ObjectId = ObjectId(101);

fn root(ids: &[i64]) -> (Root, Arc<Gate>) {
    let gate = Gate::new();
    (Root(ids.iter().map(|&id| Parent { id, gate: gate.clone() }).collect()), gate)
}

/// One object for each row, after the event `sign * id` and in a task of the row's own, so
/// that the objects of two fields arrive in the order of the events.
fn child_after_event<C: AnyRow>(sign: i64, make: fn(i64) -> C) -> impl EffectKernel {
    effect(move |frame, _| {
        let target = frame.target();
        for row in 0..frame.len() {
            let parent = frame.row(row).get::<Parent>();
            let event = async move { parent.gate.wait(sign * parent.id).await };
            frame.scope().once(event, move |scope, ()| {
                let child = scope.keep(make(sign * parent.id));
                let _ = scope.frame(target).at(row).one(child);
            });
        }
    })
}

/// Logs each frame it runs on, as its rows' ids and a zero, and writes the id.
fn frame_ids<C: AnyRow>(log: &Log, id: fn(&C) -> i64) -> impl EffectKernel + use<C> {
    let log = log.clone();
    effect(move |frame, _| {
        for row in 0..frame.len() {
            let id = id(frame.row(row).get());
            log.push(id);
            let _ = frame.at(row).leaf(|s| s.int(id));
        }
        log.push(0);
    })
}

/// `{ parents { left { id twice } right { id } } }`: rows of `left` have two stored fields
/// and those of `right` one, so that their slots differ in width as well.
struct Plan2 {
    ready: Ready,
    query: Pos,
    left: Pos,
    right: Pos,
    lefts: Log,
    rights: Log,
}

fn two_sides() -> Plan2 {
    let (lefts, rights) = (Log::default(), Log::default());
    let mut schema = Schema::new();
    let (query, parent) = (schema.position::<Root>(), schema.position::<Parent>());
    let (left, right) = (schema.position::<Left>(), schema.position::<Right>());
    schema.pure(query, "parents", Ty::OBJECT.list(), list(|r: &Root| &r.0[..])).child(parent);
    schema.effect(parent, "left", Ty::OBJECT, child_after_event(1, Left)).child(left);
    schema.effect(parent, "right", Ty::OBJECT, child_after_event(-1, Right)).child(right);
    let id = schema.effect(left, "id", Ty::INT, frame_ids(&lefts, |l: &Left| l.0)).id();
    let twice = effect(|frame, _| {
        for row in 0..frame.len() {
            // The needed value is this row's, wherever the row is.
            let Needed::Value(json) = frame.need(0, row) else { panic!("the id is a value") };
            let id: i64 = std::str::from_utf8(json.as_bytes()).unwrap().parse().unwrap();
            assert_eq!(id, frame.row(row).get::<Left>().0);
            let _ = frame.at(row).leaf(|s| s.int(2 * id));
        }
    });
    let twice = schema.effect(left, "twice", Ty::INT, twice).id();
    schema.plan.needs(twice, id);
    schema.effect(right, "id", Ty::INT, frame_ids(&rights, |r: &Right| r.0));
    Plan2 { ready: schema.finish(), query, left, right, lefts, rights }
}

fn expected(ids: &[i64]) -> String {
    let parents = ids.iter().map(|id| format!(r#"{{"left":{{"id":{id},"twice":{}}},"right":{{"id":-{id}}}}}"#, 2 * id));
    format!(r#"{{"parents":[{}]}}"#, parents.collect::<Vec<_>>().join(","))
}

/// All the events happen before the next poll: one frame for each side, in the order of the
/// events and not of the parents.
#[test]
fn two_fields_that_file_in_turns_give_each_child_its_own_frame() {
    for events in [[1, -1, 2, -2, 3, -3], [3, -1, 1, -3, 2, -2], [-2, -3, 2, 1, -1, 3]] {
        let (root, gate) = root(&[1, 2, 3]);
        let plan = two_sides();
        let frames = Frames::default();
        let mut request = Stepped::new(plan.ready.execute(plan.query, &root, Request::default().observer(&frames)));
        request.expect_parked();
        events.iter().for_each(|&event| gate.open(event));
        check(&request.expect_done(), &expected(&[1, 2, 3]), &[]);
        let side = |sign: i64| -> Vec<i64> { events.into_iter().filter(|event| event * sign > 0).chain([0]).collect() };
        assert_eq!((plan.lefts.get(), plan.rights.get()), (side(1), side(-1)));
        assert_eq!((frames.at(plan.left), frames.at(plan.right)), (vec![3], vec![3]));
    }
}

/// The events happen in two waves, so each side has two frames, and rows of the second wave
/// are further apart from those of the first.
#[test]
fn frames_of_two_waves_do_not_mix() {
    let (root, gate) = root(&[1, 2, 3, 4]);
    let plan = two_sides();
    let frames = Frames::default();
    let mut request = Stepped::new(plan.ready.execute(plan.query, &root, Request::default().observer(&frames)));
    request.expect_parked();
    [4, -4, -1].iter().for_each(|&event| gate.open(event));
    request.expect_parked();
    [-2, 1, 3, -3, 2].iter().for_each(|&event| gate.open(event));
    check(&request.expect_done(), &expected(&[1, 2, 3, 4]), &[]);
    assert_eq!(plan.lefts.get(), [4, 0, 1, 3, 2, 0]);
    assert_eq!(plan.rights.get(), [-4, -1, 0, -2, -3, 0]);
    assert_eq!((frames.at(plan.left), frames.at(plan.right)), (vec![1, 3], vec![2, 2]));
}

/// One call files alternately, at a field with two child positions and at two fields, and the
/// objects are lists as well: runs of neighbours between single rows.
#[test]
fn one_effect_that_files_alternately() {
    struct Lists(Vec<Leaf>);
    let (lefts, rights, leaves) = (Log::default(), Log::default(), Log::default());
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let parent = schema.position::<Parent>();
    let left = schema.plan.position(LEFT, RowType::of::<Left>());
    let right = schema.plan.position(RIGHT, RowType::of::<Right>());
    let leaf_at = schema.position::<Leaf>();
    schema.pure(query, "parents", Ty::OBJECT.list(), list(|r: &Root| &r.0[..])).child(parent);
    let gateway = effect(|frame, _| {
        for row in 0..frame.len() {
            let id = frame.row(row).get::<Parent>().id;
            let pairs = frame.scope().keep([1, 2].map(|n| (Left(10 * id + n), Right(10 * id + n))));
            let _ = frame.at(row).list(|items| {
                pairs.iter().try_for_each(|(left, right)| {
                    items.item().one(Object::from(left).of(LEFT))?;
                    items.item().one(Object::from(right).of(RIGHT))
                })
            });
            let list = frame.scope().keep(Lists((1..=id).map(|n| Leaf(100 * id + n)).collect()));
            let _ = all(frame.provided(0).at(row), &list.0);
        }
    });
    let gateway = schema.effect(parent, "both", Ty::OBJECT.list(), gateway).child(left).child(right).id();
    schema.plan.provided(parent, "leaves", Ty::OBJECT.list(), gateway).child(leaf_at);
    schema.effect(left, "l", Ty::INT, frame_ids(&lefts, |l: &Left| l.0));
    schema.effect(right, "r", Ty::INT, frame_ids(&rights, |r: &Right| r.0));
    schema.effect(leaf_at, "n", Ty::INT, frame_ids(&leaves, |l: &Leaf| l.0));
    let (root, _) = root(&[1, 2]);
    let (response, frames) = schema.finish().run_observed(query, &root);
    let expected = concat!(
        r#"{"parents":[{"both":[{"l":11},{"r":11},{"l":12},{"r":12}],"leaves":[{"n":101}]},"#,
        r#"{"both":[{"l":21},{"r":21},{"l":22},{"r":22}],"leaves":[{"n":201},{"n":202}]}]}"#
    );
    check(&response, expected, &[]);
    assert_eq!(lefts.get(), [11, 12, 21, 22, 0]);
    assert_eq!(rights.get(), [11, 12, 21, 22, 0]);
    assert_eq!(leaves.get(), [101, 201, 202, 0]);
    assert_eq!([left, right, leaf_at].map(|at| frames.at(at)), [vec![4], vec![4], vec![3]]);
}
