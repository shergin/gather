//! Loads as data.
//!
//! A resolver that needs a keyed lookup returns a [`Load`], which is only a key. The kernel
//! maps a frame's rows to keys synchronously; no future exists per row. Keys wait in the
//! scope's queue for their loader and are sent together when the request is quiescent:
//! distinct keys only, from every frame and position that asked since the last call.
//!
//! What was found stays as the loader returned it, and the field is resolved as by a
//! resolver that returns a reference to it. So what a load may find is what a resolver may
//! return by reference, and nothing here knows one from another.
//!
//! Inside an `async fn` the same handle offers `get(key).await`, which joins the same
//! queue and is answered by the same call.
//!
//! The queue is a [`Batcher`]: nothing in the engine knows about loaders.

use std::any::type_name;
use std::collections::{HashMap, hash_map};
use std::future::Future;
use std::hash::Hash;
use std::marker::PhantomData;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use manifold_engine::{Batcher, Cut, EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, KeptId, Manifest, ResultId, RowType, Scope, Target, Yield};

use crate::param::{Call, ParamList};
use crate::resolve::{Kind, Sig, Yielded};

// ---------------------------------------------------------------------------------------
// What the user writes.
// ---------------------------------------------------------------------------------------

/// What a loader returns for one key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Loaded<V> {
    Found(V),
    /// Nothing under this key: the field is null, and a field that is a list is empty.
    Missing,
    /// The lookup failed for this key: the field fails, with this error. Every object that
    /// asked for the key gets it, and what the failure kept, they share.
    Failed(Failure),
}

/// What [`Loader::load`] returns has to be in the order of the keys, and a back end returns rows in
/// an order of its own. These put them in it.
///
/// ```
/// use manifold::{Loaded, Loader};
///
/// struct User { id: i64, name: String }
/// struct Post { author: i64, title: String }
///
/// # struct Db;
/// # impl Db {
/// #     async fn users(&self, ids: &[i64]) -> Result<Vec<User>, String> { Ok(vec![]) }
/// #     async fn posts(&self, authors: &[i64]) -> Result<Vec<Post>, String> { Ok(vec![]) }
/// # }
/// struct UserById(Db);
///
/// impl Loader for UserById {
///     type Key = i64;
///     type Value = User;
///
///     async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
///         match self.0.users(ids).await {
///             Ok(users) => Loaded::one_by_key(ids, users, |user| user.id),
///             Err(error) => Loaded::fail_all(ids, error),
///         }
///     }
/// }
///
/// struct PostsBy(Db);
///
/// impl Loader for PostsBy {
///     type Key = i64;
///     type Value = Vec<Post>;
///
///     async fn load(&self, authors: &[i64]) -> Vec<Loaded<Vec<Post>>> {
///         match self.0.posts(authors).await {
///             Ok(posts) => Loaded::all_by_key(authors, posts, |post| post.author),
///             Err(error) => Loaded::fail_all(authors, error),
///         }
///     }
/// }
///
/// let user = |id, name: &str| User { id, name: name.into() };
/// let loaded = Loaded::one_by_key(&[1, 2, 3], [user(3, "Cyd"), user(1, "Ada")], |user| user.id);
/// let names: Vec<Option<&str>> = loaded.iter().map(|user| if let Loaded::Found(user) = user { Some(&*user.name) } else { None }).collect();
/// assert_eq!(names, [Some("Ada"), None, Some("Cyd")]);
/// ```
impl<V> Loaded<V> {
    /// For each key the row of it among `rows`, which come in any order, each with the key that
    /// `key` says it has. A key that has no row is [`Missing`](Loaded::Missing). Of two rows with
    /// one key the first is taken, and a row with a key that was not asked for is dropped.
    ///
    /// A row is there for one key. So a key that is there a second time, as it may be for a loader
    /// that is not [`SHARED`](Loader::SHARED), fails there.
    pub fn one_by_key<K: Eq + Hash>(keys: &[K], rows: impl IntoIterator<Item = V>, key: impl Fn(&V) -> K) -> Vec<Loaded<V>> {
        let (places, mut loaded) = places(keys, || Loaded::Missing);
        for row in rows {
            if let Some(place @ Loaded::Missing) = places.get(&key(&row)).map(|at| &mut loaded[*at]) {
                *place = Loaded::Found(row);
            }
        }
        loaded
    }

