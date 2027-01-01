//! What stands between HTTP and the schema: the endpoint, the context of a request, what a
//! request may use, and what an error says besides its message.

use std::collections::HashMap;
use std::error::Error;
use std::future::poll_fn;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};
use std::thread;
use std::time::Duration;

use manifold::{Budget, Context, ErrorKind, Id, Reply, Request, Resource, Schema, Stop, Value};
use manifold_http::{Endpoint, HttpRequest, HttpResponse};

use crate::loaders::{AuthorById, BookById, ReaderById, ReviewsByBook};
use crate::schema::{Mutation, Problem, Query, Reader, Viewer};
use crate::server::block_on;
use crate::store::{Store, Tables};

/// What one request may use.
#[derive(Clone, Copy)]
pub struct Limits {
    pub budget: Budget,
    pub time: Duration,
    /// How long a body may be, in bytes.
    pub body: usize,
}

impl Default for Limits {
    fn default() -> Limits {
        let budget = Budget { points: 1_000, objects: 10_000, bytes: 1 << 20, errors: 50 };
        Limits { budget, time: Duration::from_secs(2), body: 64 << 10 }
    }
}

pub struct App {
    pub endpoint: Endpoint,
    pub store: Arc<Store>,
    pub limits: Limits,
    context: Context,
}

impl App {
    /// Fails if something is wrong with the schema, or if a request would lack something that
    /// one of its resolvers takes.
    pub fn new(store: Store, shelf: Shelf, limits: Limits) -> Result<App, Box<dyn Error>> {
        let mut b = Schema::builder();
        b.register::<Query>();
        b.register::<Mutation>();
        let service = b.build()?.serve().query(Query).mutation(Mutation).build()?;
        let endpoint = Endpoint::new(service).extensions(|error| {
            let code = match error.kind {
                ErrorKind::Cut => "CUT_SHORT",
                _ => error.source::<Problem>()?.code(),
            };
            Some(Value::Object(vec![("code".into(), code.into())]))
        });
        let store = Arc::new(store);
        let context =
            Context::new().with(AuthorById(store.clone())).with(BookById(store.clone())).with(ReaderById(store.clone())).with(ReviewsByBook(store.clone())).with(store.clone()).with(shelf);
        let app = App { endpoint, store, limits, context };
        // Asked of the context that a request is given, with the viewer in it. A request that
        // selects a field whose resolver takes what is not there would panic.
        let lacking = app.endpoint.service().lacking(&app.context(None));
        if lacking.is_empty() { Ok(app) } else { Err(lacking.join("\n").into()) }
    }

    /// The library of the example, with its books.
    pub fn sample() -> Result<App, Box<dyn Error>> {
        App::new(Store::new(Tables::sample()), Shelf::new(Tables::sample_shelf(), Duration::from_millis(5)), Limits::default())
    }

    /// The context of a request that `viewer` sent.
    pub fn context(&self, viewer: Option<Arc<Reader>>) -> Context {
        self.context.clone().with(Viewer(viewer))
    }

    /// The reader that an `Authorization` header names. This is no way to do it: whoever knows
    /// an id is that reader.
    pub fn reader(&self, authorization: &str) -> Option<Arc<Reader>> {
        let id = authorization.strip_prefix("Bearer ")?;
        self.store.read().reader(&id.into()).cloned()
    }

    /// Answers a request on this thread, in the time that it has. The reply is what the
    /// response was written from, if the request got as far as the service.
    pub fn answer(&self, request: HttpRequest<'_>, viewer: Option<Arc<Reader>>) -> (HttpResponse, Option<Reply>) {
        let context = self.context(viewer);
        let stop = Stop::new();
        let engine = Request::new(&context).budget(self.limits.budget).stop(&stop);
        block_on(self.endpoint.answer_with_reply(request, engine), self.limits.time, &stop)
    }
}

/// The shelf, and someone who goes there to count: a back end that takes its time.
pub struct Shelf {
    copies: HashMap<Id, i32>,
    walk: Duration,
}

impl Resource for Shelf {}

impl Shelf {
    pub fn new(copies: HashMap<Id, i32>, walk: Duration) -> Shelf {
        Shelf { copies, walk }
    }

    /// How many copies there are of each book, or `None` for one that is never lent.
    pub async fn count(&self, books: impl Iterator<Item = &Id>) -> Vec<Option<i32>> {
        let copies = books.map(|book| self.copies.get(book).copied()).collect();
        sleep(self.walk).await;
        copies
    }
}

/// Waits for `time`, on a thread of its own.
async fn sleep(time: Duration) {
    /// Whether the time is over, and who waits for that.
    type State = (bool, Option<Waker>);
    let state = Arc::new(Mutex::new(State::default()));
    let timer = state.clone();
    thread::spawn(move || {
        thread::sleep(time);
        let mut state = timer.lock().unwrap();
        state.0 = true;
        if let Some(waker) = state.1.take() {
            waker.wake();
        }
    });
    poll_fn(|cx| {
        let mut state = state.lock().unwrap();
        state.1 = Some(cx.waker().clone());
        if state.0 { Poll::Ready(()) } else { Poll::Pending }
    })
    .await
}
