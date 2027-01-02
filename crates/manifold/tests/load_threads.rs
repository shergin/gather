//! `get` futures polled on other threads. A resolver future is `Send`, so it may hand what it
//! awaits to any thread; what it reaches there is shared with the driver. Under Miri these tests also
//! look for data races.

mod kit;

use std::pin::Pin;
use std::sync::Arc;
use std::task::{self, Poll};

use kit::*;
use manifold::*;

/// Polls all its unfinished futures at once, each on a thread of its own.
struct AtOnce<F: Future, const N: usize>([(F, Option<F::Output>); N]);

fn at_once<F: Future, const N: usize>(futures: [F; N]) -> AtOnce<F, N> {
    AtOnce(futures.map(|future| (future, None)))
}

impl<F, const N: usize> Future for AtOnce<F, N>
where
    F: Future<Output: Send + Unpin> + Send + Unpin,
{
    type Output = [F::Output; N];
    fn poll(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<[F::Output; N]> {
        let waker = cx.waker();
        std::thread::scope(|scope| {
            for (future, output) in self.0.iter_mut().filter(|(_, output)| output.is_none()) {
                scope.spawn(move || {
                    if let Poll::Ready(value) = Pin::new(future).poll(&mut task::Context::from_waker(waker)) {
                        *output = Some(value);
                    }
                });
            }
        });
        if self.0.iter().any(|(_, output)| output.is_none()) {
            return Poll::Pending;
        }
        Poll::Ready(self.0.each_mut().map(|(_, output)| output.take().expect("every future is ready")))
    }
}

struct Row {
    id: i64,
    gate: Arc<Gate>,
}

struct Root(Vec<Row>);

fn rows(ids: impl IntoIterator<Item = i64>, gate: &Arc<Gate>) -> Root {
    Root(ids.into_iter().map(|id| Row { id, gate: gate.clone() }).collect())
}

/// `{ rows { <fields> } }`
fn rows_plan(fields: impl FnOnce(&mut OperationBuilder, At<Row>)) -> Op<Root> {
    let mut b = Operation::builder();
    let (query, row) = (b.position::<Root>(), b.position::<Row>());
    b.field(query, "rows", row.list(), by_ref(|r: &Root| &r.0[..]));
    fields(&mut b, row);
    Op::new(b, query)
}

async fn name_from_elsewhere(row: &Row, users: Lookup<'_, UserById>) -> Result<Option<String>, Failure> {
    Ok(Elsewhere(users.get(row.id)).await?.map(|user| user.name.clone()))
}

#[test]
fn a_get_polled_on_other_threads() {
    let op = rows_plan(|b, row| {
        b.field(row, "name", Ty::STRING, name_from_elsewhere);
    });
    let users = UserById::default();
    let calls = users.calls.clone();
    let response = op.run_with(&rows([1, 0, 2, -1, 1], &Arc::default()), &Context::new().with(users));
    let expected = r#"{"rows":[{"name":"u1"},{"name":null},{"name":"u2"},{"name":null},{"name":"u1"}]}"#;
    check(&response, expected, &[r#"lookup of -1 failed @ ["rows",3,"name"]"#]);
    assert_eq!(calls.get(), [[1, 0, 2, -1]]);
}

/// The same next to other work: rows of the same loader, and futures that are parked. The
/// values are borrowed across calls.
#[test]
fn a_get_polled_on_other_threads_next_to_other_work() {
    async fn chain(row: &Row, users: Lookup<'_, UserById>) -> Result<String, Failure> {
        let first = Elsewhere(users.get(row.id)).await?.unwrap();
        row.gate.wait(row.id).await;
        let second = Elsewhere(users.get(first.id + 10)).await?.unwrap();
        let again = Elsewhere(users.get(row.id)).await?.unwrap();
        assert!(std::ptr::eq(first, again));
        Ok(format!("{} {}", first.name, second.name))
    }
    async fn wait(row: &Row) -> i64 {
        row.gate.wait(row.id).await;
        row.id
    }
    let op = rows_plan(|b, row| {
        let user = b.position::<User>();
        b.field(row, "chain", Ty::STRING, chain);
        b.field(row, "wait", Ty::INT, wait);
        b.field(row, "user", user.object(), |row: &Row, users: Lookup<UserById>| users.load(row.id + 1));
        b.field(user, "name", Ty::STRING, user_name);
        b.field(user, "hello", Ty::STRING, hello);
    });
    let (gate, users) = (Arc::<Gate>::default(), UserById::default());
    let calls = users.calls.clone();
    let data = Context::new().with(users).with(Ran::default());
    let root = rows(1..4, &gate);
    let mut task = op.task(&root, &data);
    for row in [2, 1, 3] {
        task.expect_parked();
        gate.open(row);
    }
    let row = |id| {
        let next = id + 1;
        format!(r#"{{"chain":"u{id} u{}","wait":{id},"user":{{"name":"u{next}","hello":"hi {next}"}}}}"#, id + 10)
    };
    check(&task.expect_done(), &format!(r#"{{"rows":[{},{},{}]}}"#, row(1), row(2), row(3)), &[]);
    // Both forms file their keys at once, so they are in the order of the fields.
    assert_eq!(calls.get(), [vec![1, 2, 3, 4], vec![12], vec![11], vec![13]]);
}

/// Several threads ask one loader at the same time. On the first row's first poll they
/// also race to make its queue.
#[test]
fn gets_polled_on_several_threads_at_once() {
    async fn sum(row: &Row, users: Lookup<'_, UserById>) -> Result<i64, Failure> {
        let ids = [0, 1, 2].map(|n| users.get(row.id * 10 + n));
        let mut sum = 0;
        for user in at_once(ids).await {
            sum += user?.unwrap().id;
        }
        Ok(sum)
    }
    let op = rows_plan(|b, row| {
        b.field(row, "sum", Ty::INT, sum);
    });
    let users = UserById::default();
    let calls = users.calls.clone();
    let response = op.run_with(&rows([1, 2], &Arc::default()), &Context::new().with(users));
    check(&response, r#"{"rows":[{"sum":33},{"sum":63}]}"#, &[]);
    // One call, in whatever order the threads asked.
    assert_eq!(calls.get().len(), 1);
    assert_eq!(sorted(calls.flat()), [10, 11, 12, 20, 21, 22]);
}

/// The shared state of two loaders, made at the same time.
#[test]
fn two_loaders_first_used_on_two_threads_at_once() {
    #[derive(Default)]
    struct Double;
    impl Loader for Double {
        type Key = i64;
        type Value = i64;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<i64>> {
            keys.iter().map(|key| Loaded::Found(key * 2)).collect()
        }
    }
    type Asked<'a> = Pin<Box<dyn Future<Output = i64> + Send + 'a>>;
    async fn sum(row: &Row, users: Lookup<'_, UserById>, doubles: Lookup<'_, Double>) -> i64 {
        let user: Asked<'_> = Box::pin(async { users.get(row.id).await.unwrap().unwrap().id });
        let double: Asked<'_> = Box::pin(async { *doubles.get(row.id).await.unwrap().unwrap() });
        at_once([user, double]).await.iter().sum()
    }
    let op = rows_plan(|b, row| {
        b.field(row, "sum", Ty::INT, sum);
    });
    let data = Context::new().with(UserById::default()).with(Double);
    check(&op.run_with(&rows([1, 2], &Arc::default()), &data), r#"{"rows":[{"sum":3},{"sum":6}]}"#, &[]);
}

/// The request itself, polled on a new thread every time and dropped on the first one.
#[test]
fn a_request_polled_on_other_threads() {
    let op = rows_plan(|b, row| {
        let user = b.position::<User>();
        b.field(row, "name", Ty::STRING, name_from_elsewhere);
        b.field(row, "user", user.object(), |row: &Row, users: Lookup<UserById>| users.load(row.id));
        b.field(user, "hello", Ty::STRING, hello);
    });
    let gate = Arc::<Gate>::default();
    let data = Context::new().with(UserById { gate: Some(gate.clone()), ..UserById::default() }).with(Ran::default());
    // Dropped while its loader's call is out.
    let root = rows([1, 2], &gate);
    let start = || Stepped::new(Elsewhere(Box::pin(op.start(&root, Request::new(&data)))));
    let mut task = start();
    task.expect_parked();
    drop(task);
    let mut task = start();
    task.expect_parked();
    gate.open(1);
    let expected = r#"{"rows":[{"name":"u1","user":{"hello":"hi 1"}},{"name":"u2","user":{"hello":"hi 2"}}]}"#;
    check(&task.expect_done(), expected, &[]);
}

/// One `get` per parent of a frame, all polled on other threads by the one future of a batch.
#[test]
fn a_batch_that_polls_its_gets_on_other_threads() {
    async fn names(rows: Vec<&Row>, users: Lookup<'_, UserById>) -> Vec<Result<String, Failure>> {
        let mut names = Vec::new();
        let first = at_once([0, 1].map(|n| users.get(rows[n].id))).await;
        for user in first {
            names.push(user.map(|user| user.unwrap().name.clone()));
        }
        for row in &rows[2..] {
            names.push(Elsewhere(users.get(row.id)).await.map(|user| user.unwrap().name.clone()));
        }
        names
    }
    let op = rows_plan(|b, row| {
        b.field(row, "name", Ty::STRING, names);
    });
    let users = UserById::default();
    let calls = users.calls.clone();
    // The last row's key is known by then.
    let response = op.run_with(&rows([1, 2, 3, 1], &Arc::default()), &Context::new().with(users));
    check(&response, r#"{"rows":[{"name":"u1"},{"name":"u2"},{"name":"u3"},{"name":"u1"}]}"#, &[]);
    assert_eq!(calls.get().iter().map(Vec::len).collect::<Vec<_>>(), [2, 1]);
}

/// Everything at once: gets polled on other threads, loader calls answered by other threads,
/// rows of the same loader, which takes all keys at once or two at most. A wake-up that is lost hangs
/// the request.
#[test]
fn gets_on_other_threads_and_calls_answered_by_other_threads() {
    struct Remote<const MOST: usize>;
    impl<const MOST: usize> Loader for Remote<MOST> {
        type Key = i64;
        type Value = User;
        const MOST: usize = MOST;
        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            assert!((1..=MOST).contains(&keys.len()));
            let gate = Arc::<Gate>::default();
            let opened = gate.clone();
            let thread = std::thread::spawn(move || opened.open(1));
            gate.wait(1).await;
            thread.join().unwrap();
            keys.iter().map(|&key| find_user(key)).collect()
        }
    }
    async fn chain<const MOST: usize>(row: &Row, users: Lookup<'_, Remote<MOST>>) -> Result<i64, Failure> {
        let mut sum = 0;
        for step in 0..3 {
            for user in at_once([0, 1].map(|n| users.get(row.id + step * 2 + n))).await {
                sum += user?.unwrap().id;
            }
            sum += Elsewhere(users.get(row.id)).await?.unwrap().id;
        }
        Ok(sum)
    }
    fn run<const MOST: usize>() {
        let op = rows_plan(|b, row| {
            let user = b.position::<User>();
            b.field(row, "sum", Ty::INT, chain::<MOST>);
            b.field(row, "user", user.object(), |row: &Row, users: Lookup<Remote<MOST>>| users.load(row.id + 3));
            b.field(user, "hello", Ty::STRING, hello);
        });
        let expected: Vec<String> = (1..4).map(|id| format!(r#"{{"sum":{},"user":{{"hello":"hi {}"}}}}"#, id * 9 + 15, id + 3)).collect();
        for _ in 0..if cfg!(miri) { 2 } else { 100 } {
            let data = Context::new().with(Remote::<MOST>).with(Ran::default());
            let response = op.run_with(&rows(1..4, &Arc::default()), &data);
            check(&response, &format!(r#"{{"rows":[{}]}}"#, expected.join(",")), &[]);
        }
    }
    in_time(run::<{ usize::MAX }>);
    in_time(run::<2>);
}
