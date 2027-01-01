//! Whatever a client sends, a service answers with a response: random documents, valid ones
//! and damaged ones, with random variables, as they are and damaged. The reply is what taking
//! the steps by hand gives, whatever the cache holds at the time.

mod common;
mod reference;
mod service_kit;

use std::collections::BTreeMap;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use common::{Random, Text, cases, generate, space, text};
use manifold_engine::{Budget as Points, Context, Request, Response};
use manifold_plan::*;
use manifold_schema::{OperationType, Schema};
use manifold_syntax::{Document, Location};
use reference::*;
use service_kit::written;

/// How many plans the cache has room for: fewer than there are documents in turn.
const ROOM: usize = 3;

/// A step and the reasons it gives, each as its message and its place.
type Refused = (Step, Vec<(String, Option<Location>)>);

fn refused(step: Step, errors: &ErrorList) -> Refused {
    (step, errors.iter().map(|error| (error.message().to_owned(), error.location())).collect())
}

/// What a client sends.
struct Sent {
    document: String,
    name: Option<String>,
    variables: Option<String>,
    /// The room its request has for errors.
    errors: usize,
}

/// A service over one random world, and a second map of the same kernels, to do by hand what
/// the service does.
struct Server {
    schema: Arc<Schema>,
    service: Service,
    map: KernelMap,
    world: Arc<World>,
    feed: Arc<Feed>,
}

impl Server {
    fn new(random: &mut Random) -> Server {
        let schema: Arc<Schema> = Arc::new(common::read(common::SCHEMA));
        let kinds = Kinds::Mixed(random.next());
        let [served, map] = [(); 2].map(|()| kernels(&schema, kinds, &Arc::default()));
        let world = Arc::new(World::random(&schema, random));
        let feed = Arc::new(Feed::random(&schema, &world, random));
        let root = |operation| {
            let node = &world.nodes[world.first(schema.root(operation).unwrap().id())];
            Node { ty: node.ty, number: node.number, values: node.values.clone() }
        };
        let builder =
            Service::builder(served).query(root(OperationType::Query)).mutation(root(OperationType::Mutation)).subscription(root(OperationType::Subscription)).cache(ROOM, 64 << 20);
        let service = builder.build().unwrap_or_else(|errors| panic!("{errors}"));
        Server { schema, service, map, world, feed }
    }

    /// Runs the request that `make` makes of a context over this world.
    fn run<'a, F: Future>(&self, context: &'a mut Option<Context>, errors: usize, make: impl FnOnce(Request<'a>) -> F) -> F::Output {
        let clock = Arc::new(Clock::default());
        let context = context.insert(Context::new().with(self.world.clone()).with(self.feed.clone()).with(clock.clone()));
        run(&clock, make(Request::new(context).budget(Points { errors, ..Points::UNLIMITED })))
    }

    /// The plan of the operation that is asked for.
    fn plan(&self, sent: &Sent) -> Result<OperationPlan, Refused> {
        let one = |step, error: Error| (step, vec![(error.message().to_owned(), error.location())]);
        let document: Document = sent.document.parse().map_err(|error: manifold_syntax::Error| (Step::Syntax, vec![(error.message().to_owned(), Some(error.location()))]))?;
        let set = OperationSet::bind(&self.schema, &document, Budget { errors: 100, ..Budget::UNLIMITED }).map_err(|errors| refused(Step::Validation, &errors))?;
        let operation = set.operation(sent.name.as_deref()).map_err(|error| one(Step::Operation, error))?;
        self.map.plan(operation, Budget::UNLIMITED).map_err(|error| one(Step::Planning, error))
    }

    /// The object that an operation of a kind starts at.
    fn root(&self, operation: OperationType) -> &Node {
        &self.world.nodes[self.world.first(self.schema.root(operation).unwrap().id())]
    }

    fn variables(&self, plan: &OperationPlan, sent: &Sent) -> Result<VariableSet, Refused> {
        VariableSet::read(&self.schema, plan.variables(), sent.variables.as_deref().unwrap_or("null")).map_err(|errors| refused(Step::Variables, &errors))
    }

    /// Where the document selects the one field of a subscription first.
    fn root_field(&self, sent: &Sent) -> Location {
        fn first(set: SelectionSet<'_>) -> Option<manifold_syntax::Span> {
            set.selections().find_map(|selection| match selection {
                Selection::Field(field) => Some(field.span()),
                Selection::Fragment(fragment) => first(fragment.selection_set()),
            })
        }
        let set = OperationSet::bind(&self.schema, &sent.document.parse().unwrap(), Budget::UNLIMITED).unwrap();
        let span = first(set.operation(sent.name.as_deref()).unwrap().selection_set()).expect("a subscription selects a field");
        Location::of(&sent.document, span.start)
    }

    /// What is to come of a request, without the service.
    fn by_hand(&self, sent: &Sent) -> Result<Response, Refused> {
        let plan = self.plan(sent)?;
        let variables = self.variables(&plan, sent)?;
        if plan.operation_type() == OperationType::Subscription {
            let message = "a subscription is answered once for each event: it is started with `subscribe`, and not executed";
            return Err((Step::Operation, vec![(message.to_owned(), Some(self.root_field(sent)))]));
        }
        let root = self.root(plan.operation_type());
        Ok(self.run(&mut None, sent.errors, |request| plan.execute(&self.map, root, variables, request)))
    }

