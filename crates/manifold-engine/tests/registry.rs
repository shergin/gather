//! The batchers of a scope: one of each type, made on first use, lent until the scope ends.
//! Under Miri the tests with threads also look for data races.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Barrier};

use common::*;
use manifold_engine::*;

struct Root;

/// What the batchers of a test tell it.
#[derive(Clone, Default)]
struct Record {
    /// The number of every batcher made, in that order.
    made: Log,
    /// The number of every batcher that was asked to release, whether it held work or not.
    asked: Log,
    drops: Drops,
}

impl Record {
    /// Every pass asked each batcher once, in the order in which they were made.
    #[track_caller]
    fn assert_passes(&self) {
        let (made, asked) = (self.made.get(), self.asked.get());
        assert!(!asked.is_empty() && asked.chunks(made.len()).all(|pass| pass == made), "made {made:?}, asked {asked:?}");
    }
}

/// A type of batcher for every `N`. What it holds is one bit, and it starts nothing.
struct Numbered<const N: i64> {
    held: AtomicBool,
    record: Record,
    _token: Token,
}

impl<const N: i64> Numbered<N> {
    fn new(record: &Record) -> Self {
        record.made.push(N);
        Numbered { held: AtomicBool::new(false), record: record.clone(), _token: record.drops.token() }
    }

    fn hold(&self) {
        self.held.store(true, SeqCst);
    }
}

impl<const N: i64> Batcher for Numbered<N> {
    fn waiting(&self) -> usize {
        usize::from(self.held.load(SeqCst))
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        self.record.asked.push(N);
        let found: &'s Self = scope.batcher(|| panic!("batcher {N} was made before"));
        assert!(std::ptr::eq(self, found));
        self.held.swap(false, SeqCst)
    }
}

/// What a kernel does with its frame.
type Start = Box<dyn for<'d, 's> Fn(&mut Frame<'d, 's>, FieldCx<'s>) + Send + Sync>;

/// `{ f0 f1 .. }`, one field per kernel.
fn fields<const N: usize>(kernels: [Start; N]) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    for (index, start) in kernels.into_iter().enumerate() {
        schema.effect(query, &format!("f{index}"), Ty::INT, effect(start));
    }
    (schema.build(), query)
}

/// A kernel that calls `f` and writes 1.
fn once(f: impl for<'s> Fn(&Frame<'_, 's>, FieldCx<'s>) + Send + Sync + 'static) -> Start {
    Box::new(move |frame, cx| {
        f(frame, cx);
        let _ = frame.at(0).leaf(|s| s.int(1));
    })
}

/// The one batcher is found from a kernel, a scope, a task before and after it waited, what
/// the task reports to, and a release. Others were made around it.
#[test]
fn every_way_to_a_batcher_leads_to_the_same_one() {
    let (record, gate) = (Record::default(), Gate::new());
    let (keep, wait) = (record.clone(), gate.clone());
    let kernel: Start = Box::new(move |frame, cx| {
        fn found<'s>(cx: FieldCx<'s>) -> &'s Numbered<2> {
            cx.batcher(|| panic!("it was made before"))
        }
        cx.batcher(|| Numbered::<1>::new(&keep));
        let made: &Numbered<2> = cx.batcher(|| Numbered::new(&keep));
        cx.batcher(|| Numbered::<3>::new(&keep)).hold();
        let from_scope: &Numbered<2> = frame.scope().batcher(|| panic!("it was made before"));
        assert!(std::ptr::eq(made, found(cx)));
        assert!(std::ptr::eq(made, from_scope));
        let (gate, keep) = (wait.clone(), keep.clone());
        let task = async move {
            assert!(std::ptr::eq(made, found(cx)));
            gate.wait(0).await;
            cx.batcher(|| Numbered::<4>::new(&keep));
            found(cx)
        };
        frame.once(task, move |frame, late| {
            let last: &Numbered<2> = frame.scope().batcher(|| panic!("it was made before"));
            assert!(std::ptr::eq(made, late) && std::ptr::eq(made, last));
            let _ = frame.at(0).leaf(|s| s.int(1));
        });
    });
    let (ready, query) = fields([kernel]);
    let mut request = Stepped::new(ready.execute(query, &Root, Request::default()));
    request.expect_parked();
    assert_eq!(record.made.get(), [1, 2, 3]);
    gate.open(0);
    check(&request.expect_done(), r#"{"f0":1}"#, &[]);
    assert_eq!(record.made.get(), [1, 2, 3, 4]);
}