    /// The same failure for every key: the back end did not answer.
    pub fn fail_all<K>(keys: &[K], error: impl Into<Failure>) -> Vec<Loaded<V>> {
        let failure = error.into();
        keys.iter().map(|_| Loaded::Failed(failure.clone())).collect()
    }
}

impl<V> Loaded<Vec<V>> {
    /// For each key all the rows of it among `rows`, in the order in which they come there, each
    /// with the key that `key` says it has. A key that has no rows has an empty list. A row with a
    /// key that was not asked for is dropped.
    ///
    /// A row is there for one key. So a key that is there a second time, as it may be for a loader
    /// that is not [`SHARED`](Loader::SHARED), fails there.
    pub fn all_by_key<K: Eq + Hash>(keys: &[K], rows: impl IntoIterator<Item = V>, key: impl Fn(&V) -> K) -> Vec<Loaded<Vec<V>>> {
        let (places, mut loaded) = places(keys, || Loaded::Found(Vec::new()));
        for row in rows {
            if let Some(Loaded::Found(rows)) = places.get(&key(&row)).map(|at| &mut loaded[*at]) {
                rows.push(row);
            }
        }
        loaded
    }
}

/// Where each key is among `keys`, and what each has before there are rows: `empty`, or a failure for
/// one that was there before.
fn places<K: Eq + Hash, V>(keys: &[K], empty: impl Fn() -> Loaded<V>) -> (HashMap<&K, usize>, Vec<Loaded<V>>) {
    let mut places = HashMap::with_capacity(keys.len());
    let loaded = keys.iter().enumerate().map(|(at, key)| match places.entry(key) {
        hash_map::Entry::Vacant(place) => {
            place.insert(at);
            empty()
        }
        hash_map::Entry::Occupied(_) => Loaded::Failed(Failure::from("rows are found by key, and this key is there twice").of_kind(ErrorKind::Mistake)),
    });
    let loaded = loaded.collect();
    (places, loaded)
}

/// A batched lookup by key. It lives in the request's context.
///
/// A loader is found by its Rust type, so each lookup is a type of its own. A server that
/// learns its lookups only at run time has one loader type for them all and makes what tells
/// them apart a part of the key: the loader is then called once with every key, and groups
/// them itself.
pub trait Loader: Send + Sync + 'static {
    type Key: Clone + Eq + Hash + Send + Sync + 'static;
    /// What is found under a key. Of whatever a resolver may return a reference to, so that a
    /// field is resolved with it ([`Load`]): a row, a `Vec` of rows for a key that finds many,
    /// an `Arc` of either for what is kept elsewhere too, a union, a scalar. A loader that is
    /// only asked from `async` methods, with [`Lookup::get`], may find anything.
    type Value: Send + Sync + 'static;

    /// Whether parents with the same key share what was loaded, so that the loader sees
    /// each key once and effects below the objects run once.
    const SHARED: bool = true;

    /// What a key costs: points the request is charged for every key of a call, before the
    /// call is made ([`Budget::points`](manifold_engine::Budget)). A request that has not
    /// that many left is cut short, and the call is not made.
    const COST: u32 = 0;

    /// The most keys for one call, for a back end that takes no more at once. Keys that wait
    /// beyond that go out in further calls, which do not wait for one another, each charged and
    /// observed by itself. It is at least 1, or a program that asks the loader is not built.
    const MOST: usize = usize::MAX;

    /// Loads `keys`, which are distinct if `SHARED`. One result per key, in order:
    /// [`Loaded::one_by_key`] and [`Loaded::all_by_key`] put rows in it.
    ///
    /// Every key that waits is given in one call, unless there are more than `MOST`.
    fn load<'a>(&'a self, keys: &'a [Self::Key]) -> impl Future<Output = Vec<Loaded<Self::Value>>> + Send + 'a;
}

