//! Subscriptions: a field whose resolver opens a stream of events.
//!
//! A field of the subscription type is resolved in two steps. When a subscription starts,
//! its resolver is called once, as any resolver is, with the object that subscriptions
//! start at, the field's arguments and the request's context. What it returns is an
//! [`EventStream`]: the events of this subscription. Then the operation is run once for
//! each event, and the event is the value of the field in that run: what is selected below
//! the field is resolved from it, by the resolvers of its type.
//!
//! So an event is of the type that the field is of. A stream of `Message`s is a field of
//! type `Message!`, a stream of `Option<i32>` one of type `Int`, and a stream of a union's
//! values one of the union.
//!
//! ```
//! use manifold::{EventStream, Object, Request, Schema, resolvers};
//!
//! #[derive(Object)]
//! struct Query { version: i32 }
//!
//! #[derive(Object)]
//! struct Tick { number: i32 }
//!
//! #[resolvers]
//! impl Tick {
//!     fn odd(&self) -> bool {
//!         self.number % 2 == 1
//!     }
//! }
//!
//! #[derive(Object)]
//! struct Subscription;
//!
//! #[resolvers]
//! impl Subscription {
//!     /// The numbers from `from`, three of them.
//!     fn ticks(&self, from: i32) -> EventStream<Tick> {
//!         EventStream::of((from..from + 3).map(|number| Tick { number }))
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let mut b = Schema::builder();
//! b.register::<Query>();
//! b.register::<Subscription>();
//! let service = b.build()?.serve().query(Query { version: 1 }).subscription(Subscription).build()?;
//!
//! let document = "subscription { ticks(from: 7) { number odd } }";
//! let mut subscription = pollster(service.subscribe(document, None, None, Request::default())).map_err(|refusal| format!("{refusal:?}"))?;
//! let mut replies = Vec::new();
//! while let Some(reply) = pollster(subscription.next()) {
//!     replies.push(String::from_utf8(reply.to_json())?);
//! }
//! assert_eq!(replies, [
//!     r#"{"data":{"ticks":{"number":7,"odd":true}}}"#,
//!     r#"{"data":{"ticks":{"number":8,"odd":false}}}"#,
//!     r#"{"data":{"ticks":{"number":9,"odd":true}}}"#,
//! ]);
//! # Ok(())
//! # }
//! #
//! # fn pollster<F: std::future::Future>(future: F) -> F::Output {
//! #     let mut future = std::pin::pin!(future);
//! #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
//! #     loop {
//! #         if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut cx) {
//! #             return value;
//! #         }
//! #     }
//! # }
//! ```

use std::any::Any;
use std::future::Future;
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use manifold_engine::{EffectKernel, ErrorKind, Failure, FieldCx, Flow, Frame, Kernel, Manifest, PureKernel, Row, RowType, Yield};
use manifold_plan::{Event, Opening};

use crate::param::{AsyncCall, Call, ParamList};
use crate::resolve::{Kind, Sig, Yielded};

/// The events of one subscription, as what the resolver of a subscription's field returns:
/// each event is the value of the field for one answer.
///
/// It is made from whatever the events come from, and is asked for one event at a time:
///
/// - [`poll_fn`](EventStream::poll_fn), from a function that is polled: a channel's
///   `poll_recv`, or a stream of another library,
///   `EventStream::poll_fn(move |cx| stream.as_mut().poll_next(cx))`;
/// - [`unfold`](EventStream::unfold), from something that is waited on for each event and
///   kept between them: the receiving end of a channel;
/// - [`from_fn`](EventStream::from_fn), from a function that makes the future of the next
///   event each time it is called;
/// - [`of`](EventStream::of), from events that are there already.
///
/// A stream that is dropped is done with: a subscription that ends drops its stream, and
/// with it whatever the stream holds of its source.
pub struct EventStream<T> {
    poll: Poller<T>,
}

