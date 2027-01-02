//! A service: a request in, a response out.
//!
//! This is the whole way from what a client sends, the text of a document, the name of an
//! operation and the JSON of its variables, to what it is sent back. Everything that is
//! done once for a document, reading it, binding it and planning the operation, is kept in
//! a cache, so a document that comes again costs a lookup.

use std::collections::HashMap;
use std::future::Future;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use manifold_engine::json::write_json_str;
use manifold_engine::{AnyRow, Error as ExecutionError, ErrorKind, Request, Response, Row, Stop};
use manifold_schema::{OperationType, Schema, Value};
use manifold_syntax::Document;

use crate::error::{Budget, Error, ErrorList};
use crate::kernels::{KernelMap, Nobody, is_nobody};
use crate::operation::OperationSet;
use crate::plan::OperationPlan;
use crate::subscription::EventSource;
use crate::variables::VariableSet;

/// A GraphQL service: the code of a schema with the objects its operations start at, ready
/// to answer requests.
///
/// [`execute`] takes what a client sends and returns what it is to be sent back
/// ([`Reply`]). The steps can be taken one at a time: [`prepare`] finds the plan of an
/// operation, without running anything, for a caller that has to know what kind of
/// operation it is before it lets it run, and [`run`] runs a plan, or [`subscribe_to`] starts
/// one as [`subscribe`] does, to be answered more than once.
///
/// A service is shared by every request, from any thread.
///
/// # Bounds
///
/// A service is made for documents that come from outside, and has a bound on what one may
/// cost unless its builder is told otherwise: the length of its text, the work of checking
/// it and of planning it, and how many errors are reported for it. A document that goes
/// past one is refused, with an error that says so. What a request then costs to run is the
/// engine's to bound, through the [`Request`] it is run with; a service sets nothing there.
/// Nor does it bound the text of a request's variables, which is as long as its caller lets
/// it be: whatever carries requests bounds their length.
///
/// [`execute`]: Service::execute
/// [`prepare`]: Service::prepare
/// [`run`]: Service::run
/// [`subscribe`]: Service::subscribe
/// [`subscribe_to`]: Service::subscribe_to
pub struct Service {
    kernels: KernelMap,
    /// The object each kind of operation starts at: a query, a mutation, a subscription.
    roots: [Option<Box<dyn AnyRow>>; 3],
    text: manifold_syntax::Budget,
    binding: Budget,
    planning: Budget,
    /// Makes the keys of the cache. A document is hashed with it before the cache is locked.
    keys: RandomState,
    cache: Mutex<Cache>,
}

impl Service {
    /// A service for the schema that `kernels` is the code of.
    pub fn builder(kernels: KernelMap) -> ServiceBuilder {
        ServiceBuilder {
            kernels,
            roots: [None, None, None],
            text: manifold_syntax::Budget { bytes: 1 << 20, tokens: 100_000 },
            binding: Budget { work: 100_000, errors: 100 },
            planning: Budget { work: 50_000, errors: 100 },
            plans: 1_000,
            weight: 64 << 20,
        }
    }

    pub fn schema(&self) -> &Arc<Schema> {
        self.kernels.schema()
    }

    /// The code of the schema.
    pub fn kernels(&self) -> &KernelMap {
        &self.kernels
    }

    /// What `context` lacks of the context values and loaders that the schema's resolvers
    /// take, whichever fields a request selects: each as a sentence, and none if it has
    /// them all. A request that selects a field whose resolver takes what its context has
    /// not panics before anything runs. This says so when a server starts, for the context
    /// that it means to give its requests.
    ///
    /// It goes by what the resolvers say they take. A value that one reads through its
    /// `FieldCx` instead is not known before the field runs, and is not listed here.
    pub fn lacking(&self, context: &manifold_engine::Context) -> Vec<String> {
        self.kernels.kernels().lacking(context)
    }