/// A load, as data: the key, and through its type the loader it is for.
///
/// The field is resolved as by a method that returns a reference to what the loader finds,
/// and that says its type: for a loader of `User`s, the object type that a `User` is the row
/// of, and for one of `Vec<Review>`s a list, `[Review!]!`. A field that is not a list is
/// nullable, and what the loader does not find is null; one that is a list is empty then.
///
/// ```
/// use std::collections::HashMap;
///
/// use manifold::{Context, Load, Loaded, Loader, Lookup, Object, Request, Schema, resolvers};
///
/// #[derive(Object)]
/// struct User { name: String }
///
/// #[derive(Object)]
/// struct Post { title: String, #[graphql(skip)] author_id: i64 }
///
/// #[derive(Object)]
/// struct Comment { text: String }
///
/// #[derive(Object)]
/// struct Query { posts: Vec<Post> }
///
/// struct UserById { names: HashMap<i64, String> }
///
/// impl Loader for UserById {
///     type Key = i64;
///     type Value = User;
///
///     async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
///         let find = |id: &i64| self.names.get(id).map_or(Loaded::Missing, |name| Loaded::Found(User { name: name.clone() }));
///         ids.iter().map(find).collect()
///     }
/// }
///
/// /// The comments on a post, by its title: many under one key.
/// struct CommentsOn;
///
/// impl Loader for CommentsOn {
///     type Key = String;
///     type Value = Vec<Comment>;
///
///     async fn load(&self, titles: &[String]) -> Vec<Loaded<Vec<Comment>>> {
///         let find = |title: &String| match &**title {
///             "Notes" => Loaded::Found(vec![Comment { text: "More!".into() }, Comment { text: "Yes".into() }]),
///             _ => Loaded::Missing,
///         };
///         titles.iter().map(find).collect()
///     }
/// }
///
/// #[resolvers]
/// impl Post {
///     /// Who wrote it: one call of the loader for all the posts of a request.
///     fn author(&self, users: Lookup<UserById>) -> Load<UserById> {
///         users.load(self.author_id)
///     }
///
///     fn comments(&self, comments: Lookup<CommentsOn>) -> Load<CommentsOn> {
///         comments.load(self.title.clone())
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let schema = b.build()?;
/// let ty = |field: &str| schema.definition().written(schema.definition().type_named("Post").unwrap().field(field).unwrap().ty()).to_string();
/// assert_eq!((ty("author"), ty("comments")), ("User".to_owned(), "[Comment!]!".to_owned()));
///
/// let post = |title: &str, author_id| Post { title: title.into(), author_id };
/// let service = schema.serve().query(Query { posts: vec![post("Notes", 1), post("Letters", 2)] }).build()?;
/// let context = Context::new().with(UserById { names: HashMap::from([(1, "Ada".to_owned())]) }).with(CommentsOn);
/// let reply = pollster(service.execute("{ posts { author { name } comments { text } } }", None, None, Request::new(&context)));
/// assert_eq!(
///     String::from_utf8(reply.to_json())?,
///     r#"{"data":{"posts":[{"author":{"name":"Ada"},"comments":[{"text":"More!"},{"text":"Yes"}]},{"author":null,"comments":[]}]}}"#
/// );
/// # Ok(())
/// # }
/// #
/// # fn pollster<F: std::future::Future>(future: F) -> F::Output {
/// #     let mut future = std::pin::pin!(future);
/// #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
/// #     loop {
/// #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
/// #             return value;
/// #         }
/// #     }
/// # }
/// ```
pub struct Load<L: Loader>(pub(crate) Asked<L::Key>);

/// A [`Load`] of what is always there: a method that returns it resolves a non-null field,
/// `author: User!`, where a `Load` resolves one that may be null. What the loader does not find all
/// the same is then an error of the field, and the object that the field is of is null, or what is
/// around that.
///
/// It is the field that promises this and not the loader, which other fields may ask for what need
/// not be there. At a field that is a list there is no difference: it is non-null either way, and
/// empty for a key with nothing under it.
///
/// ```
/// use manifold::{Find, Load, Loaded, Loader, Lookup, Object, Schema, resolvers};
///
/// #[derive(Object)]
/// struct User { name: String }
///
/// #[derive(Object)]
/// struct Post { #[graphql(skip)] author: i64, #[graphql(skip)] editor: Option<i64> }
///
/// struct UserById;
///
/// impl Loader for UserById {
///     type Key = i64;
///     type Value = User;
///
///     async fn load(&self, ids: &[i64]) -> Vec<Loaded<User>> {
///         ids.iter().map(|id| Loaded::Found(User { name: format!("user {id}") })).collect()
///     }
/// }
///
/// #[resolvers]
/// impl Post {
///     /// Every post has one.
///     fn author(&self, users: Lookup<UserById>) -> Find<UserById> {
///         users.find(self.author)
///     }
///
///     fn editor(&self, users: Lookup<UserById>) -> Load<UserById> {
///         self.editor.map_or(users.none(), |id| users.load(id))
///     }
/// }
///
/// # #[derive(Object)]
/// # struct Query { posts: Vec<Post> }
/// let mut b = Schema::builder();
/// b.register::<Query>();
/// let schema = b.build()?.definition().to_string();
/// assert!(schema.contains("author: User!\n") && schema.contains("editor: User\n"));
/// # Ok::<(), manifold::SchemaError>(())
/// ```
pub struct Find<L: Loader>(Load<L>);

