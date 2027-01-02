//! What stands between the server and the schema: who is let in, the context of a request,
//! what a request may use, what the log says of it, and what an error says besides its message.

use std::collections::HashMap;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use manifold::server::http::request::Parts;
use manifold::server::http::{HeaderValue, Response, StatusCode, header};
use manifold::server::{Admission, Body, Close, Endpoint, Gate, Handler, HandlerBuilder, plain};
use manifold::{Budget, Context, ErrorKind, Id, Observer, Reply, Resource, Schema, Span, Value, Work, WorkKind};

use crate::loaders::{AuthorById, BookById, BooksByAuthor, LoansByReader, ReaderById, ReviewsByBook};
use crate::rules::Viewer;
use crate::schema::{self, Mutation, Problem, Query, Reader, Subscription};
use crate::store::{Store, Tables};

/// A handler for the library, with what one request may use. Fails if something is wrong with
/// the schema, or if a request would lack something that one of its resolvers or rules takes.
pub fn library(store: Store, shelf: Shelf) -> Result<HandlerBuilder<App>, Box<dyn Error>> {
    let mut b = Schema::builder();
    schema::register(&mut b);
    let service = b.build()?.serve().query(Query).mutation(Mutation).subscription(Subscription).build()?;
    let app = App::new(store, shelf);
    // Asked of the context that a request is given, with the viewer in it. A request that
    // selects a field whose resolver takes what is not there would panic, and so with a rule.
    let lacking = service.lacking(&app.context(None));
    if !lacking.is_empty() {
        return Err(lacking.join("\n").into());
    }
    let endpoint = Endpoint::new(service).error_extensions(|error| {
        let code = match error.kind {
            ErrorKind::Cut => "CUT_SHORT",
            _ => error.source::<Problem>()?.code(),
        };
        Some([("code", code)].into())
    });
    let budget = Budget { points: 1_000, objects: 10_000, bytes: 1 << 20, errors: 50 };
    Ok(Handler::builder(endpoint).gate(app).budget(budget).time(Duration::from_secs(2)).body(64 << 10))
}

/// The library of the example, with its books.
pub fn sample() -> Result<HandlerBuilder<App>, Box<dyn Error>> {
    library(Store::new(Tables::sample()), Shelf::new(Tables::sample_shelf(), Duration::from_millis(5)))
}

/// What requests share, and who sends them.
pub struct App {
    pub store: Arc<Store>,
    context: Context,
}

impl App {
    fn new(store: Store, shelf: Shelf) -> App {
        let store = Arc::new(store);
        let context = Context::new()
            .with(AuthorById(store.clone()))
            .with(BookById(store.clone()))
            .with(BooksByAuthor(store.clone()))
            .with(LoansByReader(store.clone()))
            .with(ReaderById(store.clone()))
            .with(ReviewsByBook(store.clone()))
            .with(store.clone())
            .with(shelf);
        App { store, context }
    }

    /// The context of a request that `viewer` sent.
    pub fn context(&self, viewer: Option<Arc<Reader>>) -> Context {
        self.context.clone().with(Viewer(viewer))
    }

    /// Lets in whoever says nothing of who they are, and a reader who does. `None` if
    /// `authorization` names no reader. This is no way to do it: whoever knows an id is that
    /// reader.
    fn admission(&self, authorization: Option<&str>) -> Option<Admission> {
        let viewer = match authorization {
            Some(authorization) => Some(self.store.read().reader(&authorization.strip_prefix("Bearer ")?.into())?.clone()),
            None => None,
        };
        let times = Times { reader: called(viewer.as_deref()).to_owned() };
        Some(Admission::new(self.context(viewer)).observer(Arc::new(times)))
    }
}

/// What the log calls whoever is asking.
fn called(viewer: Option<&Reader>) -> &str {
    viewer.map_or("nobody", |reader| &reader.id.0)
}

impl Gate for App {
    async fn admit(&self, head: &Parts) -> Result<Admission, Response<Body>> {
        // One that is not text names nobody.
        let authorization = head.headers.get(header::AUTHORIZATION).map(|value| value.to_str().unwrap_or_default());
        self.admission(authorization).ok_or_else(|| {
            let mut refusal = plain(StatusCode::UNAUTHORIZED, "no reader is known by this `Authorization`");
            refusal.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            refusal
        })
    }

    /// A browser sets no headers on a WebSocket, so a page says who it is in the payload, as
    /// `{ "authorization": "Bearer reader-2" }`. Without that the headers are gone by.
    async fn admit_socket(&self, head: &Parts, payload: &Value) -> Result<Admission, Close> {
        match payload.get("authorization") {
            Some(authorization) => self.admission(Some(authorization.as_str().unwrap_or_default())).ok_or_else(Close::forbidden),
            None => self.admit(head).await.map_err(|_| Close::forbidden()),
        }
    }

    /// Writes a line of the log. Who is asking is read back from the context of the request.
    fn replied(&self, context: &Context, reply: &Reply) {
        let reader = called(context.get::<Viewer>().and_then(|viewer| viewer.0.as_deref()));
        match reply {
            Reply::Answered(response) => {
                let cut = response.cut.map(|cut| format!(", cut short: {cut:?}")).unwrap_or_default();
                eprintln!("{reader}: points: {}, errors: {}{cut}", response.spent, response.errors.len() + response.unlisted);
            }
            Reply::Refused(refusal) => eprintln!("{reader}: refused at {:?}, errors: {}", refusal.step, refusal.errors.len()),
        }
    }
}

/// Writes a line of the log for each operation of a reader and for each call of a loader, when it has
/// ended: how long it took.
struct Times {
    reader: String,
}

impl Observer for Times {
    fn work(&self, work: Work<'_>) -> Option<Arc<dyn Span + '_>> {
        let what = match work.kind {
            WorkKind::Operation => work.name.to_owned(),
            WorkKind::Batch => format!("{}, keys: {}", work.name, work.size),
            // A resolver that waits is told of as well, and is not followed here.
            _ => return None,
        };
        Some(Arc::new(Timed { reader: &self.reader, what, start: Instant::now() }))
    }
}

/// Work that goes on. It is dropped when it has ended.
struct Timed<'a> {
    reader: &'a str,
    what: String,
    start: Instant,
}

impl Span for Timed<'_> {}

impl Drop for Timed<'_> {
    fn drop(&mut self) {
        eprintln!("{}: {}, time: {:.1?}", self.reader, self.what, self.start.elapsed());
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
        tokio::time::sleep(self.walk).await;
        copies
    }
}