    /// Answers one request: the operation named `operation` of `document`, or its only one
    /// if no name is given, with `variables`, the text of a JSON object or of `null`, or
    /// nothing at all.
    ///
    /// `request` says what the engine is told of this request: its context, and what it
    /// may use. The object the operation starts at is the service's own.
    ///
    /// A request that is wrong is refused before anything runs, with every reason that was
    /// found: a document that cannot be read or is not right for the schema, an operation
    /// that the document does not have, variables that are not values of their types.
    ///
    /// The future holds on to nothing of the three texts: they are read before this returns.
    pub fn execute<'a>(&'a self, document: &str, operation: Option<&str>, variables: Option<&str>, request: Request<'a>) -> impl Future<Output = Reply> + Send + use<'a> {
        // What can be wrong with the request is found out here, before there is a future.
        let prepared = self.prepare(document, operation).and_then(|plan| {
            let variables = self.variables(&plan, variables)?;
            Ok((plan, variables))
        });
        async move {
            match prepared {
                Ok((plan, _)) if plan.operation_type() == OperationType::Subscription => Reply::Refused(not_executed(&plan)),
                Ok((plan, variables)) => Reply::Answered(self.start(&plan, variables, request).await),
                Err(refusal) => Reply::Refused(refusal),
            }
        }
    }