/// What [`Lookup::none`] and [`Lookup::fail`] give is a load, and one of these with `into()`.
impl<L: Loader> From<Load<L>> for Find<L> {
    fn from(load: Load<L>) -> Find<L> {
        Find(load)
    }
}

/// What a resolver returns for a field that is loaded by `L`: a [`Load`] or a [`Find`]. They differ in
/// the type that the field has and in nothing that is done.
pub trait Loads<L: Loader> {
    #[doc(hidden)]
    fn load(self) -> Load<L>;
}

impl<L: Loader> Loads<L> for Load<L> {
    fn load(self) -> Load<L> {
        self
    }
}

impl<L: Loader> Loads<L> for Find<L> {
    fn load(self) -> Load<L> {
        self.0
    }
}

/// What a load asks for.
pub(crate) enum Asked<K> {
    Key(K),
    /// What a key finds that has nothing under it.
    Nothing,
    /// The key could not be made: the field fails with this.
    Failed(Failure),
}

/// The request's handle to loader `L`: what a resolver takes as `users: Lookup<UserById>`. It
/// is a small value, and is passed as one.
pub struct Lookup<'a, L: Loader> {
    cx: FieldCx<'a>,
    marker: PhantomData<fn() -> L>,
}

impl<L: Loader> Clone for Lookup<'_, L> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<L: Loader> Copy for Lookup<'_, L> {}

impl<'a, L: Loader> Lookup<'a, L> {
    /// The handle, from what a kernel is told about its field. A resolver takes it as a
    /// parameter instead, which also has the loader checked before anything runs.
    pub fn of(cx: FieldCx<'a>) -> Self {
        Lookup { cx, marker: PhantomData }
    }

    /// What is under this key.
    pub fn load(&self, key: L::Key) -> Load<L> {
        Load(Asked::Key(key))
    }

    /// What is under this key, where there always is something: for a field that is non-null.
    pub fn find(&self, key: L::Key) -> Find<L> {
        Find(self.load(key))
    }

    /// Nothing, and nothing is loaded: the field is null, and a field that is a list is empty.
    pub fn none(&self) -> Load<L> {
        Load(Asked::Nothing)
    }

    /// No key could be made for this object: the field fails with `error`, and nothing is
    /// loaded.
    pub fn fail(&self, error: impl Into<Failure>) -> Load<L> {
        Load(Asked::Failed(error.into()))
    }

    /// What is under this key, for use inside an `async` resolver. The key joins the same
    /// queue as keys from [`Lookup::load`] and is sent in the same call.
    ///
    /// When the key is asked for decides which call it joins: a call goes out when nothing
    /// of the request can run, with the keys asked for by then. A resolver that awaits
    /// something else first asks later, and its key may go out in a later call than the keys
    /// of the objects beside it. Loads written as data ([`Lookup::load`]) and resolvers that
    /// take all their parents together do not depend on timing.
    ///
    /// Awaited, it gives `Result<Option<&'a L::Value>, Failure>`: `None` for a key that the
    /// loader says is missing. In an `async fn` the handle is written with its lifetime,
    /// `users: Lookup<'_, UserById>`, as Rust asks of a type that borrows.
    ///
    /// A failed load is the loader's [`Failure`]. A resolver that returns
    /// `Result<_, Failure>` passes it on with `?`, with what it kept; `?` also turns it into
    /// a boxed error, which keeps all of it too, or into a `String`, which keeps its message.
    pub fn get(&self, key: L::Key) -> Get<'a, L> {
        Get { cx: self.cx, key: Some(key), ticket: None }
    }
}