/// Batchers are asked in the order they were made, whatever order they are used in.
#[test]
fn batchers_are_released_in_the_order_they_were_made() {
    let record = Record::default();
    let (first, second) = (record.clone(), record.clone());
    let (ready, query) = fields([
        once(move |_, cx| {
            cx.batcher(|| Numbered::<3>::new(&first));
            cx.batcher(|| Numbered::<1>::new(&first));
        }),
        once(move |_, cx| {
            cx.batcher(|| Numbered::<2>::new(&second)).hold();
            cx.batcher(|| Numbered::<1>::new(&second)).hold();
            cx.batcher(|| Numbered::<3>::new(&second)).hold();
        }),
    ]);
    check(&ready.run(query, &Root), r#"{"f0":1,"f1":1}"#, &[]);
    assert_eq!(record.made.get(), [3, 1, 2]);
    record.assert_passes();
}

/// Its release makes a `Numbered<9>` that holds work.
struct Maker(Record, AtomicBool);

impl Batcher for Maker {
    fn waiting(&self) -> usize {
        usize::from(!self.1.load(SeqCst))
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        self.0.asked.push(0);
        if self.1.swap(true, SeqCst) {
            return false;
        }
        scope.batcher(|| Numbered::<9>::new(&self.0)).hold();
        true
    }
}

/// What a release makes is at the end of the pass that is under way.
#[test]
fn a_batcher_made_by_a_release_is_released_in_the_same_pass() {
    let record = Record::default();
    let keep = record.clone();
    let (ready, query) = fields([once(move |_, cx| {
        cx.batcher(|| Maker(keep.clone(), AtomicBool::new(false)));
        cx.batcher(|| Numbered::<1>::new(&keep));
    })]);
    check(&ready.run(query, &Root), r#"{"f0":1}"#, &[]);
    assert_eq!(record.asked.get()[..3], [0, 1, 9]);
}

/// `make` failed: nothing was kept, and the next one who asks makes the batcher.
#[test]
fn a_batcher_that_could_not_be_made_is_made_by_the_next() {
    let record = Record::default();
    let keep = record.clone();
    let (ready, query) = fields([once(move |_, cx| {
        cx.batcher(|| Numbered::<1>::new(&keep));
        let failed = catch_unwind(AssertUnwindSafe(|| _ = cx.batcher::<Numbered<2>>(|| panic!("on purpose"))));
        assert!(failed.is_err());
        cx.batcher(|| Numbered::<3>::new(&keep));
        cx.batcher(|| Numbered::<2>::new(&keep));
    })]);
    check(&ready.run(query, &Root), r#"{"f0":1}"#, &[]);
    assert_eq!(record.made.get(), [1, 3, 2]);
}

// ---- Several threads ----------------------------------------------------------------------

const THREADS: usize = 4;
const ROUNDS: usize = if cfg!(miri) { 2 } else { 300 };

/// The batcher of a type that is only known by its number, as an address to compare.
type Find = for<'s> fn(FieldCx<'s>, &Record) -> usize;

fn find<const N: i64>(cx: FieldCx<'_>, record: &Record) -> usize {
    let batcher: &Numbered<N> = cx.batcher(|| Numbered::new(record));
    batcher.hold();
    std::ptr::from_ref(batcher).addr()
}

const FIND: [Find; THREADS] = [find::<0>, find::<1>, find::<2>, find::<3>];

/// Runs `THREADS` threads that look for a batcher at the same time, each `looks` times: look
/// `n` of thread `t` is for the type `of(t, n)`.
fn race(looks: usize, of: fn(usize, usize) -> usize) -> Record {
    let record = Record::default();
    let keep = record.clone();
    let (ready, query) = fields([once(move |_, cx| {
        let (start, record) = (Barrier::new(THREADS), &keep);
        let found: Vec<Vec<(usize, usize)>> = std::thread::scope(|scope| {
            let look = |thread| {
                let start = &start;
                move || {
                    start.wait();
                    (0..looks).map(|look| of(thread, look)).map(|ty| (ty, FIND[ty](cx, record))).collect()
                }
            };
            let threads: Vec<_> = (0..THREADS).map(|thread| scope.spawn(look(thread))).collect();
            threads.into_iter().map(|thread| thread.join().unwrap()).collect()
        });
        // Afterwards the scope has the batchers that the threads were given.
        for (ty, address) in found.into_iter().flatten() {
            assert_eq!(address, FIND[ty](cx, record), "two batchers of type {ty}");
        }
    })]);
    check(&ready.run(query, &Root), r#"{"f0":1}"#, &[]);
    record
}

#[test]
fn threads_that_ask_for_one_type_at_once_make_one_batcher() {
    for _ in 0..ROUNDS {
        let record = race(1, |_, _| 2);
        assert_eq!(record.made.get(), [2]);
        assert_eq!(record.drops.get(), [1]);
    }
}

/// Every thread gets its own type, also if another thread put a batcher where it was about
/// to put its own.
#[test]
fn threads_that_ask_for_different_types_at_once_each_get_their_own() {
    for _ in 0..ROUNDS {
        let record = race(1, |thread, _| thread);
        assert_eq!(record.made.get().len(), THREADS);
        record.assert_passes();
        assert_eq!(record.drops.get(), [1; THREADS]);
    }
}

/// Every thread asks for every type, each beginning with another one.
#[test]
fn threads_that_ask_for_all_types_at_once_agree() {
    for _ in 0..ROUNDS {
        let record = race(THREADS, |thread, look| (thread + look) % THREADS);
        assert_eq!(record.made.get().len(), THREADS);
        record.assert_passes();
        assert_eq!(record.drops.get(), [1; THREADS]);
    }
}

// ---- One set per scope --------------------------------------------------------------------

/// Two root fields that use the same type of batcher, and a count of its instances. The
/// second field notes which of them were gone when it started.
fn two_fields(record: &Record) -> (Ready, Pos, Arc<AtomicUsize>) {
    let gone = Arc::new(AtomicUsize::new(0));
    let (first, second, count) = (record.clone(), record.clone(), gone.clone());
    let (ready, query) = fields([
        once(move |_, cx| cx.batcher(|| Numbered::<1>::new(&first)).hold()),
        once(move |_, cx| {
            count.store(second.drops.get().iter().sum::<u32>() as usize, SeqCst);
            cx.batcher(|| Numbered::<1>::new(&second)).hold();
        }),
    ]);
    (ready, query, gone)
}

#[test]
fn every_request_has_batchers_of_its_own() {
    let record = Record::default();
    let (ready, query, _) = two_fields(&record);
    for requests in 1..=2 {
        check(&ready.run(query, &Root), r#"{"f0":1,"f1":1}"#, &[]);
        assert_eq!(record.drops.get(), vec![1; requests]);
    }
}

/// Every root field of a mutation is a scope, which has ended when the next one starts.
#[test]
fn every_root_field_of_a_mutation_has_batchers_of_its_own() {
    let record = Record::default();
    let (ready, query, gone) = two_fields(&record);
    check(&block_on(ready.execute_serial(query, &Root, Request::default())), r#"{"f0":1,"f1":1}"#, &[]);
    assert_eq!(record.drops.get(), [1, 1]);
    assert_eq!(gone.load(SeqCst), 1, "the first field's batcher outlived it");
}

/// Batchers live as long as the scope, and are dropped once each: when the request has
/// answered, or when it is dropped with a task that borrows them.
#[test]
fn batchers_are_dropped_once_when_the_scope_ends() {
    for finish in [false, true] {
        let (record, gate) = (Record::default(), Gate::new());
        let (keep, wait) = (record.clone(), gate.clone());
        let kernel: Start = Box::new(move |frame, cx| {
            cx.batcher(|| Numbered::<1>::new(&keep));
            let lent = cx.batcher(|| Numbered::<2>::new(&keep));
            cx.batcher(|| Numbered::<3>::new(&keep));
            let gate = wait.clone();
            let task = async move {
                gate.wait(0).await;
                lent.hold();
            };
            frame.once(task, |frame, ()| drop(frame.at(0).leaf(|s| s.int(1))));
        });
        let (ready, query) = fields([kernel]);
        let mut request = Stepped::new(ready.execute(query, &Root, Request::default()));
        request.expect_parked();
        assert_eq!(record.drops.get(), [0; 3]);
        if finish {
            gate.open(0);
            check(&request.expect_done(), r#"{"f0":1}"#, &[]);
        }
        drop(request);
        assert_eq!(record.drops.get(), [1; 3]);
    }
}