    /// Starts what a request asks for as something that is answered more than once: a
    /// subscription. The kernel that opens the subscription's field is run, with the
    /// field's arguments and the request's context, and what it hands over is the source
    /// of the subscription's events. [`Subscription::next`] then gives a reply for each
    /// event, for as long as the source has events and the subscription is kept.
    ///
    /// A request that is wrong is refused as [`execute`](Service::execute) refuses it, and
    /// so is a subscription that cannot be opened: its arguments cannot be made, or the
    /// kernel that opens it fails ([`Step::Source`]).
    ///
    /// A query or a mutation is taken too, and is a subscription with one reply: so that
    /// what carries subscriptions can carry every operation the same way.
    ///
    /// `request` is each event's: its context, with the event on top; and its budget, which
    /// every event has whole. Its stop is the subscription's: a request that is stopped
    /// before its subscription has opened is refused, whether the opening was waiting or
    /// not, and a subscription that has started ends ([`Subscription::next`]).
    ///
    /// # Panics
    ///
    /// If the request lacks a context value that a field of the operation needs. For a
    /// subscription the future panics before anything is opened, and for a query or a
    /// mutation its one reply does, before anything runs.
    pub fn subscribe<'a>(
        &'a self,
        document: &str,
        operation: Option<&str>,
        variables: Option<&str>,
        request: Request<'a>,
    ) -> impl Future<Output = Result<Subscription<'a>, Refusal>> + Send + use<'a> {
        let prepared = self.prepare(document, operation).and_then(|plan| {
            let variables = self.variables(&plan, variables)?;
            Ok((plan, variables))
        });
        self.started(prepared, request)
    }

    /// Starts a plan that this service prepared, as [`subscribe`](Service::subscribe) starts a
    /// document. `variables` is the text of a JSON object or of `null`, or nothing at all, and
    /// is read before this returns.
    ///
    /// # Panics
    ///
    /// As [`subscribe`](Service::subscribe) does.
    pub fn subscribe_to<'a>(&'a self, plan: Arc<OperationPlan>, variables: Option<&str>, request: Request<'a>) -> impl Future<Output = Result<Subscription<'a>, Refusal>> + Send + use<'a> {
        let prepared = self.variables(&plan, variables).map(|variables| (plan, variables));
        self.started(prepared, request)
    }

    async fn started<'a>(&'a self, prepared: Result<(Arc<OperationPlan>, VariableSet), Refusal>, request: Request<'a>) -> Result<Subscription<'a>, Refusal> {
        let (plan, variables) = prepared?;
        let rest = match plan.operation_type() {
            OperationType::Subscription => {
                let root = self.root(OperationType::Subscription);
                plan.check_event(&variables, request.context);
                // Whatever goes wrong, it goes wrong at the subscription's field.
                let at = plan.opens_at();
                let placed = |message: &str| match at {
                    Some((span, location)) => Error::new(message).placed(span, location),
                    None => Error::new(message),
                };
                // A request that is stopped before its subscription has opened has none, and
                // is told so in the same words whenever the stop came: before anything was
                // asked to open, while an opening waited, or as one that did not wait was done.
                let stopped = || request.stop.is_some_and(|stop| stop.is_set());
                let refused = |errors: Vec<Error>| Refusal { step: Step::Source, errors: ErrorList::new(errors) };
                const STOPPED: &str = "the subscription was not opened: the request was stopped";
                if stopped() {
                    return Err(refused(vec![placed(STOPPED)]));
                }
                match plan.open(&self.kernels, Row::from(root), variables.clone(), request).await {
                    // What was opened all the same is dropped here: nobody is to be sent its
                    // events.
                    Ok(_) if stopped() => return Err(refused(vec![placed(STOPPED)])),
                    Ok(source) => Rest::Events(source),
                    // An opening that failed by itself says why, stopped or not.
                    Err(errors) => {
                        let said = |error: ExecutionError| if error.kind == ErrorKind::Cut && stopped() { placed(STOPPED) } else { placed(&error.message).of(error) };
                        return Err(refused(errors.into_iter().map(said).collect()));
                    }
                }
            }
            _ => Rest::Once,
        };
        Ok(Subscription { service: self, plan, variables, request, rest, end: Arc::default() })
    }

    /// The object that operations of one kind start at. A service is built with the object
    /// of every kind of operation its schema has, and plans no operation of another kind.
    fn root(&self, operation: OperationType) -> &dyn AnyRow {
        let root = match operation {
            OperationType::Query => &self.roots[0],
            OperationType::Mutation => &self.roots[1],
            OperationType::Subscription => &self.roots[2],
        };
        root.as_deref().expect("a service has the object that each of its operations starts at")
    }

    fn variables(&self, plan: &OperationPlan, json: Option<&str>) -> Result<VariableSet, Refusal> {
        VariableSet::read(self.schema(), plan.variables(), json.unwrap_or("null")).map_err(|errors| Refusal { step: Step::Variables, errors })
    }

    /// Finds the plan of an operation of a document: the one named `operation`, or the only
    /// one if no name is given. The first time a document comes it is read, checked against
    /// the schema and planned; after that its plan is found again by its text, for as long
    /// as the cache keeps it.
    pub fn prepare(&self, document: &str, operation: Option<&str>) -> Result<Arc<OperationPlan>, Refusal> {
        let key = self.keys.hash_one(document);
        if let Some(plan) = self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).find(key, document, operation) {
            return Ok(plan);
        }
        let at = |step: Step| move |error: Error| Refusal { step, errors: ErrorList::new(vec![error]) };
        let read = Document::parse(document, self.text).map_err(|error| at(Step::Syntax)(Error::new(error.message()).placed(error.span(), error.location())))?;
        let set = OperationSet::bind(self.schema(), &read, self.binding).map_err(|errors| Refusal { step: Step::Validation, errors })?;
        let operation_of = set.operation(operation).map_err(at(Step::Operation))?;
        let plan = Arc::new(self.kernels.plan(operation_of, self.planning).map_err(at(Step::Planning))?);
        self.cache.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).keep(key, document, operation, plan.clone());
        Ok(plan)
    }

    /// Runs a plan that this service prepared, with `variables`, the text of a JSON object
    /// or of `null`, or nothing at all. The variables are read before this returns: the
    /// future holds on to the plan and to nothing of the text.
    pub fn run<'a>(&'a self, plan: Arc<OperationPlan>, variables: Option<&str>, request: Request<'a>) -> impl Future<Output = Reply> + Send + use<'a> {
        let variables = self.variables(&plan, variables);
        async move {
            match variables {
                Ok(_) if plan.operation_type() == OperationType::Subscription => Reply::Refused(not_executed(&plan)),
                Ok(variables) => Reply::Answered(self.start(&plan, variables, request).await),
                Err(refusal) => Reply::Refused(refusal),
            }
        }
    }

    fn start<'a>(&'a self, plan: &'a OperationPlan, variables: VariableSet, request: Request<'a>) -> impl Future<Output = Response> + Send + 'a {
        plan.execute(&self.kernels, Row::from(self.root(plan.operation_type())), variables, request)
    }
}