// ---------------------------------------------------------------------------------------
// The queue: one per loader per scope.
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Entry {
    /// Waiting for the next call.
    Open,
    /// In a call that has not returned.
    Sent,
    /// Result `at` of a call: found, missing or failed. The scope keeps the call's results
    /// under `call`, as the loader returned them. `result` is what a field of the first
    /// client holds that was given this, for the next to share.
    Got { call: KeptId, at: u32, result: Option<ResultId> },
    /// The loader returned another number of results than it was given keys: the index of
    /// the failure in `State::failures`.
    Mistake(u32),
    /// It was not sent, and will not be: the request had not the points for anything more.
    Refused,
}

/// What a loader returned in one call. The scope keeps it as it is, and everything that was
/// loaded is read from there.
type Results<V> = Vec<Loaded<V>>;

/// Resolves a field with a reference to what a loader found.
type Lend<V> = for<'a> fn(&'a V, Yield<'_, 'a>) -> Flow;

/// One field of one frame that waits for entries.
struct Waiting<V> {
    target: Target,
    /// Which client the field is, by number.
    client: usize,
    lend: Lend<V>,
    /// The rows that still wait, each with its entry.
    rows: Vec<(usize, u32)>,
}

/// Fields that are given what this loader finds and can share it among them: they are
/// declared alike, and their objects go to the same positions.
struct Client {
    /// One of them.
    field: Target,
    /// By entry: what one of them holds that was given the entry's result. Of the first
    /// client this is with the entry itself.
    results: Vec<Option<ResultId>>,
}

/// A `get` that waits for its entry.
struct Ticket {
    entry: u32,
    waker: Option<Waker>,
    answer: Option<Answer>,
}

/// An answer on its way to a `get` future: where the result is kept, a call and the index
/// among its results, or the loader's mistake.
type Answer = Result<(KeptId, u32), Failure>;

/// Up to this many distinct keys are found by comparing; beyond it, by hashing.
const SCAN: usize = 16;

/// Room is made ahead for at most this many keys of a frame. A frame's rows say how many
/// keys there may be, not how many there are: a large frame may ask for few.
const AHEAD: usize = 1024;

struct State<L: Loader> {
    /// One per distinct key (per key, if the loader is not shared), in arrival order.
    entries: Vec<Entry>,
    /// The key of each entry.
    keys: Vec<L::Key>,
    index: Option<HashMap<L::Key, u32>>,
    /// Entries from here on are waiting for the next call.
    open: usize,
    /// Nearly every loader has one.
    clients: Vec<Client>,
    waiting: Vec<Waiting<L::Value>>,
    tickets: Vec<Ticket>,
    /// Tickets that have no answer yet.
    asked: Vec<u32>,
    failures: Vec<Failure>,
}

/// The scope's queue for loader `L`. It is shared between the driver and `get` futures,
/// which may be polled on any thread, so its state is behind a lock. No resolver, loader or
/// waker runs while the lock is held. The key type's own `Eq`, `Hash`, `Clone` and `Drop`
/// do, and must not reach for a loader. So do the rules of what was found, which are asked as
/// it arrives, and are handed nothing that they could reach one with.
pub(crate) struct Queue<L: Loader> {
    state: Mutex<State<L>>,
}

impl<L: Loader> Queue<L> {
    fn new() -> Self {
        let state =
            State { entries: Vec::new(), keys: Vec::new(), index: None, open: 0, clients: Vec::new(), waiting: Vec::new(), tickets: Vec::new(), asked: Vec::new(), failures: Vec::new() };
        Queue { state: Mutex::new(state) }
    }

