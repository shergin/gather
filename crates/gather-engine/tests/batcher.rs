//! Batchers: work collected from many frames and released when the request is quiescent.

mod common;

use std::sync::{Arc, Mutex};
use std::task::Poll;

use common::*;
use gather_engine::*;

struct Row {
    id: i64,
}

struct Root {
    left: Vec<Row>,
    right: Vec<Row>,
}

fn root(left: &[i64], right: &[i64]) -> Root {
    let rows = |ids: &[i64]| ids.iter().map(|&id| Row { id }).collect();
    Root { left: rows(left), right: rows(right) }
}

/// What a loader's backend would see, and what its answer waits for.
#[derive(Clone, Default)]
struct Backend {
    calls: Arc<Mutex<Vec<Vec<i64>>>>,
    gate: Option<Arc<Gate>>,
}

impl Backend {
    fn calls(&self) -> Vec<Vec<i64>> {
        self.calls.lock().unwrap().clone()
    }
}

/// Collects keys with the rows that wait for them. Each release is one call.
#[derive(Default)]
struct Loader(Mutex<Vec<(i64, Target, usize)>>);

impl Loader {
    fn ask(&self, key: i64, target: Target, row: usize) {
        self.0.lock().unwrap().push((key, target, row));
    }
}

fn fill(scope: &mut Scope<'_, '_>, waiting: &[(i64, Target, usize)]) {
    for (key, target, row) in waiting {
        let _ = scope.frame(*target).at(*row).leaf(|s| s.str(&format!("u{key}")));
    }
}

impl Batcher for Loader {
    fn waiting(&self) -> bool {
        !self.0.lock().unwrap().is_empty()
    }

    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        let waiting = std::mem::take(&mut *self.0.lock().unwrap());
        if waiting.is_empty() {
            return false;
        }
        let backend: &'s Backend = scope.context();
        backend.calls.lock().unwrap().push(waiting.iter().map(|(key, ..)| *key).collect());
        match &backend.gate {
            None => fill(scope, &waiting),
            Some(gate) => scope.once(gate.wait(0), move |scope, ()| fill(scope, &waiting)),
        }
        true
    }
}

/// Asks for every row at once.
fn ask_now() -> impl EffectKernel {
    effect(|frame, cx| {
        let loader = cx.batcher(Loader::default);
        for row in 0..frame.len() {
            loader.ask(frame.row(row).get::<Row>().id, frame.target(), row);
        }
    })
}

/// Row `id` wakes itself `id` times before it asks.
fn yield_then_ask() -> impl EffectKernel {
    effect(|frame, cx| {
        frame.each(
            |row| {
                let id = row.get::<Row>().id;
                async move {
                    yield_times(id as usize).await;
                    id
                }
            },
            move |frame, row, id| cx.batcher(Loader::default).ask(id, frame.target(), row),
        );
    })
}

/// `{ left { name } right { name } }`: two positions.
fn two_positions(left: impl EffectKernel + 'static, right: impl EffectKernel + 'static) -> (Ready, Pos) {
    let mut schema = Schema::new();
    let query = schema.position::<Root>();
    let (at_left, at_right) = (schema.position::<Row>(), schema.position::<Row>());
    schema.pure(query, "left", Ty::OBJECT.list(), list(|r: &Root| &r.left[..])).child(at_left);
    schema.pure(query, "right", Ty::OBJECT.list(), list(|r: &Root| &r.right[..])).child(at_right);
    schema.effect(at_left, "name", Ty::STRING, left);
    schema.effect(at_right, "name", Ty::STRING, right);
    (schema.finish(), query)
}

#[test]
fn keys_from_two_positions_are_released_together() {
    let (ready, query) = two_positions(ask_now(), ask_now());
    let backend = Backend::default();
    let context = Context::new().with(backend.clone());
    let response = ready.run_with(query, &root(&[1, 2], &[3]), Request::new(&context));
    check(&response, r#"{"left":[{"name":"u1"},{"name":"u2"}],"right":[{"name":"u3"}]}"#, &[]);
    assert_eq!(backend.calls(), [[1, 2, 3]]);
}

#[test]
fn a_released_batch_may_wait_for_its_answer() {
    let (ready, query) = two_positions(ask_now(), ask_now());
    let gate = Gate::new();
    let backend = Backend { gate: Some(gate.clone()), ..Backend::default() };
    let context = Context::new().with(backend.clone());
    let root = root(&[1], &[2]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context)));
    request.expect_parked();
    assert_eq!(backend.calls(), [[1, 2]]);
    gate.open(0);
    check(&request.expect_done(), r#"{"left":[{"name":"u1"}],"right":[{"name":"u2"}]}"#, &[]);
    assert_eq!(backend.calls(), [[1, 2]]);
}

