//! What the reference executor makes of limits, on models made by hand.

mod common;

use common::*;
use manifold_check::choices::Choices;
use manifold_check::limits::{Halt, Lent, Limits, Meter, Shape};
use manifold_check::model::{Kind, Model, Node, Outcome};
use manifold_check::reference::{Expected, Fate, Progress, execute, execute_within, stored_size};
use manifold_engine::{Budget, Cut, ErrorKind, PathStep};

/// A request of which nothing is known but what is said here.
#[derive(Default)]
struct Known {
    reason: Option<Cut>,
    /// The fields that have no result, by object and field.
    lacking: Vec<(usize, usize)>,
    /// Those that failed for what they waited for, with the message.
    failed: Vec<(usize, usize, &'static str)>,
    /// The root field, or `None` for the request, for which too much is stored.
    too_long: Option<Option<usize>>,
}

impl Progress for Known {
    fn reason(&self) -> Option<Cut> {
        self.reason
    }

    fn fate(&self, _: Option<usize>, node: &Node, field: usize, _: &[PathStep]) -> Fate {
        match self.failed.iter().find(|(id, failed, _)| (*id, *failed) == (node.id, field)) {
            Some((.., message)) => Fate::Failed((*message).to_owned()),
            None if self.lacking.contains(&(node.id, field)) => Fate::Lacking,
            None => Fate::Resolved,
        }
    }

    fn too_long(&self, root: Option<usize>) -> bool {
        self.too_long == Some(root)
    }