    fn lock(&self) -> MutexGuard<'_, State<L>> {
        // The lock guards plain data, so a panic while it was held leaves nothing broken.
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl<L: Loader> State<L> {
    /// Makes room for the keys of a frame of `rows` rows before they are taken in, so that
    /// up to [`AHEAD`] of them are neither moved nor hashed a second time as the queue
    /// grows.
    fn expect(&mut self, rows: usize) {
        let more = rows.min(AHEAD);
        self.entries.reserve(more);
        self.keys.reserve(more);
        if !L::SHARED {
            return;
        }
        let known = self.keys.len();
        match &mut self.index {
            Some(index) => index.reserve(more),
            // More keys than are worth comparing one by one.
            None if known + rows > SCAN => {
                let mut index = HashMap::with_capacity(known + more);
                index.extend(self.keys.iter().cloned().zip(0..));
                self.index = Some(index);
            }
            None => {}
        }
    }

    /// The entry for `key`: an existing one if the loader is shared and the key is known.
    fn intern(&mut self, key: L::Key) -> u32 {
        let next = u32::try_from(self.entries.len()).expect("too many keys for one loader");
        if L::SHARED {
            if self.index.is_none() && self.keys.len() >= SCAN {
                self.index = Some(self.keys.iter().cloned().zip(0..).collect());
            }
            match &mut self.index {
                // The key is hashed once, whether it is known or new.
                Some(index) => match index.entry(key) {
                    hash_map::Entry::Occupied(known) => return *known.get(),
                    hash_map::Entry::Vacant(new) => {
                        self.keys.push(new.key().clone());
                        new.insert(next);
                        self.entries.push(Entry::Open);
                        return next;
                    }
                },
                None => {
                    if let Some(known) = self.keys.iter().position(|known| *known == key) {
                        return known as u32;
                    }
                }
            }
        }
        self.keys.push(key);
        self.entries.push(Entry::Open);
        next
    }

    /// The number of the client that the field of `frame` is.
    fn client(&mut self, frame: &Frame<'_, '_>) -> usize {
        self.clients.iter().position(|client| frame.alike(client.field)).unwrap_or_else(|| {
            self.clients.push(Client { field: frame.target(), results: Vec::new() });
            self.clients.len() - 1
        })
    }

    /// Where it is noted what a field of `client` holds that was given the result of `entry`.
    /// The entry has a result.
    fn result(&mut self, client: usize, entry: u32) -> &mut Option<ResultId> {
        if client == 0 {
            let Entry::Got { result, .. } = &mut self.entries[entry as usize] else { unreachable!("what is shared comes from a result") };
            return result;
        }
        let results = &mut self.clients[client].results;
        if results.len() <= entry as usize {
            results.resize(entry as usize + 1, None);
        }
        &mut results[entry as usize]
    }

    /// What a `get` is told about `entry`, once it is known.
    fn answer(&self, entry: u32) -> Option<Answer> {
        match self.entries[entry as usize] {
            Entry::Open | Entry::Sent => None,
            Entry::Got { call, at, .. } => Some(Ok((call, at))),
            Entry::Mistake(failure) => Some(Err(self.failures[failure as usize].clone())),
            Entry::Refused => Some(Err(Failure::from(Cut::Points.to_string()).of_kind(ErrorKind::Cut))),
        }
    }

    /// Reports every row of `waiting` whose entry has been answered.
    fn settle<'s>(&mut self, waiting: &mut Waiting<L::Value>, scope: &mut Scope<'_, 's>) {
        let mut frame = scope.frame(waiting.target);
        let (client, lend) = (waiting.client, waiting.lend);
        waiting.rows.retain(|&(row, entry)| {
            match self.entries[entry as usize] {
                // What a field is that the request did not get to, the writer says.
                Entry::Open | Entry::Sent | Entry::Refused => return true,
                Entry::Got { call, at, .. } => {
                    // The first row that has the entry is given what was found, and the
                    // others, from any frame, what that row has.
                    let shared = self.result(client, entry);
                    if let Some(result) = *shared {
                        frame.share(row, result);
                        return false;
                    }
                    let results: &'s Results<L::Value> = frame.scope().kept(call);
                    let _ = match &results[at as usize] {
                        Loaded::Found(value) => lend(value, frame.at(row)),
                        Loaded::Missing => nothing(&mut frame, row),
                        Loaded::Failed(failure) => frame.at(row).fail(failure.clone()),
                    };
                    *shared = frame.result(row);
                }
                Entry::Mistake(failure) => drop(frame.at(row).fail(self.failures[failure as usize].clone())),
            }
            false
        });
    }

    /// Takes the answers that are known for the tickets still waiting, with their wakers.
    fn answer_tickets(&mut self) -> Vec<Waker> {
        let mut wakers = Vec::new();
        let mut asked = std::mem::take(&mut self.asked);
        asked.retain(|&ticket| {
            let Some(answer) = self.answer(self.tickets[ticket as usize].entry) else { return true };
            let ticket = &mut self.tickets[ticket as usize];
            ticket.answer = Some(answer);
            wakers.extend(ticket.waker.take());
            false
        });
        self.asked = asked;
        wakers
    }
}