/// What is asked for the next event.
type Poller<T> = Box<dyn FnMut(&mut TaskContext<'_>) -> Poll<Option<T>> + Send>;

impl<T: 'static> EventStream<T> {
    /// A stream that asks `poll` for each event: `Ready(Some(event))`, `Ready(None)` when
    /// there are no more, or `Pending`, with the task woken when that changes. A
    /// subscription does not ask it again once it has said that there are no more.
    pub fn poll_fn(poll: impl FnMut(&mut TaskContext<'_>) -> Poll<Option<T>> + Send + 'static) -> Self {
        EventStream { poll: Box::new(poll) }
    }

    /// A stream that calls `next` for each event, and awaits what it returns: the event, or
    /// `None` when there are no more. The future of one event is done before the next is
    /// asked for, and owns what it needs: `next` hands each a handle of its own.
    pub fn from_fn<F, Fut>(mut next: F) -> Self
    where
        F: FnMut() -> Fut + Send + 'static,
        Fut: Future<Output = Option<T>> + Send + 'static,
    {
        let mut waiting: Option<Pin<Box<Fut>>> = None;
        Self::poll_fn(move |cx| {
            let event = waiting.get_or_insert_with(|| Box::pin(next())).as_mut().poll(cx);
            if event.is_ready() {
                waiting = None;
            }
            event
        })
    }

    /// A stream that gets each event from `state`: `next` is handed the state and returns the
    /// future of the next event with the state to go on from, or of `None` when there are no
    /// more. The state goes into each future and comes back out of it, so the future may
    /// borrow from it while it waits: this is how a stream is made from the receiving end of a
    /// channel, which is borrowed by whoever waits on it.
    ///
    /// Whatever else an event needs is part of the state too, an argument of the field that
    /// says which events are wanted: an `async` closure cannot lend its futures what it has
    /// captured, and one that tries does not compile.
    ///
    /// A stream that has ended has no state to go on from, and stays ended however often it
    /// is asked again.
    ///
    /// ```
    /// use manifold::EventStream;
    /// # struct Receiver(std::vec::IntoIter<Result<i32, ()>>);
    /// # impl Receiver { async fn recv(&mut self) -> Option<Result<i32, ()>> { self.0.next() } }
    /// # let receiver = Receiver(vec![Ok(1), Ok(8), Err(()), Ok(2), Ok(9)].into_iter());
    /// // `receiver.recv().await` is the next message, or that some were missed, or that the
    /// // channel has closed. `below` is what the subscription was asked for.
    /// let below = 5;
    /// let mut stream = EventStream::unfold((receiver, below), async |(mut receiver, below)| {
    ///     loop {
    ///         match receiver.recv().await {
    ///             Some(Ok(number)) if number < below => return Some((number, (receiver, below))),
    ///             // What was not asked for is passed over, and what was missed is not made up for.
    ///             Some(_) => continue,
    ///             None => return None,
    ///         }
    ///     }
    /// });
    /// # let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    /// # assert_eq!(stream.poll_next(&mut cx), std::task::Poll::Ready(Some(1)));
    /// # assert_eq!(stream.poll_next(&mut cx), std::task::Poll::Ready(Some(2)));
    /// # assert_eq!(stream.poll_next(&mut cx), std::task::Poll::Ready(None));
    /// ```
    pub fn unfold<S, F, Fut>(state: S, mut next: F) -> Self
    where
        S: Send + 'static,
        F: FnMut(S) -> Fut + Send + 'static,
        Fut: Future<Output = Option<(T, S)>> + Send + 'static,
    {
        // The state is here, or with the future of the event that is waited for.
        let mut state = Some(state);
        let mut waiting: Option<Pin<Box<Fut>>> = None;
        Self::poll_fn(move |cx| {
            let event = match &mut waiting {
                Some(event) => event,
                None => {
                    // A stream that has ended has no state, and no more events.
                    let Some(state) = state.take() else { return Poll::Ready(None) };
                    waiting.insert(Box::pin(next(state)))
                }
            };
            let Poll::Ready(event) = event.as_mut().poll(cx) else { return Poll::Pending };
            waiting = None;
            Poll::Ready(event.map(|(event, next)| {
                state = Some(next);
                event
            }))
        })
    }

    /// A stream of events that are there already, in their order.
    pub fn of(events: impl IntoIterator<Item = T, IntoIter: Send + 'static>) -> Self {
        let mut events = events.into_iter();
        Self::poll_fn(move |_| Poll::Ready(events.next()))
    }

    /// Asks for the next event, as a future is polled.
    pub fn poll_next(&mut self, cx: &mut TaskContext<'_>) -> Poll<Option<T>> {
        (self.poll)(cx)
    }

    /// The next event, or `None` when there are no more.
    pub async fn next(&mut self) -> Option<T> {
        std::future::poll_fn(|cx| self.poll_next(cx)).await
    }
}

/// What the resolver of a subscription's field may return: the stream of its events, or a
/// failure in its place, which refuses the subscription.
pub trait Opened<T> {
    fn opened(self) -> Result<EventStream<T>, Failure>;
}

impl<T> Opened<T> for EventStream<T> {
    fn opened(self) -> Result<EventStream<T>, Failure> {
        Ok(self)
    }
}

impl<T, E: Into<Failure>> Opened<T> for Result<EventStream<T>, E> {
    fn opened(self) -> Result<EventStream<T>, Failure> {
        self.map_err(Into::into)
    }
}

/// The forms of a resolver that opens a subscription. Like a resolver's
/// [`form`](crate::resolve::form), never written out and always inferred.
pub mod form {
    use std::marker::PhantomData;

    /// What a form is told apart by: the events, how one is read, and the parameters.
    type Marks<T, How, Params> = PhantomData<fn() -> (T, How, Params)>;

    /// `fn(&P, ..) -> EventStream<T>`.
    pub struct Opens<T, How, Params>(Marks<T, How, Params>);
    /// `async fn(&P, ..) -> EventStream<T>`.
    pub struct OpensLater<T, How, Params>(Marks<T, How, Params>);
}

/// A resolver of a field of the subscription type, of kind `Kind`, on an object whose rows
/// are `P`: a function of the object and typed parameters, like any resolver, pure or
/// `async`, that returns the [`EventStream`] of a subscription, or a `Result` of one. The
/// events are what resolves a field of that kind, by reference: rows of the field's object
/// type, leaves, lists of them, values of a union.
#[diagnostic::on_unimplemented(
    message = "this does not open a subscription to a field of `{P}` declared as `{Kind}`",
    label = "not a resolver of a subscription's field",
    note = "a subscription's field takes `fn(&{P}, ..) -> EventStream<T>` or the same `async`, or a `Result` of the stream, where a `&T` is what resolves the field: `EventStream<Message>` for a field of the object type `Message`, `EventStream<i32>` for an `Int!`",
    note = "an `async` resolver's future must be `Send`; an event is kept for the answer it is the value of, so it is `Send + Sync + 'static`"
)]
pub trait Opener<P, Kind, Form> {
    /// The kernel that opens a subscription to the field, and the kernel that resolves the
    /// field for one event.
    fn kernels(self) -> (Kernel, Kernel);
}