    fn text(&self, _: &Node, _: usize) -> Option<usize> {
        None
    }
}

/// `{ f0 f1 { f0 } }`, where `f1` is as nullable as `mark` says: `{"f0":7,"f1":{"f0":"a\nb"}}`.
fn nested(mark: &str) -> Model {
    let positions = vec![position(&[(ty(Kind::Int, "!"), None), (ty(Kind::Object, mark), Some(1))]), position(&[(ty(Kind::Str, "!"), None)])];
    let mut child = object(1, vec![(Outcome::Str("a\nb".to_owned()), vec![])]);
    std::sync::Arc::get_mut(&mut child.node).expect("the object was just made").id = 1;
    model(positions, 0, object(0, vec![(Outcome::Int(7), vec![]), (Outcome::Object(0), vec![child])]))
}

/// The data, `cut`, and each error by its kind and path.
fn summary(expected: &Expected) -> (String, Option<Cut>, Vec<(ErrorKind, String)>) {
    let path = |path: &[PathStep]| {
        path.iter()
            .map(|step| match step {
                PathStep::Key(key) => key.clone(),
                PathStep::Index(index) => index.to_string(),
            })
            .collect::<Vec<_>>()
            .join(".")
    };
    (expected.data.to_json(0), expected.cut, expected.errors.iter().map(|error| (error.kind, path(&error.path))).collect())
}

const WHOLE: &str = r#"{"f0":7,"f1":{"f0":"a\u000Ab"}}"#;

#[test]
fn a_field_without_a_result_is_an_error_that_bubbles() {
    let known = |lacking| Known { reason: Some(Cut::Stop), lacking, ..Known::default() };
    let run = |mark, lacking| summary(&execute_within(&nested(mark), &known(lacking), false, usize::MAX));
    let stop = Some(Cut::Stop);
    assert_eq!(run("?", vec![(1, 0)]), (r#"{"f0":7,"f1":null}"#.to_owned(), stop, vec![(ErrorKind::Cut, "f1.f0".to_owned())]));
    assert_eq!(run("!", vec![(1, 0)]), ("null".to_owned(), stop, vec![(ErrorKind::Cut, "f1.f0".to_owned())]));
    assert_eq!(run("?", vec![(0, 1)]), (r#"{"f0":7,"f1":null}"#.to_owned(), stop, vec![(ErrorKind::Cut, "f1".to_owned())]));
    // Nothing is missing, so nothing was cut.
    assert_eq!(run("?", vec![]), (WHOLE.to_owned(), None, vec![]));
}

#[test]
fn a_field_that_failed_for_what_it_waited_for_is_an_error_of_its_own() {
    let run = |reason, lacking| execute_within(&nested("?"), &Known { reason: Some(reason), lacking, failed: vec![(1, 0, "lost")], too_long: None }, false, usize::MAX);
    let found = |expected: Expected| (expected.data.to_json(0), expected.cut, expected.errors.into_iter().map(|error| (error.kind, error.message)).collect::<Vec<_>>());
    let error = |message: &str| vec![(ErrorKind::Cut, message.to_owned())];
    assert_eq!(found(run(Cut::Points, vec![])), (r#"{"f0":7,"f1":null}"#.to_owned(), Some(Cut::Points), error("lost")));
    // The reason of the response is another one than the field's own, if something came after the points.
    assert_eq!(found(run(Cut::Stop, vec![])), (r#"{"f0":7,"f1":null}"#.to_owned(), Some(Cut::Stop), error("lost")));
    // `f0` may not be null, so nothing after it is looked at.
    assert_eq!(found(run(Cut::Points, vec![(0, 0)])), ("null".to_owned(), Some(Cut::Points), error("field `f0` was not resolved: the request had not enough points left")));
}

#[test]
fn a_response_is_refused_where_an_object_starts_and_at_the_end() {
    let run = |bytes| summary(&execute_within(&nested("?"), &Known::default(), false, bytes));
    let refused = |path: &str| ("null".to_owned(), Some(Cut::Bytes), vec![(ErrorKind::Cut, path.to_owned())]);
    // `{"f0":7,"f1":` is written when the inner object starts, and the engine writes a line feed as `\n`.
    let size = WHOLE.len() - "u000A".len() + "n".len();
    assert_eq!(execute(&nested("?")).size, size);
    assert_eq!(run(size), (WHOLE.to_owned(), None, vec![]));
    assert_eq!(run(size - 1), refused(""));
    assert_eq!(run(13), refused(""));
    assert_eq!(run(12), refused("f1"));
}

#[test]
fn too_many_stored_values_refuse_the_response_before_it_is_begun() {
    let run = |root: Option<usize>| summary(&execute_within(&nested("?"), &Known { too_long: Some(root), ..Known::default() }, root.is_some(), 1000));
    assert_eq!(run(None), ("null".to_owned(), Some(Cut::Bytes), vec![(ErrorKind::Cut, String::new())]));
    assert_eq!(run(Some(1)), ("null".to_owned(), Some(Cut::Bytes), vec![(ErrorKind::Cut, "f1".to_owned())]));
}

#[test]
fn what_is_stored_is_the_text_of_leaves() {
    let model = nested("?");
    let child = &model.data.node.children[1][0].node;
    assert_eq!([stored_size(&model, &model.data.node, 0, None), stored_size(&model, &model.data.node, 1, None), stored_size(&model, child, 0, None)], [1, 0, 6]);
}

#[test]
fn errors_beyond_the_budget_are_counted() {
    let expected = || execute_within(&nested("?"), &Known { reason: Some(Cut::Objects), lacking: vec![(1, 0)], ..Known::default() }, false, usize::MAX);
    for (budget, listed, unlisted) in [(0, 0, 1), (1, 1, 0), (9, 1, 0)] {
        let expected = expected().listing(budget);
        assert_eq!((expected.errors.len(), expected.unlisted, expected.cut), (listed, unlisted, Some(Cut::Objects)));
    }
}

/// The object with number `id`, which no rule is asked about.
fn lent(id: usize) -> Lent {
    Lent { id, position: 1, ruled: false, barred: false }
}

/// Of five objects, rules say no to one. There is room for two.
#[test]
fn rules_are_asked_up_to_the_first_object_that_has_no_room() {
    let objects = [1, 2, 3, 4, 5].map(|id| Lent { ruled: id != 2, barred: id == 1, ..lent(id) });
    let meter = |objects| Meter::new(true, Budget { objects, ..Budget::UNLIMITED });
    let asked = |meter: &Meter| meter.expected.iter().map(|(position, id)| (*position, *id)).collect::<Vec<_>>();
    let mut full = meter(2);
    full.hands(None, (0, 0), Shape::List, &objects, || 0);
    assert!(full.is_over());
    assert_eq!((full.gathered, asked(&full)), (0, vec![(1, 1), (1, 3), (1, 4)]));
    full.hands(None, (0, 1), Shape::One, &objects[..1], || 0);
    assert_eq!(asked(&full).len(), 3, "nothing is asked once the request is over");
    let mut roomy = meter(4);
    roomy.hands(None, (0, 0), Shape::List, &objects, || 0);
    assert!(!roomy.is_over());
    assert_eq!((roomy.gathered, asked(&roomy)), (4, vec![(1, 1), (1, 3), (1, 4), (1, 5)]));
    // One that is told no needs no room, and has none when it is filed.
    assert!(!roomy.files(None, objects[0], false) && !roomy.is_over());
    assert!(roomy.files(None, objects[0], true));
}

#[test]
fn charges_are_taken_in_order_until_one_is_refused() {
    let mut meter = Meter::new(true, Budget { points: 5, ..Budget::UNLIMITED });
    assert!(meter.pays(2));
    assert!(meter.charges(None, 3));
    assert!(meter.charges(None, 0));
    assert_eq!((meter.spent, meter.refusal()), (5, None));
    assert!(!meter.charges(None, 1));
    // Not even nothing is charged after that.
    assert!(!meter.charges(None, 0));
    assert_eq!((meter.spent, meter.refusal()), (5, Some(Cut::Points)));
    // What goes on brings objects, until there is no room for one.
    assert!(meter.is_closed() && !meter.is_over());
    assert!(!meter.files(None, lent(0), true));
    meter.holds(None);
    assert!(meter.is_over());
    assert!(!meter.files(None, lent(1), false), "an object that is not taken then is none too few");
    assert!(!Meter::new(true, Budget { points: 5, ..Budget::UNLIMITED }).pays(6));
}

#[test]
fn points_are_read_from_bytes_and_zeros_are_none() {
    let mut limits = Limits::default();
    limits.read_points(&mut Choices::new(&[]));
    assert!(!limits.are_there());
    let mut limits = Limits { errors: Some(1), ..limits };
    // Just what the request spends, and nothing else.
    limits.read_points(&mut Choices::new(&[255, 0, 3, 255]));
    assert_eq!((limits.budget(40, 1, 1), limits.errors), (Budget { points: 40, ..Budget::UNLIMITED }, None));
}

#[test]
fn limits_are_read_from_bytes_and_zeros_are_none() {
    assert!(!Limits::read(&mut Choices::new(&[])).are_there());
    let limits = Limits::read(&mut Choices::new(&[4, 0, 3]));
    assert_eq!(limits.halt, Some(Halt::Event(0)));
    let errors = Limits::read(&mut Choices::new(&[1, 5]));
    assert_eq!((errors.errors, errors.halt), (Some(5), None));
}