/// A future that woke itself is runnable, so nothing is released before the last has asked.
#[test]
fn futures_that_yield_before_they_ask_make_one_release() {
    let (ready, query) = two_positions(yield_then_ask(), ask_now());
    let backend = Backend::default();
    let context = Context::new().with(backend.clone());
    let root = root(&[0, 1, 2, 4], &[9]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context)));
    let response = loop {
        match request.poll() {
            Poll::Ready(response) => break response,
            Poll::Pending => assert!(request.is_woken(), "a yielding request wakes itself"),
        }
        assert_eq!(backend.calls().len(), 0, "released while a future was runnable");
    };
    let expected = r#"{"left":[{"name":"u0"},{"name":"u1"},{"name":"u2"},{"name":"u4"}],"right":[{"name":"u9"}]}"#;
    check(&response, expected, &[]);
    let mut calls = backend.calls();
    calls.iter_mut().for_each(|keys| keys.sort());
    assert_eq!(calls, [[0, 1, 2, 4, 9]]);
}

/// A key does not wait for an event from outside that another row waits for.
#[test]
fn a_parked_future_does_not_hold_back_a_release() {
    let gate = Gate::new();
    let wait = gate.clone();
    let slow = effect(move |frame, _| {
        let gate = wait.clone();
        frame.once(async move { gate.wait(1).await }, |frame, ()| drop(frame.at(0).leaf(|s| s.str("slow"))));
    });
    let (ready, query) = two_positions(slow, ask_now());
    let backend = Backend::default();
    let context = Context::new().with(backend.clone());
    let root = root(&[1], &[2]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context)));
    request.expect_parked();
    assert_eq!(backend.calls(), [[2]]);
    gate.open(1);
    check(&request.expect_done(), r#"{"left":[{"name":"slow"}],"right":[{"name":"u2"}]}"#, &[]);
}

/// A batcher guards its own state: work may be handed to it on another thread during a poll.
#[test]
fn work_handed_over_on_another_thread_is_released() {
    let ask = effect(|frame, cx| {
        let target = frame.target();
        std::thread::scope(|scope| {
            scope.spawn(move || cx.batcher(Loader::default).ask(5, target, 0));
        });
    });
    let (ready, query) = two_positions(ask, ask_now());
    let backend = Backend { gate: Some(Gate::new()), ..Backend::default() };
    let context = Context::new().with(backend.clone());
    let root = root(&[1], &[]);
    let mut request = Stepped::new(ready.execute(query, &root, Request::new(&context)));
    request.expect_parked();
    assert_eq!(backend.calls(), [[5]]);
    backend.gate.unwrap().open(0);
    check(&request.expect_done(), r#"{"left":[{"name":"u5"}],"right":[]}"#, &[]);
}

/// The same batcher is found from a kernel and from a scope.
#[test]
fn a_scope_finds_the_batcher_a_kernel_made() {
    let ask = effect(|frame, cx| {
        let made = cx.batcher(Loader::default);
        let found = frame.scope().batcher::<Loader>(|| panic!("it exists"));
        assert!(Arc::ptr_eq(&made, &found));
        found.ask(1, frame.target(), 0);
    });
    let (ready, query) = two_positions(ask, ask_now());
    let context = Context::new().with(Backend::default());
    let response = ready.run_with(query, &root(&[1], &[]), Request::new(&context));
    check(&response, r#"{"left":[{"name":"u1"}],"right":[]}"#, &[]);
}

/// A pure field that nothing is stored below runs in the write phase, where nothing is
/// released any more. `FieldCx::batcher` says that it panics there.
#[test]
#[should_panic(expected = "a field the writer computes asked for something that needs the resolve phase")]
fn a_batcher_used_in_the_write_phase_panics() {
    let mut schema = Schema::new();
    let query = schema.position::<Row>();
    schema.effect(query, "stored", Ty::INT, effect_leaf(|r: &Row, s| s.int(r.id)));
    let pure = pure_fn(|_: &Row, cx, out| {
        cx.batcher(Loader::default);
        out.leaf(|s| s.int(1))
    });
    schema.pure(query, "pure", Ty::INT, pure);
    schema.finish().run(query, &Row { id: 1 });
}

/// The same in a plan where nothing is stored.
#[test]
#[should_panic(expected = "a field the writer computes asked for something that needs the resolve phase")]
fn a_batcher_used_in_a_pure_plan_panics() {
    let mut schema = Schema::new();
    let query = schema.position::<Row>();
    let pure = pure_fn(|_: &Row, cx, out| {
        cx.batcher(Loader::default);
        out.leaf(|s| s.int(1))
    });
    schema.pure(query, "pure", Ty::INT, pure);
    schema.finish().run(query, &Row { id: 1 });
}