/// Hands the stream to whoever is opening the subscription, as a source of events with
/// their type forgotten, or fails the field.
fn hand_over<'a, T: Any + Send + Sync>(opened: Result<EventStream<T>, Failure>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
    match (opened, cx.find::<Opening>()) {
        (Ok(mut stream), Some(opening)) => {
            opening.open(move |cx: &mut TaskContext<'_>| stream.poll_next(cx).map(|event| event.map(Event::new)));
            out.null()
        }
        (Ok(_), None) => out.fail(Failure::from("a subscription is opened where one is started, and nothing is starting one").of_kind(ErrorKind::Mistake)),
        (Err(failure), _) => out.fail(failure),
    }
}

struct Opens<P, T, Params, F>(F, Sig<P, (T, Params)>);

impl<P, T, Params, F> PureKernel for Opens<P, T, Params, F>
where
    P: 'static,
    T: Any + Send + Sync,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params> + 'static,
    for<'a> <F as Call<'a, P, Params>>::Out: Opened<T>,
{
    fn row_type(&self) -> RowType {
        RowType::of::<P>()
    }

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn resolve<'a>(&self, row: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        hand_over(self.0.call(row.get::<P>(), cx).opened(), cx, out)
    }
}

struct OpensLater<P, T, Params, F>(F, Sig<P, (T, Params)>);