    /// The replies to a request that subscribes, or why it is refused.
    fn subscribe(&self, sent: &Sent) -> Result<Vec<Response>, Refused> {
        self.run(&mut None, sent.errors, |request| async move {
            let subscribed = self.service.subscribe(&sent.document, sent.name.as_deref(), sent.variables.as_deref(), request).await;
            let mut subscription = subscribed.map_err(|refusal| refused(refusal.step, &refusal.errors))?;
            let mut replies = Vec::new();
            while let Some(reply) = subscription.next().await {
                written(&reply);
                let Reply::Answered(response) = reply else { panic!("an event is refused") };
                replies.push(response);
                assert!(replies.len() < 100, "no source here has so many events");
            }
            Ok(replies)
        })
    }

    /// The same without the service.
    fn subscribe_by_hand(&self, sent: &Sent) -> Result<Vec<Response>, Refused> {
        let plan = self.plan(sent)?;
        let variables = self.variables(&plan, sent)?;
        let root = self.root(plan.operation_type());
        self.run(&mut None, sent.errors, |request| async move {
            if plan.operation_type() != OperationType::Subscription {
                return Ok(vec![plan.execute(&self.map, root, variables, request).await]);
            }
            let opened = plan.open(&self.map, root, variables.clone(), request).await;
            let at = Some(self.root_field(sent));
            let mut source = opened.map_err(|errors| (Step::Source, errors.into_iter().map(|error| (error.message, at)).collect()))?;
            let mut replies = Vec::new();
            while let Some(event) = poll_fn(|cx| source.poll_next(cx)).await {
                replies.push(plan.execute_event(&self.map, root, variables.clone(), event, request).await);
            }
            Ok(replies)
        })
    }

    /// Sends a request to `subscribe` and checks the replies. Returns what came of it.
    #[track_caller]
    fn check_subscribe(&self, sent: &Sent) -> &'static str {
        let said = |response: &Response| (String::from_utf8(response.data.clone()).unwrap(), response.errors.clone(), response.unlisted, response.cut);
        let [replies, expected] = [self.subscribe(sent), self.subscribe_by_hand(sent)].map(|replies| replies.map(|replies| replies.iter().map(said).collect::<Vec<_>>()));
        assert_eq!(replies, expected);
        match replies {
            Err((Step::Source, _)) => "subscribed: refused by the source",
            Err(_) => "subscribed: refused",
            Ok(replies) if replies.len() == 1 => "subscribed: one reply",
            Ok(_) => "subscribed: none or several",
        }
    }

    /// Sends a request and checks its reply. Returns what came of it.
    #[track_caller]
    fn check(&self, sent: &Sent) -> &'static str {
        let reply = self.run(&mut None, sent.errors, |request| self.service.execute(&sent.document, sent.name.as_deref(), sent.variables.as_deref(), request));
        written(&reply);
        match (reply, self.by_hand(sent)) {
            (Reply::Refused(refusal), Err(expected)) => {
                assert_eq!(refused(refusal.step, &refusal.errors), expected);
                assert!(!refusal.errors.is_empty() && refusal.errors.iter().all(|error| !error.message().trim().is_empty()));
                match refusal.step {
                    Step::Syntax => "refused: syntax",
                    Step::Validation => "refused: validation",
                    Step::Operation => "refused: operation",
                    Step::Planning => "refused: planning",
                    Step::Variables => "refused: variables",
                    Step::Source => panic!("nothing is opened to be executed"),
                }
            }
            (Reply::Answered(response), Ok(expected)) => {
                assert_eq!(std::str::from_utf8(&response.data), std::str::from_utf8(&expected.data));
                assert_eq!((response.errors, response.unlisted, response.cut), (expected.errors, expected.unlisted, expected.cut));
                match (response.unlisted, &response.data[..]) {
                    (0, b"null") => "answered: no data",
                    (0, _) => "answered",
                    _ => "answered: errors not listed",
                }
            }
            (reply, expected) => panic!("the service replies {reply:?}, and by hand it is {:?}", expected.map(|response| String::from_utf8(response.data))),
        }
    }
}

// ---- What is sent -----------------------------------------------------------------------

/// Drops, doubles or swaps one of `items`, or a few that stand together.
fn damage<T: Clone>(items: &mut Vec<T>, random: &mut Random) {
    if items.is_empty() {
        return;
    }
    let at = random.below(items.len());
    let run = at..(at + random.pick(&[1, 1, 1, 2, 5])).min(items.len());
    match random.below(3) {
        0 => drop(items.drain(run)),
        1 => {
            let copy = items[run].to_vec();
            items.splice(at..at, copy);
        }
        _ => {
            let other = random.below(items.len());
            items.swap(at, other);
        }
    }
}