/// The refusal of a subscription that was asked for as an operation with one answer.
fn not_executed(plan: &OperationPlan) -> Refusal {
    let error = Error::new("a subscription is answered once for each event: it is started with `subscribe`, and not executed");
    let error = match plan.opens_at() {
        Some((span, location)) => error.placed(span, location),
        None => error,
    };
    Refusal { step: Step::Operation, errors: ErrorList::new(vec![error]) }
}

/// What is left of a [`Subscription`].
enum Rest {
    /// A source of events, each of which the operation is run for.
    Events(Box<dyn EventSource>),
    /// A query or a mutation that has not run yet: one answer.
    Once,
    Ended,
}

/// An operation that is answered more than once: a subscription that was started
/// ([`Service::subscribe`]), with the source of its events. Dropping it ends it: its source
/// is dropped, and nothing more is asked of it.
pub struct Subscription<'a> {
    service: &'a Service,
    plan: Arc<OperationPlan>,
    variables: VariableSet,
    request: Request<'a>,
    rest: Rest,
    /// Ends it between two events.
    end: Arc<Stop>,
}

impl Subscription<'_> {
    /// The reply to the next event: waits for the source to have one, runs the operation
    /// for it, and gives what it comes to. `None` when the source has ended, after which
    /// there is nothing more.
    ///
    /// A request that is stopped ([`Stop`]) ends its subscription. An event that is being
    /// answered has its reply, which is cut short. After that, or at once if an event is
    /// waited for, this is `None`, and the source is dropped. [`end`](Subscription::end) is
    /// what ends it and cuts nothing short.
    ///
    /// An event is asked for when this is called and not before, and the event before it
    /// has been answered by then: events are answered one at a time, in order. A reply is
    /// one the operation ran for ([`Reply::Answered`]), with the errors of the fields that
    /// failed for this event; a field that fails for one event says nothing of the next.
    ///
    /// For a query or a mutation there is one reply, and then none.
    ///
    /// Giving up this future while it waits for an event loses nothing. While an event is
    /// being answered it loses that event, and for a query or a mutation the one reply.
    pub async fn next(&mut self) -> Option<Reply> {
        let root = self.service.root(self.plan.operation_type());
        match &mut self.rest {
            Rest::Events(source) => match std::future::poll_fn(|cx| {
                // Looked at first: a source is asked for nothing that would not be answered.
                let stopped = self.request.stop.is_some_and(|stop| stop.listen(cx.waker()));
                if stopped || self.end.listen(cx.waker()) { Poll::Ready(None) } else { source.poll_next(cx) }
            })
            .await
            {
                Some(event) => Some(Reply::Answered(self.plan.execute_event(&self.service.kernels, Row::from(root), self.variables.clone(), event, self.request).await)),
                None => {
                    self.rest = Rest::Ended;
                    None
                }
            },
            Rest::Once => {
                self.rest = Rest::Ended;
                Some(Reply::Answered(self.plan.execute(&self.service.kernels, Row::from(root), self.variables.clone(), self.request).await))
            }
            Rest::Ended => None,
        }
    }

    /// What ends the subscription between two events, for a server that winds down and is to
    /// cut nobody's answer short. When its [`now`](Stop::now) is called, an event that is being
    /// answered has its whole reply. After that, or at once if an event is waited for,
    /// [`next`](Subscription::next) is `None`, and the source is dropped. A query or a mutation
    /// has one reply, which is not touched by this.
    pub fn end(&self) -> Arc<Stop> {
        self.end.clone()
    }

    /// Whether this is a subscription in the schema's sense, with a source of events, and
    /// not a query or a mutation with its one answer.
    pub fn is_stream(&self) -> bool {
        self.plan.operation_type() == OperationType::Subscription
    }
}

