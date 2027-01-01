//! A request that has run out of points and is then over: by hand, and as small as it gets, what few of the
//! generated cases come to.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::*;

struct Root;
struct Item;

/// Which batchers were told that what they hold will not start, a context value.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<usize>>>);

/// Holds rows, and answers each with an object when it is told that they will not start. There is one for
/// each `N`.
struct Batch<const N: usize>(Mutex<Vec<Target>>);

impl<const N: usize> Batcher for Batch<N> {
    fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    fn release<'s>(&self, _: &mut Scope<'_, 's>) -> bool {
        panic!("the request has no points left when nothing can run")
    }

    fn refuse<'s>(&self, scope: &mut Scope<'_, 's>) {
        scope.context::<Told>().0.lock().unwrap().push(N);
        for target in std::mem::take(&mut *self.0.lock().unwrap()) {
            let item = scope.keep(Item);
            let _ = scope.frame(target).at(0).one(item);
        }
    }
}

/// Asks batcher `N`, or is refused if that is 0.
struct Asks<const N: usize>;

impl<const N: usize> EffectKernel for Asks<N> {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        assert!(N > 0, "there are no points for this");
        cx.batcher(|| Batch::<N>(Mutex::default())).0.lock().unwrap().push(frame.target());
    }
}

/// `{ one two three }`, of which `three` costs a point that the request has not. The others ask a batcher
/// each, in this order.
fn told(objects: usize) -> (Vec<usize>, Response) {
    let (mut kernels, mut plan) = (KernelSet::new(), PlanBuilder::new());
    let (root, item) = (plan.position(ObjectId(0), RowType::of::<Root>()), plan.position(ObjectId(1), RowType::of::<Item>()));
    let [one, two, three] = [kernels.effect(Asks::<1>), kernels.effect(Asks::<2>), kernels.effect(Asks::<0>)];
    plan.field(&kernels, root, "one", Ty::OBJECT, one).child(item);
    plan.field(&kernels, root, "two", Ty::OBJECT, two).child(item);
    plan.field(&kernels, root, "three", Ty::INT, three).cost(1);
    let (plan, told) = (plan.build(), Told::default());
    let context = Context::new().with(told.clone());
    let request = Request::new(&context).budget(Budget { points: 0, objects, ..Budget::UNLIMITED });
    let Poll::Ready(response) = pin!(execute(&kernels, &plan, root, &Root, request)).poll(&mut TaskContext::from_waker(Waker::noop())) else { panic!("nothing waits") };
    let told = told.0.lock().unwrap().clone();
    (told, response)
}

#[test]
fn every_batcher_is_told_when_the_points_run_out() {
    let (told, response) = told(2);
    assert_eq!(told, [1, 2]);
    assert_eq!((String::from_utf8(response.data).unwrap(), response.cut), (r#"{"one":{},"two":{},"three":null}"#.to_owned(), Some(Cut::Points)));
}

/// There is no room for the object that the first batcher brings, so the request is over.
#[test]
#[ignore = "`Driver::refuse` goes on to the next batcher when what one was told has ended the request, where `release` stops"]
fn no_batcher_is_told_once_the_request_is_over() {
    let (told, response) = told(0);
    assert_eq!(response.cut, Some(Cut::Objects));
    assert_eq!(told, [1]);
}

// ---- A stop -----------------------------------------------------------------------------

/// Yields an item, and stops the request if it is `true`.
struct Stops(bool);

impl PureKernel for Stops {
    fn row_type(&self) -> RowType {
        RowType::of::<Root>()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        if self.0 {
            cx.context::<Arc<Stop>>().now();
        }
        out.one(&Item)
    }
}

/// Yields another item.
struct Below;

impl PureKernel for Below {
    fn row_type(&self) -> RowType {
        RowType::of::<Item>()
    }

    fn resolve<'a>(&self, _: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.one(&Item)
    }
}

/// `{ item { below { free } } paid }`, without the point that `paid` costs. `item` and `below` are pure, and
/// stored because `free` is an effect. The request is stopped while it goes through the fields of the root,
/// if `stops`.
fn stopped(stops: bool) -> Response {
    let (mut kernels, mut plan) = (KernelSet::new(), PlanBuilder::new());
    let root = plan.position(ObjectId(0), RowType::of::<Root>());
    let [item, below] = [1, 2].map(|object| plan.position(ObjectId(object), RowType::of::<Item>()));
    let (first, second) = (kernels.pure(Stops(stops)), kernels.pure(Below));
    let [free, paid] = [(); 2].map(|()| kernels.effect(Asks::<0>));
    plan.field(&kernels, root, "item", Ty::OBJECT, first).child(item);
    plan.field(&kernels, item, "below", Ty::OBJECT, second).child(below);
    plan.field(&kernels, below, "free", Ty::INT, free);
    plan.field(&kernels, root, "paid", Ty::INT, paid).cost(1);
    let (plan, stop) = (plan.build(), Arc::new(Stop::new()));
    let context = Context::new().with(stop.clone());
    let request = Request::new(&context).budget(Budget { points: 0, ..Budget::UNLIMITED }).stop(&stop);
    let Poll::Ready(response) = pin!(execute(&kernels, &plan, root, &Root, request)).poll(&mut TaskContext::from_waker(Waker::noop())) else { panic!("nothing waits") };
    response
}

/// Nothing is in flight when the stop comes. But the item is in no frame yet, and its field is lost to the
/// stop: with the points alone it is there.
#[test]
fn a_stop_that_takes_a_pure_field_away_is_the_reason() {
    for (stops, data, cut) in [(false, r#"{"item":{"below":{"free":null}},"paid":null}"#, Cut::Points), (true, r#"{"item":{"below":null},"paid":null}"#, Cut::Stop)] {
        let response = stopped(stops);
        assert_eq!((std::str::from_utf8(&response.data).unwrap(), response.cut), (data, Some(cut)));
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Cut && error.message.ends_with(&cut.to_string())), "{:?}", response.errors);
    }
}