/// The same for the bytes of a text. What is no UTF-8 then is what stands for that.
fn damaged(text: &str, random: &mut Random) -> String {
    let mut bytes = text.as_bytes().to_vec();
    for _ in 0..random.pick(&[1, 1, 2, 4]) {
        damage(&mut bytes, random);
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn document(definitions: &[Text], random: &mut Random) -> String {
    match random.below(6) {
        0 => damaged(&text(definitions, random), random),
        1 => {
            let mut tokens: Vec<&str> = definitions.iter().flat_map(|definition| &definition.tokens).map(String::as_str).collect();
            damage(&mut tokens, random);
            space(tokens, random)
        }
        _ => text(definitions, random),
    }
}

/// The name of an operation: mostly one that the document has, if it has one with a name.
fn name(document: &str, random: &mut Random) -> Option<String> {
    if random.once_in(12) {
        return random.pick(&[None, Some("Nowhere"), Some(""), Some("F0")]).map(str::to_owned);
    }
    let read: Document = document.parse().ok()?;
    let names = read.definitions().iter().filter_map(|definition| match definition {
        manifold_syntax::Definition::Operation(operation) => Some(operation.name().map(|name| name.as_str().to_owned())),
        _ => None,
    });
    let names = Vec::from_iter(names);
    if names.is_empty() { None } else { names[random.below(names.len())].clone() }
}

/// The variables for a request: mostly of the types that the operation defines.
fn variables(server: &Server, sent: &Sent, random: &mut Random) -> Option<String> {
    if random.once_in(15) {
        let any = ["", "[]", "nul", "{", "{\"v0\": }", "{\"v0\": 1e999, \"v0\": 2}", "\"\\ud800\"", "\u{0}", "{\"v1\": [[[[{\"a\": [null]}]]]]}", "-"];
        return Some(random.pick(&any).to_owned());
    }
    let plan = server.plan(sent).ok()?;
    let definitions = plan.variables().iter().map(|variable| (variable.name(), variable.ty(), variable.default_value().is_some()));
    if plan.variables().is_empty() && random.maybe() {
        return None;
    }
    let text = given(&server.schema, definitions, random).text;
    Some(if random.once_in(8) { damaged(&text, random) } else { text })
}

// ---- The tests --------------------------------------------------------------------------

/// Each document comes a few times, among others, with other names and variables, so that some
/// plans are found in the cache and some were put out of it.
#[test]
fn every_request_is_replied_to() {
    let mut tally: BTreeMap<&str, u64> = BTreeMap::new();
    let (servers, requests) = (cases(25, 250), 200);
    for seed in 0..servers {
        let mut random = Random::new(seed);
        let server = Server::new(&mut random);
        let mut documents: Vec<String> = Vec::new();
        for number in 0..requests {
            if documents.len() < 2 * ROOM || random.once_in(3) {
                let new = document(&generate(seed * requests + number), &mut random);
                if documents.len() == 2 * ROOM { documents[random.below(2 * ROOM)] = new } else { documents.push(new) }
            }
            let document = documents[random.below(documents.len())].clone();
            let name = name(&document, &mut random);
            let mut sent = Sent { document, name, variables: None, errors: random.pick(&[usize::MAX, usize::MAX, 1, 0]) };
            sent.variables = variables(&server, &sent, &mut random);
            match catch_unwind(AssertUnwindSafe(|| [server.check(&sent), server.check_subscribe(&sent)])) {
                Ok(both) => both.into_iter().for_each(|what| *tally.entry(what).or_default() += 1),
                Err(_) => panic!("request {number} of seed {seed} fails, as said above: {:?} with {:?}\n{:?}\n{}", sent.name, sent.variables, sent.document, sent.document),
            }
        }
    }
    eprintln!("{tally:?}");
    for (what, share) in [
        ("answered", 5),
        ("answered: no data", 200),
        ("answered: errors not listed", 100),
        ("refused: syntax", 50),
        ("refused: validation", 100),
        ("refused: operation", 100),
        ("refused: variables", 50),
        ("subscribed: refused by the source", 1_000),
        ("subscribed: one reply", 5),
        ("subscribed: none or several", 50),
    ] {
        assert!(tally.get(what).copied().unwrap_or(0) >= servers * requests / share, "too few are {what}: {tally:?}");
    }
}

/// Texts that are no documents at all, as a document, a name and variables.
#[test]
fn texts_of_any_characters() {
    let characters: Vec<char> = "\"\\{}[]()#.$@!-:=,0e_ \n\r\0\u{feff}aé字😀".chars().collect();
    let mut random = Random::new(7);
    let server = Server::new(&mut random);
    for _ in 0..cases(1_500, 60_000) {
        let any = |random: &mut Random| String::from_iter((0..random.below(12)).map(|_| random.pick(&characters)));
        let document = if random.maybe() { any(&mut random) } else { "{ __typename }".to_owned() };
        let name = random.maybe().then(|| any(&mut random));
        let sent = Sent { document, name, variables: Some(any(&mut random)), errors: usize::MAX };
        let check = catch_unwind(AssertUnwindSafe(|| server.check(&sent)));
        assert!(check.is_ok(), "this fails, as said above: {:?}, {:?}, {:?}", sent.document, sent.name, sent.variables);
    }
}