impl<P, T, Params, F> EffectKernel for OpensLater<P, T, Params, F>
where
    P: 'static,
    T: Any + Send + Sync,
    Params: ParamList + 'static,
    F: for<'a> AsyncCall<'a, P, Params> + 'static,
    for<'a> <F as AsyncCall<'a, P, Params>>::Out: Opened<T>,
{
    fn parent(&self) -> Option<RowType> {
        Some(RowType::of::<P>())
    }

    fn describe(&self, manifest: &mut Manifest) {
        Params::describe(manifest);
    }

    fn start<'s>(&'s self, frame: &mut Frame<'_, 's>, cx: FieldCx<'s>) {
        frame.each(
            |row| self.0.call(row.get::<P>(), cx),
            move |frame, row, opened| {
                let _ = hand_over(opened.opened(), cx, frame.at(row));
            },
        );
    }
}

/// The value of a subscription's field for one event: the event itself, as the run that
/// was made for it has it.
struct Resolves<P, T, K, How>(Sig<P, (T, K, How)>);

impl<P, T, K, How> PureKernel for Resolves<P, T, K, How>
where
    P: 'static,
    T: Any + Send + Sync,
    K: Kind + 'static,
    How: 'static,
    for<'e> &'e T: Yielded<K, How>,
{
    fn row_type(&self) -> RowType {
        RowType::of::<P>()
    }

    fn child_type(&self) -> Option<RowType> {
        K::child()
    }

    fn resolve<'a>(&self, _: Row<'a>, cx: FieldCx<'a>, out: Yield<'_, 'a>) -> Flow {
        match cx.find::<Event>().and_then(Event::get::<T>) {
            Some(event) => event.yielded(out),
            None => out.fail(Failure::from("a subscription's field is resolved for an event, and this run has none of its type").of_kind(ErrorKind::Mistake)),
        }
    }
}

impl<P, T, K, How, Params, F> Opener<P, K, form::Opens<T, How, Params>> for F
where
    P: 'static,
    T: Any + Send + Sync,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> Call<'a, P, Params> + 'static,
    for<'a> <F as Call<'a, P, Params>>::Out: Opened<T>,
    for<'e> &'e T: Yielded<K, How>,
{
    fn kernels(self) -> (Kernel, Kernel) {
        (Kernel::Pure(Box::new(Opens::<P, T, Params, F>(self, PhantomData))), Kernel::Pure(Box::new(Resolves::<P, T, K, How>(PhantomData))))
    }
}

impl<P, T, K, How, Params, F> Opener<P, K, form::OpensLater<T, How, Params>> for F
where
    P: 'static,
    T: Any + Send + Sync,
    K: Kind + 'static,
    How: 'static,
    Params: ParamList + 'static,
    F: for<'a> AsyncCall<'a, P, Params> + 'static,
    for<'a> <F as AsyncCall<'a, P, Params>>::Out: Opened<T>,
    for<'e> &'e T: Yielded<K, How>,
{
    fn kernels(self) -> (Kernel, Kernel) {
        (Kernel::Effect(Box::new(OpensLater::<P, T, Params, F>(self, PhantomData))), Kernel::Pure(Box::new(Resolves::<P, T, K, How>(PhantomData))))
    }
}