impl std::fmt::Debug for Subscription<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription").field("operation", &self.plan.operation_type()).finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Service {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service").finish_non_exhaustive()
    }
}

/// A [`Service`] while it is put together.
pub struct ServiceBuilder {
    kernels: KernelMap,
    roots: [Option<Box<dyn AnyRow>>; 3],
    text: manifold_syntax::Budget,
    binding: Budget,
    planning: Budget,
    plans: usize,
    weight: usize,
}

impl ServiceBuilder {
    /// The object that queries start at: a row of the type the kernel map has for the
    /// schema's query type. Every service has one.
    pub fn query(mut self, root: impl AnyRow) -> Self {
        self.roots[0] = Some(Box::new(root));
        self
    }

    /// The object that mutations start at, for a schema that has mutations.
    pub fn mutation(mut self, root: impl AnyRow) -> Self {
        self.roots[1] = Some(Box::new(root));
        self
    }

    /// The object that subscriptions start at, for a schema that has subscriptions: what
    /// the kernel that opens a subscription is handed as its row, and the kernel of the
    /// subscription's field with every event.
    pub fn subscription(mut self, root: impl AnyRow) -> Self {
        self.roots[2] = Some(Box::new(root));
        self
    }

    /// What the text of a document may be: its length, and how many tokens it has. Unless
    /// this says otherwise, 1 MiB and 100,000.
    pub fn text(mut self, budget: manifold_syntax::Budget) -> Self {
        self.text = budget;
        self
    }

    /// What checking a document against the schema may use. Unless this says otherwise,
    /// 100,000 units of work and 100 errors.
    pub fn binding(mut self, budget: Budget) -> Self {
        self.binding = budget;
        self
    }

    /// What planning an operation may use. Unless this says otherwise, 50,000 units of work: a
    /// plan of about as many fields, which takes up to 50 MiB. A document need not be long to
    /// ask for a large plan: a fragment that is spread in many places is planned in each, and
    /// what is selected through an interface is planned for every object type that has it. A
    /// schema with very many of those may need more.
    pub fn planning(mut self, budget: Budget) -> Self {
        self.planning = budget;
        self
    }

    /// What the cache of plans may hold: how many plans, and how much they may weigh
    /// together. A plan weighs about as many bytes as it takes, as an upper estimate: its
    /// document's text, and what the work of planning it comes to
    /// ([`OperationPlan::weight`]). Unless this says otherwise, 1,000 plans and 64 MiB. With
    /// either at 0 nothing is kept, and every request is planned anew.
    ///
    /// When a plan has to go for another to come, the one that was used longest ago is
    /// looked for among all of them: time in proportion to the number of plans kept, a few
    /// microseconds at a thousand. Room for very many plans makes every new document wait
    /// that much longer.
    pub fn cache(mut self, plans: usize, weight: usize) -> Self {
        (self.plans, self.weight) = (plans, weight);
        self
    }

