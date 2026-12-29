//! Erased rows, and kernels written by hand, which read them.

mod common;

use std::sync::Mutex;

use common::*;
use gather::*;

fn user(id: i64) -> User {
    User { id, name: format!("u{id}") }
}

// ---- Rows -------------------------------------------------------------------------------

#[test]
fn a_row_gives_back_the_reference_it_was_made_from() {
    let ada = user(1);
    let row = Row::of(&ada);
    assert_eq!(row.type_name(), std::any::type_name::<User>());
    assert!(std::ptr::eq(row.get::<User>(), &ada));
}

struct List<T>(Vec<T>);

/// The addresses of the rows that [`Look`] was started on, one list per frame.
struct Seen(Mutex<Vec<Vec<usize>>>);

/// An effect that records where each row of its frame is, read as a `T`.
struct Look<T>(std::marker::PhantomData<fn() -> T>);

impl<T: 'static> EffectKernel for Look<T> {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        let mut addresses = Vec::new();
        for row in 0..frame.len() {
            assert_eq!(frame.row(row).type_name(), std::any::type_name::<T>());
            assert!(std::ptr::eq(frame.row(row).get::<T>(), frame.get::<T>(row)));
            addresses.push(std::ptr::from_ref(frame.get::<T>(row)).addr());
            frame.null(row);
        }
        cx.context::<Seen>().0.lock().unwrap().push(addresses);
    }
}

/// Makes a frame of `items` and checks that its rows are those very objects.
#[track_caller]
fn check_frame<T: Send + Sync + 'static>(items: Vec<T>) {
    let mut b = Builder::new();
    let (query, item) = (b.position::<List<T>>(), b.position::<T>());
    b.field(query, "items", item.list(), by_ref(|list: &List<T>| &list.0));
    b.field(item, "look", Ty::INT, Look::<T>(std::marker::PhantomData));
    let (root, context) = (List(items), Context::new().with(Seen(Mutex::default())));
    let response = run_with(&b.finish(), query, &root, &context, 0);
    let looks = vec![r#"{"look":null}"#; root.0.len()].join(",");
    check(&response, &format!(r#"{{"items":[{looks}]}}"#), &[]);
    let expected: Vec<usize> = root.0.iter().map(|item| std::ptr::from_ref(item).addr()).collect();
    assert_eq!(*context.get::<Seen>().unwrap().0.lock().unwrap(), [expected]);
}

#[test]
fn rows_give_back_each_object() {
    check_frame(vec![user(1), user(2), user(3)]);
    check_frame(vec![user(1)]);
}

/// Rows without a size all have one address, but there is still a number of them.
#[test]
fn rows_of_a_zero_sized_type() {
    #[derive(Debug, PartialEq)]
    struct Unit;

    assert_eq!(Row::of(&Unit).get::<Unit>(), &Unit);
    check_frame(vec![Unit, Unit, Unit]);
}

// ---- Pure kernels written by hand -------------------------------------------------------

struct Team {
    lead: User,
}

struct Query {
    teams: Vec<Team>,
}

/// A leaf: `User::name`.
struct Name;

impl PureKernel for Name {
    fn row_type(&self) -> RowType {
        RowType::of::<User>()
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.leaf(|sink| sink.str(&row.get::<User>().name))
    }
}

/// An object: `Team::lead`.
struct Lead;

impl PureKernel for Lead {
    fn row_type(&self) -> RowType {
        RowType::of::<Team>()
    }

    fn child_type(&self) -> Option<RowType> {
        Some(RowType::of::<User>())
    }

    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.one(&row.get::<Team>().lead)
    }
}

/// A user is written in place, or from a frame if a sibling field is an effect.
#[test]
fn a_leaf_kernel_written_by_hand() {
    for framed in [false, true] {
        let mut b = Builder::new();
        let at = b.position::<User>();
        b.field(at, "name", Ty::STRING, Name);
        if framed {
            b.field(at, "hello", Ty::STRING, hello);
        }
        let (response, frames) = run_counted(&b.finish(), at, &user(1), &Context::new().with(Ran::default()), 0);
        check(&response, if framed { r#"{"name":"u1","hello":"hi 1"}"# } else { r#"{"name":"u1"}"# }, &[]);
        assert_eq!(frames.iter().sum::<usize>(), usize::from(framed));
    }
}

/// The leads lie apart, each in its team, and make one frame.
#[test]
fn an_object_kernel_written_by_hand() {
    for framed in [false, true] {
        let mut b = Builder::new();
        let (query, team, lead) = (b.position::<Query>(), b.position::<Team>(), b.position::<User>());
        b.field(query, "teams", team.list(), by_ref(|q: &Query| &q.teams));
        b.field(team, "lead", lead.object(), Lead);
        b.field(lead, "name", Ty::STRING, Name);
        if framed {
            b.field(lead, "hello", Ty::STRING, hello);
        }
        let (root, ran) = (Query { teams: [1, 2].map(|id| Team { lead: user(id) }).into() }, Ran::default());
        let response = run_with(&b.finish(), query, &root, &Context::new().with(ran.clone()), 0);
        let data = if framed {
            r#"{"teams":[{"lead":{"name":"u1","hello":"hi 1"}},{"lead":{"name":"u2","hello":"hi 2"}}]}"#
        } else {
            r#"{"teams":[{"lead":{"name":"u1"}},{"lead":{"name":"u2"}}]}"#
        };
        check(&response, data, &[]);
        assert_eq!(ran.0.flat(), if framed { vec![1, 2] } else { vec![] });
    }
}