/// What a row is given for which nothing was found: a field that is a list is empty.
fn nothing(frame: &mut Frame<'_, '_>, row: usize) -> Flow {
    if frame.cx().ty().depth() > 0 { frame.at(row).list(|_| Ok(())) } else { frame.at(row).null() }
}

impl<L: Loader> Queue<L> {
    /// One load per row of `frame`: `keys[row]` says what the row needs. Rows whose key is
    /// already answered are reported at once; the others wait for the loader's next call.
    fn load(&self, frame: &mut Frame<'_, '_>, keys: Vec<Asked<L::Key>>, lend: Lend<L::Value>) {
        let mut state = self.lock();
        state.expect(keys.len());
        let mut rows = Vec::with_capacity(keys.len());
        for (row, key) in keys.into_iter().enumerate() {
            match key {
                Asked::Key(key) => rows.push((row, state.intern(key))),
                Asked::Nothing => drop(nothing(frame, row)),
                Asked::Failed(error) => drop(frame.at(row).fail(error)),
            }
        }
        let mut waiting = Waiting { target: frame.target(), client: state.client(frame), lend, rows };
        state.settle(&mut waiting, &mut frame.scope());
        if !waiting.rows.is_empty() {
            state.waiting.push(waiting);
        }
    }

    /// A call returned: record its results and report everything that waited for them.
    fn arrived<'s>(&self, first: usize, sent: usize, loaded: Results<L::Value>, scope: &mut Scope<'_, 's>) {
        let mut state = self.lock();
        if loaded.len() == sent {
            // The results stay as the loader returned them, where the scope keeps them.
            let call = scope.keep_with_id(loaded).0;
            for (at, entry) in state.entries[first..first + sent].iter_mut().enumerate() {
                *entry = Entry::Got { call, at: at as u32, result: None };
            }
        } else {
            // The loader's mistake, and not a failure of any key: nobody can be told which
            // result was theirs.
            let mistake = format!("loader `{}` returned {} results for {sent} keys", type_name::<L>(), loaded.len());
            state.failures.push(Failure::from(mistake).of_kind(ErrorKind::Mistake));
            let failure = Entry::Mistake(state.failures.len() as u32 - 1);
            state.entries[first..first + sent].fill(failure);
        }
        let mut waiting = std::mem::take(&mut state.waiting);
        waiting.retain_mut(|waiting| {
            state.settle(waiting, scope);
            !waiting.rows.is_empty()
        });
        state.waiting = waiting;
        let wakers = state.answer_tickets();
        drop(state);
        // Outside the lock: a waker may run arbitrary code.
        for waker in wakers {
            waker.wake();
        }
    }
}

impl<L: Loader> Batcher for Queue<L> {
    fn waiting(&self) -> usize {
        let state = self.lock();
        (state.entries.len() - state.open).min(L::MOST)
    }

    /// The loader's name, which is what an application knows it by.
    fn name(&self) -> &str {
        type_name::<L>()
    }

    /// Sends the waiting keys in one call, or as many as one may have.
    fn release<'s>(&self, scope: &mut Scope<'_, 's>) -> bool {
        const { assert!(L::MOST > 0, "a loader takes at least one key in a call: `MOST` is 0") };
        let (first, keys) = {
            let mut state = self.lock();
            let first = state.open;
            if first == state.entries.len() {
                return false;
            }
            // The keys are paid for before they are sent. Without the points they stay
            // where they are, and what waits for them is not resolved.
            let end = first + (state.entries.len() - first).min(L::MOST);
            let cost = u64::from(L::COST) * (end - first) as u64;
            if cost != 0 && !scope.charge(cost) {
                return false;
            }
            state.open = end;
            state.entries[first..end].fill(Entry::Sent);
            (first, state.keys[first..end].to_vec())
        };
        let loader: &'s L = scope.context();
        // The keys live in the future that sends them, for as long as the call takes.
        let call = async move {
            let loaded = loader.load(&keys).await;
            (keys.len(), loaded)
        };
        scope.once(call, move |scope: &mut Scope<'_, 's>, (sent, loaded)| scope.batcher(Queue::<L>::new).arrived(first, sent, loaded, scope));
        true
    }

    /// Every `get` that waits for a key which was not sent fails.
    fn refuse<'s>(&self, _: &mut Scope<'_, 's>) {
        let wakers = {
            let mut state = self.lock();
            let (first, end) = (state.open, state.entries.len());
            state.open = end;
            state.entries[first..].fill(Entry::Refused);
            state.answer_tickets()
        };
        // Outside the lock: a waker may run arbitrary code.
        wakers.into_iter().for_each(Waker::wake);
    }
}