    /// Checks that there is an object for every kind of operation the schema has, of the
    /// rows the kernel map has for it, and hands the service out.
    pub fn build(mut self) -> Result<Service, ErrorList> {
        let schema = self.kernels.schema().clone();
        let mut errors = Vec::new();
        let kinds = [(OperationType::Query, "query"), (OperationType::Mutation, "mutation"), (OperationType::Subscription, "subscription")];
        for (root, (operation, said)) in self.roots.iter_mut().zip(kinds) {
            // Nobody has an object of a type that has no code yet.
            if let Some(ty) = schema.root(operation).filter(|ty| self.kernels.rows(ty.id()).is_some_and(is_nobody)) {
                if root.replace(Box::new(Nobody)).is_some() {
                    errors.push(Error::new(format!("the service is given an object for a {said} to start at, and every field of `{}` is missing", ty.name())));
                }
                continue;
            }
            match (schema.root(operation), &*root) {
                (Some(ty), Some(root)) => {
                    let (given, rows) = (Row::from(&**root).row_type(), self.kernels.rows(ty.id()));
                    if rows.is_some_and(|rows| rows != given) {
                        let rows = rows.map_or("", |rows| rows.name());
                        errors.push(Error::new(format!("the object that a {said} starts at is of type `{}`, and `{}` has rows of type `{rows}`", given.name(), ty.name())));
                    }
                }
                (Some(ty), None) => errors.push(Error::new(format!("the service is given no object for a {said} to start at, and its schema has the {said} type `{}`", ty.name()))),
                (None, Some(_)) => errors.push(Error::new(format!("the service is given an object for a {said} to start at, and its schema has no {said} type"))),
                (None, None) => {}
            }
        }
        if !errors.is_empty() {
            return Err(ErrorList::new(errors));
        }
        let cache = Mutex::new(Cache { kept: HashMap::new(), plans: 0, weight: 0, most_plans: self.plans, most_weight: self.weight, clock: 0 });
        Ok(Service { kernels: self.kernels, roots: self.roots, text: self.text, binding: self.binding, planning: self.planning, keys: RandomState::new(), cache })
    }
}

/// The step at which a request was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    /// The text of the document could not be read, or is longer than a document may be.
    Syntax,
    /// The document is not right for the schema.
    Validation,
    /// The document has no operation of the name that was given, or has several and none
    /// was named.
    Operation,
    /// The operation is not planned: it goes past a limit of a plan or of planning.
    Planning,
    /// The variables are not JSON, or not values of the types the operation defines them
    /// with.
    Variables,
    /// A subscription could not be opened: the arguments of its field could not be made,
    /// or the kernel that opens it failed. That kernel may have run, and nothing else has.
    Source,
}

/// A request that was refused before its operation ran: at which step, and every reason that
/// was found there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub step: Step,
    pub errors: ErrorList,
}

impl Refusal {
    /// The errors as the JSON array that a response has as its `errors`: each with its
    /// message and, where it has a place in the document, its `locations`.
    pub fn errors_json(&self) -> Vec<u8> {
        self.errors_json_with(&|_| None)
    }

    /// [`errors_json`](Refusal::errors_json), with what `extensions` says of an error that a
    /// resolver failed with ([`Error::failure`]) as its `extensions`, as
    /// [`Reply::to_json_with`] has it.
    pub fn errors_json_with(&self, extensions: &dyn Fn(&ExecutionError) -> Option<Value>) -> Vec<u8> {
        let mut out = vec![b'['];
        for (number, error) in self.errors.iter().enumerate() {
            out.extend_from_slice(if number == 0 { b"{\"message\":" } else { b",{\"message\":" });
            write_json_str(&mut out, error.message());
            if let Some(location) = error.location() {
                out.extend_from_slice(format!(",\"locations\":[{{\"line\":{},\"column\":{}}}]", location.line, location.column).as_bytes());
            }
            write_extensions(&mut out, error.failure().and_then(extensions).as_ref());
            out.push(b'}');
        }
        out.push(b']');
        out
    }
}

/// Writes the member `extensions` of an error or of a response, if there is an object to
/// write.
fn write_extensions(out: &mut Vec<u8>, extensions: Option<&Value>) {
    if let Some(object @ Value::Object(_)) = extensions {
        out.extend_from_slice(b",\"extensions\":");
        crate::json::write(out, object, Value::MAX_DEPTH);
    }
}

/// What a request is answered with.
pub enum Reply {
    /// The request was wrong, and nothing ran.
    Refused(Refusal),
    /// The operation ran: its data, and the errors of the fields that failed.
    Answered(Response),
}

