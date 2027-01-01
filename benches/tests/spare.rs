//! What a thread keeps from one request for the next, in allocator calls and bytes: that it
//! saves calls, and that it stays small. That nothing of a request shows in the next one is
//! tested in `crates/manifold-engine/tests/spare.rs`.

// `GlobalAlloc` is an unsafe trait.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::task::{Context as TaskContext, Poll, Waker};

use manifold_engine::*;

// ---- Counting ---------------------------------------------------------------------------

thread_local! {
    /// Of this thread: allocator calls, and bytes allocated less bytes freed.
    static CALLS: Cell<u64> = const { Cell::new(0) };
    static HELD: Cell<i64> = const { Cell::new(0) };
}

struct Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

fn note(calls: u64, bytes: i64) {
    CALLS.set(CALLS.get() + calls);
    HELD.set(HELD.get() + bytes);
}

// SAFETY: every call is forwarded unchanged to `System`. The counters are thread locals
// without a destructor or a lazy start, so using them allocates nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(1, layout.size() as i64);
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        note(1, layout.size() as i64);
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        note(1, size as i64 - layout.size() as i64);
        unsafe { System.realloc(ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        note(0, -(layout.size() as i64));
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// The allocator calls that `f` makes on this thread.
fn calls(f: impl FnOnce()) -> u64 {
    let before = CALLS.get();
    f();
    CALLS.get() - before
}

/// The bytes that `f` leaves allocated on this thread.
fn held(f: impl FnOnce()) -> i64 {
    let before = HELD.get();
    f();
    HELD.get() - before
}

/// Runs `f` on a thread that has nothing kept.
fn fresh<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| scope.spawn(f).join().unwrap())
}

// ---- A request --------------------------------------------------------------------------

/// Its items, by id.
struct Root(Vec<i64>);

struct Items;

impl PureKernel for Items {
    fn row_type(&self) -> RowType {
        RowType::of::<Root>()
    }
    fn child_type(&self) -> Option<RowType> {
        Some(RowType::of::<i64>())
    }
    fn resolve<'a>(&self, row: Row<'a>, _: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        out.list(|items| items.extend(&row.get::<Root>().0))
    }
}

/// The id, by one future for all items, which is still pending when the request's first poll
/// returns: a future is polled twice when it starts.
struct Id;

impl EffectKernel for Id {
    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, _: FieldCx<'s>) {
        let mut left = 2;
        let once = poll_fn(move |cx| {
            if left == 0 {
                return Poll::Ready(());
            }
            left -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        });
        frame.once(once, |frame, ()| {
            for row in 0..frame.len() {
                let id = *frame.row(row).get::<i64>();
                let _ = frame.at(row).leaf(|s| s.int(id));
            }
        });
    }
}

/// `{ items { id … } }`, with `fields` ids for each item.
struct Form {
    kernels: KernelSet,
    plan: Plan,
    query: Pos,
}

impl Form {
    fn new(fields: usize) -> Form {
        let (mut kernels, mut plan) = (KernelSet::new(), PlanBuilder::new());
        let (query, item) = (plan.position(ObjectId(0), RowType::of::<Root>()), plan.position(ObjectId(1), RowType::of::<i64>()));
        let (items, id) = (kernels.pure(Items), kernels.effect(Id));
        plan.field(&kernels, query, "items", Ty::OBJECT.list(), items).child(item);
        for number in 0..fields {
            plan.field(&kernels, item, &format!("id{number}"), Ty::INT, id);
        }
        Form { plan: plan.build(), kernels, query }
    }

    fn start<'a>(&'a self, root: &'a Root) -> Pin<Box<impl Future<Output = Response> + 'a>> {
        Box::pin(execute(&self.kernels, &self.plan, self.query, root, Request::default()))
    }

    fn run(&self, root: &Root) {
        drop(finish(self.start(root)));
    }
}

fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())) {
            return value;
        }
    }
}

fn root(items: i64) -> Root {
    Root((0..items).collect())
}

// ---- Tests ------------------------------------------------------------------------------

/// The first request of a thread allocates what the ones after it find.
#[test]
fn a_thread_allocates_less_after_its_first_request() {
    let (form, few) = (Form::new(2), root(3));
    let run = || calls(|| form.run(&few));
    let counts = || fresh(|| [run(), run(), run(), run()]);
    let [first, second, third, fourth] = counts();
    // Rows, slots, frames, waiting, encoded, dirty and what else the scope works in.
    assert!(second + 6 <= first, "{first} calls, then {second}");
    assert_eq!([third, fourth], [second; 2]);
    assert_eq!(counts(), [first, second, second, second], "another thread starts with nothing");
}

/// What one plan leaves is used by another.
#[test]
fn a_request_of_another_plan_finds_what_was_kept() {
    let (small, wide, few) = (Form::new(1), Form::new(12), root(3));
    let cold = fresh(|| calls(|| small.run(&few)));
    let after = fresh(|| {
        wide.run(&few);
        calls(|| small.run(&few))
    });
    let again = fresh(|| {
        small.run(&few);
        calls(|| small.run(&few))
    });
    assert_eq!(after, again);
    assert!(after + 6 <= cold, "{cold} calls, then {after}");
}

/// The most one set of vectors may come to, and how many a thread keeps.
const SET: i64 = 24 << 10;
const SETS: i64 = 8;

/// A request with very many objects leaves the thread as little as any.
#[test]
fn a_large_request_leaves_no_large_memory() {
    let (form, few, many) = (Form::new(4), root(3), root(50_000));
    fresh(|| {
        let mut most = 0;
        let kept = held(|| {
            let before = HELD.get();
            let mut request = form.start(&many);
            assert!(request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())).is_pending());
            most = HELD.get() - before;
            drop(finish(request));
        });
        assert!(most > 4 << 20, "the request itself held {most} bytes");
        assert!((0..=SET).contains(&kept), "{kept} bytes are kept");
        let kept = kept + held(|| form.run(&few));
        assert!((0..=SET).contains(&kept), "{kept} bytes are kept after a small one");
    });
}

/// However many requests were in flight together, and as large as is still kept.
#[test]
fn a_thread_keeps_a_few_sets_at_most() {
    let form = Form::new(4);
    // From requests that are all kept whole to ones of which nothing is.
    for items in [3, 25, 100, 1000] {
        let root = root(items);
        let kept = |requests: usize| {
            fresh(|| {
                held(|| {
                    let mut requests: Vec<_> = (0..requests).map(|_| form.start(&root)).collect();
                    for request in &mut requests {
                        assert!(request.as_mut().poll(&mut TaskContext::from_waker(Waker::noop())).is_pending());
                    }
                    requests.into_iter().for_each(|request| drop(finish(request)));
                })
            })
        };
        assert!(kept(1) > 0, "a small set is kept");
        assert_eq!(kept(40), kept(SETS as usize), "{items} items");
        assert!(kept(40) <= SETS * SET);
    }
}