// ---------------------------------------------------------------------------------------
// The `.await` form.
// ---------------------------------------------------------------------------------------

/// The future of [`Lookup::get`].
pub struct Get<'a, L: Loader> {
    cx: FieldCx<'a>,
    /// The key, until the first poll hands it over.
    key: Option<L::Key>,
    /// The ticket this future waits on, while it waits.
    ticket: Option<u32>,
}

impl<L: Loader> Unpin for Get<'_, L> {}

impl<'a, L: Loader> Get<'a, L> {
    fn value(&self, answer: Answer) -> Result<Option<&'a L::Value>, Failure> {
        let (call, at) = answer?;
        match &self.cx.kept::<Results<L::Value>>(call)[at as usize] {
            Loaded::Found(value) => Ok(Some(value)),
            Loaded::Missing => Ok(None),
            Loaded::Failed(failure) => Err(failure.clone()),
        }
    }
}

impl<'a, L: Loader> Future for Get<'a, L> {
    type Output = Result<Option<&'a L::Value>, Failure>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let queue = this.cx.batcher(Queue::<L>::new);
        // Wakers are cloned and dropped outside the lock: either may run arbitrary code.
        let waker = cx.waker().clone();
        let mut state = queue.lock();
        if let Some(key) = this.key.take() {
            let entry = state.intern(key);
            if let Some(answer) = state.answer(entry) {
                drop(state);
                return Poll::Ready(this.value(answer));
            }
            let ticket = u32::try_from(state.tickets.len()).expect("too many loads in one request");
            state.tickets.push(Ticket { entry, waker: Some(waker), answer: None });
            state.asked.push(ticket);
            this.ticket = Some(ticket);
            return Poll::Pending;
        }
        let ticket = &mut state.tickets[this.ticket.expect("`get` polled after it completed") as usize];
        match ticket.answer.take() {
            Some(answer) => {
                drop(state);
                this.ticket = None;
                Poll::Ready(this.value(answer))
            }
            None => {
                // Remember the waker of this poll: inside a foreign combinator it may differ
                // from the last one.
                let old = ticket.waker.replace(waker);
                drop(state);
                drop(old);
                Poll::Pending
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// The kernel for a load written as data.
// ---------------------------------------------------------------------------------------

pub(crate) struct LoadField<P, K, L, How, Params, Out, F>(pub(crate) F, pub(crate) Sig<P, (K, L, How, Params, Out)>);

/// What a field of kind `K` is that was given a reference to `value`.
fn lend<'a, V: 'static, K, How>(value: &'a V, out: Yield<'_, 'a>) -> Flow
where
    for<'v> &'v V: Yielded<K, How>,
{
    value.yielded(out)
}

impl<P, K, L, How, Params, Out, F> EffectKernel for LoadField<P, K, L, How, Params, Out, F>
where
    P: 'static,
    K: Kind + 'static,
    L: Loader,
    How: 'static,
    Params: ParamList + 'static,
    Out: Loads<L> + 'static,
    F: for<'a> Call<'a, P, Params, Out = Out> + 'static,
    for<'a> &'a L::Value: Yielded<K, How>,
{
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<P>())
    }

    fn child(&self) -> Option<RowType> {
        K::child()
    }

    fn describe(&self, manifest: &mut Manifest) {
        manifest.context_as::<L>("loader");
        Params::describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        // The keys are plain data gathered synchronously. No future exists per row.
        let keys = (0..frame.len()).map(|row| self.0.call(frame.row(row).get::<P>(), cx).load().0).collect();
        cx.batcher(Queue::<L>::new).load(frame, keys, lend::<L::Value, K, How>);
    }
}