impl Reply {
    /// Whether the request was refused before anything ran.
    pub fn is_refused(&self) -> bool {
        matches!(self, Reply::Refused(_))
    }

    /// The response as the specification has it, in JSON: `errors` if there are any, each
    /// with its message and where it applies, and `data` if the operation ran.
    ///
    /// An error says its place in the document, as `locations`: an error of a request where
    /// what is wrong is written, an error of a field where the field is selected. A field
    /// that is selected more than once is said to be at the first of its selections that the
    /// request includes, in the order in which the specification collects the fields of an
    /// object: one in a fragment that is spread before another counts before it, wherever the
    /// fragment is written. An error of a field also says its `path` in the response.
    pub fn to_json(&self) -> Vec<u8> {
        self.to_json_with(&|_| None, None)
    }

    /// Writes [`to_json`](Reply::to_json) to the end of `out`.
    pub fn write_json(&self, out: &mut Vec<u8>) {
        self.write_json_with(out, &|_| None, None);
    }

    /// [`to_json`](Reply::to_json), with `extensions`: those of its errors and its own.
    ///
    /// What `errors` says of an error is that error's `extensions`. It is asked about each
    /// error that is listed for an operation that ran, those of fields and the one that says
    /// that a response was too large, and about the error that a subscription could not be
    /// opened for. Any other error of a request that was refused is the library's own, and it
    /// is not asked about those. An error has the value its failure kept
    /// ([`Error::source`](manifold_engine::Error::source)), for this to read:
    ///
    /// ```
    /// # use manifold_plan::Reply;
    /// # use manifold_schema::Value;
    /// # #[derive(Debug)] struct Denied { code: &'static str }
    /// # fn written(reply: &Reply) -> Vec<u8> {
    /// let code = |error: &manifold_engine::Error| {
    ///     let denied = error.source::<Denied>()?;
    ///     Some(Value::Object(vec![("code".into(), denied.code.into())]))
    /// };
    /// reply.to_json_with(&code, None)
    /// # }
    /// ```
    ///
    /// `extensions` is the response's own, beside its `errors` and its `data`. Both are an
    /// object of the schema's language ([`Value::Object`]), written as JSON. Anything else is
    /// not written.
    pub fn to_json_with(&self, errors: &dyn Fn(&ExecutionError) -> Option<Value>, extensions: Option<&Value>) -> Vec<u8> {
        // Room for the data, which is most of a long response, and for what goes around it. An
        // error takes about what is counted for it here.
        let room = match self {
            Reply::Answered(response) => response.data.len() + 32 + 128 * response.errors.len(),
            Reply::Refused(refusal) => 32 + 128 * refusal.errors.len(),
        };
        let mut out = Vec::with_capacity(room);
        self.write_json_with(&mut out, errors, extensions);
        out
    }

    /// Writes [`to_json_with`](Reply::to_json_with) to the end of `out`.
    pub fn write_json_with(&self, out: &mut Vec<u8>, errors: &dyn Fn(&ExecutionError) -> Option<Value>, extensions: Option<&Value>) {
        let message = |out: &mut Vec<u8>, number: usize, message: &str| {
            out.extend_from_slice(if number == 0 { b"{\"message\":" } else { b",{\"message\":" });
            write_json_str(out, message);
        };
        let locations = |out: &mut Vec<u8>, line: u32, column: u32| out.extend_from_slice(format!(",\"locations\":[{{\"line\":{line},\"column\":{column}}}]").as_bytes());
        match self {
            Reply::Refused(refusal) => {
                out.extend_from_slice(b"{\"errors\":");
                out.extend_from_slice(&refusal.errors_json_with(errors));
            }
            Reply::Answered(response) => {
                out.push(b'{');
                if !response.errors.is_empty() || response.unlisted > 0 {
                    out.extend_from_slice(b"\"errors\":[");
                    for (number, error) in response.errors.iter().enumerate() {
                        message(out, number, &error.message);
                        if let Some(place) = error.place {
                            locations(out, place.line, place.column);
                        }
                        // An error of the response as a whole is at no place in it.
                        if !error.path.is_empty() {
                            out.extend_from_slice(b",\"path\":");
                            out.extend_from_slice(error.path_json().as_bytes());
                        }
                        write_extensions(out, errors(error).as_ref());
                        out.push(b'}');
                    }
                    if response.unlisted > 0 {
                        let more = match response.unlisted {
                            1 => "1 more error is not listed".to_owned(),
                            more => format!("{more} more errors are not listed"),
                        };
                        message(out, response.errors.len(), &more);
                        out.push(b'}');
                    }
                    out.extend_from_slice(b"],");
                }
                out.extend_from_slice(b"\"data\":");
                out.extend_from_slice(&response.data);
            }
        }
        write_extensions(out, extensions);
        out.push(b'}');
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&String::from_utf8_lossy(&self.to_json()))
    }
}

/// The plans that are kept, by the text of their documents.
struct Cache {
    /// By the hash of the document, which more than one may have.
    kept: HashMap<u64, Vec<Kept>>,
    /// How many plans are kept, and what they weigh together.
    plans: usize,
    weight: usize,
    most_plans: usize,
    most_weight: usize,
    /// Counts the times the cache was looked into: what a plan was last used at.
    clock: u64,
}

/// One plan of a document.
struct Kept {
    document: Box<str>,
    /// The name the operation was asked for by.
    operation: Option<Box<str>>,
    plan: Arc<OperationPlan>,
    weight: usize,
    used: u64,
}

impl Kept {
    fn is_of(&self, document: &str, operation: Option<&str>) -> bool {
        self.operation.as_deref() == operation && *self.document == *document
    }
}

impl Cache {
    fn find(&mut self, key: u64, document: &str, operation: Option<&str>) -> Option<Arc<OperationPlan>> {
        self.clock += 1;
        let kept = self.kept.get_mut(&key)?.iter_mut().find(|kept| kept.is_of(document, operation))?;
        kept.used = self.clock;
        Some(kept.plan.clone())
    }

    fn keep(&mut self, key: u64, document: &str, operation: Option<&str>, plan: Arc<OperationPlan>) {
        // The text is kept once for each plan of it, which is once for all but a document
        // with several operations.
        let weight = document.len().saturating_add(plan.weight());
        // What would take a good part of the room by itself is not kept, so that one large
        // document does not put the others out.
        if self.most_plans == 0 || weight > self.most_weight / 8 {
            return;
        }
        // Another request may have planned the same in the meantime.
        if self.kept.get(&key).is_some_and(|plans| plans.iter().any(|kept| kept.is_of(document, operation))) {
            return;
        }
        while self.plans >= self.most_plans || self.weight.saturating_add(weight) > self.most_weight {
            if !self.drop_oldest() {
                break;
            }
        }
        self.clock += 1;
        let kept = Kept { document: document.into(), operation: operation.map(Into::into), plan, weight, used: self.clock };
        self.kept.entry(key).or_default().push(kept);
        self.plans += 1;
        self.weight += weight;
    }

    /// Lets go of the plan that was used longest ago. Returns whether there was one.
    fn drop_oldest(&mut self) -> bool {
        let oldest = self.kept.iter().flat_map(|(key, plans)| plans.iter().map(|kept| (kept.used, *key))).min_by_key(|(used, _)| *used);
        let Some((used, key)) = oldest else { return false };
        let plans = self.kept.get_mut(&key).expect("the document was just found");
        let at = plans.iter().position(|kept| kept.used == used).expect("the plan was just found");
        let kept = plans.swap_remove(at);
        if plans.is_empty() {
            self.kept.remove(&key);
        }
        self.plans -= 1;
        self.weight -= kept.weight;
        true
    }
}
