//! Planned execution against a second executor, which does for every object what the
//! specification says and plans nothing (`reference`). Both run the same random documents
//! over the same random data with the same random variables, and have to answer the same:
//! the data, and every error with its path and with the place of its field in the document.
//!
//! A few requests with their responses written out by hand hold both to account.
//!
//! Subscriptions are held against the specification's `Subscribe` in the same way, through a
//! service: the arguments that a source is opened with, or the error that it is refused with,
//! and the response to every event.
//!
//! A case that fails says its seed. `DIFFERENTIAL_SEED=17 cargo test -p manifold-plan --test
//! differential replay -- --nocapture` runs that case alone and shows it. A subscription is
//! `DIFFERENTIAL_SUBSCRIPTION=17`.

mod common;
mod reference;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, OnceLock};

use common::{Random, cases, parse, read};
use manifold_engine::{Context, Request};
use manifold_plan::*;
use manifold_schema::{OperationType, Schema, Value};
use reference::*;

// ---- Schemas ----------------------------------------------------------------------------

/// Objects, interfaces of interfaces and unions, with fields that object types narrow and
/// give arguments and defaults of their own.
const ABSTRACT: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Node { id(short: Boolean = true): ID! next(first: Int = 1): Node }
    interface Named { name(size: Int = 10): String }
    interface Entity implements Node & Named { id(short: Boolean = true): ID! name(size: Int = 10): String next(first: Int = 1): Node related(first: Int! = 5): [Node!] }
    type User implements Entity & Node & Named {
        id(short: Boolean = false): ID! name(size: Int = 20, case: Case = UPPER): String next(first: Int): User related(first: Int! = 6, of: Case): [User!]
        best: User! friends(first: Int): [User!]! score: Float active: Boolean!
    }
    type Post implements Entity & Node & Named {
        id(short: Boolean = true): ID! name(size: Int): String next(first: Int = 2): Post related(first: Int! = 5): [Node!]
        author: User! topics: [Topic] score: Int
    }
    type Bot implements Named { name(size: Int = 10): String! owner: Named version: Int! score: Float! }
    enum Case { UPPER LOWER }
    union Topic = User | Bot
    union Result = User | Post | Bot
    type Query { node(id: ID): Node nodes(first: Int = 2): [Node]! named: Named! entity: Entity search(text: String = "a"): [Result!]! viewer: User again: Query }
    type Mutation { rename(name: String = "n"): Named post(on: Case! = LOWER): Post! add: Result again: Query! }
"#;

/// Lists of lists of every kind of thing, with nulls allowed and not at every level.
const LISTS: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Cell { value(add: Int = 1): Int row: [Cell!] }
    type Plain implements Cell { value(add: Int = 1): Int row: [Plain!] grid: [[Cell]] }
    type Strict implements Cell { value(add: Int = 2): Int! row: [Cell!]! grid: [[Strict!]!]! tags(like: [String!]): [String!]! }
    union Any = Plain | Strict
    type Query {
        ints: [Int] strict: [Int!]! deep(at: [[Int!]]): [[[Int!]]!] floats: [[Float!]!]! ids(of: [ID!]! = [1]): [[ID]!]
        cells: [Cell!] grid(at: [[Int]!]! = [[1]]): [[Cell!]!] any: [[Any]!]! plain: [Plain!]! rows: [[Strict!]]
    }
    type Mutation { fill(with: [Int!]): [[Cell!]!]! clear: [Int!] one: Any }
"#;

/// Input objects in input objects, with defaults at every level, and values of every type.
const INPUTS: &str = r#"
    schema { query: Query mutation: Mutation }
    scalar Json
    enum Day { MON TUE WED }
    input Filter { text: String limit: Int! = 10 day: Day = MON days: [Day!] near: Point = { x: 1 } both: [Filter!] not: Filter extra: Json }
    input Point { x: Float! y: Float! = 2.5 label: String = null }
    input Key @oneOf { id: ID name: String at: Point }
    type Query {
        find(filter: Filter, by: Key): String all(filter: Filter! = { text: "all" }, days: [Day!]! = MON): [Hit!]
        pick(day: Day! = TUE, or: [[Day]] = [[WED]]): Day json(value: Json = { a: [1] }, more: [Json!]): Json need(id: ID!, at: Point!): Hit
        flag(on: Boolean! = false, off: Boolean): Boolean! number(x: Float = 1, n: Int): Float
    }
    type Hit { text(filter: Filter, size: Int! = 3): String! again(by: Key): Hit next(points: [Point!]): [Hit] json(value: Json): Json! }
    type Mutation { save(filter: Filter = { near: null }, key: Key!): Hit drop(ids: [ID!]!): [ID!] }
"#;

/// Nothing is nullable near the root, so that a null anywhere can cost all of `data`.
const STRICT: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Thing { id: ID! owner: Person! }
    type Person implements Thing { id: ID! owner: Person! name(upper: Boolean! = false): String! things: [Thing!]! spare: Thing }
    type Item implements Thing { id: ID! owner: Person! weight: Float! parts(first: Int): [Item!]! whole: Item }
    type Query { me: Person! thing(id: ID! = 1): Thing! things: [Thing!]! maybe: Thing count: Int! }
    type Mutation { make(name: String! = "x"): Item! take: Person! drop: Boolean! maybe: Item }
"#;

/// An argument of an interface that is of a non-null type with a default, which one of the
/// object types has not, and one that the interface has not and an object type has.
const DEFAULTS: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Page { rows(first: Int! = 5, after: ID): String links(first: Int!): [Page!] }
    type Book implements Page { rows(first: Int!, after: ID = "b"): String links(first: Int! = 3): [Book!] title: String! }
    type Site implements Page { rows(first: Int! = 9, after: ID, wide: Boolean = true): String! links(first: Int!): [Page!] }
    type Query { page: Page! pages(first: Int! = 2): [Page] book: Book }
    type Mutation { open(at: Int!): Page }
"#;

/// Enums at every kind of place, and scalars with a rule (`reference::rule`) given as they are,
/// in lists, in input objects and as defaults.
const LEAVES: &str = r#"
    schema { query: Query mutation: Mutation }
    scalar Even
    scalar Range
    scalar Json
    enum Color { RED GREEN BLUE }
    enum Size { S M L }
    enum One { ONLY }
    input Paint { color: Color = RED even: Even! = 4 range: Range many: [Even] = 2 more: Paint }
    interface Painted { color: Color! sizes(of: [Size!] = [S, M]): [Size] }
    type Wall implements Painted { color: Color! sizes(of: [Size!] = [S, M]): [Size] half(of: Even = 2): String grid: [[Color!]!] next(by: Range): Wall only: One! }
    type Door implements Painted { color: Color! sizes(of: [Size!] = L, by: Even): [Size!]! opens(at: Range! = { from: 0, to: 4 }, steps: [Even!]): Color }
    union Thing = Wall | Door
    type Query {
        wall: Wall painted: [Painted!] color(like: Paint): Color even(of: Even!, or: [[Even]]): String size: Size
        thing(in: Range, paint: Paint = { range: { from: 1, to: 2 } }): Thing json(value: Json): Json
    }
    type Mutation { paint(with: Paint!): Wall! pick(of: [Range!]!): Color size: Size }
"#;

const SCHEMAS: [&str; 6] = [ABSTRACT, LISTS, INPUTS, STRICT, DEFAULTS, LEAVES];

/// Each schema, read once, with the checks of its scalars.
fn schemas() -> &'static [Arc<Schema>; 6] {
    static READ: OnceLock<[Arc<Schema>; 6]> = OnceLock::new();
    READ.get_or_init(|| SCHEMAS.map(|text| Arc::new(with_rules(text))))
}

/// The same without the checks, for the reference, which has the rules by itself.
fn unchecked() -> &'static [Schema; 6] {
    static READ: OnceLock<[Schema; 6]> = OnceLock::new();
    READ.get_or_init(|| SCHEMAS.map(read))
}

/// What the check of a scalar says of a value that breaks its rule.
const BROKEN: &str = "it breaks the rule";

fn with_rules(text: &str) -> Schema {
    let mut b = Schema::builder();
    b.document(&parse(text));
    for scalar in ["Even", "Range"].into_iter().filter(|scalar| text.contains(&format!("scalar {scalar}\n"))) {
        let id = b.named(scalar);
        let _ = b.ty(id).check(move |value| if rule(scalar, value) { Ok(()) } else { Err(BROKEN.to_owned()) });
    }
    b.build().unwrap_or_else(|errors| panic!("{errors}"))
}

// ---- One case ---------------------------------------------------------------------------

/// What came of the cases.
#[derive(Default)]
struct Tally(BTreeMap<&'static str, usize>);

impl Tally {
    fn count(&mut self, what: &'static str) {
        *self.0.entry(what).or_default() += 1;
    }

    #[track_caller]
    fn has(&self, what: &str, least: usize) {
        let number = self.0.get(what).copied().unwrap_or(0);
        assert!(number >= least, "there are {number} of `{what}`, and should be {least}: {:?}", self.0);
    }
}

/// Says which case it is that panics, whoever panics.
struct Case {
    /// The variable of the environment that runs a case like it.
    replay: &'static str,
    seed: u64,
    said: String,
}

impl Drop for Case {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("in the case of {}={}:\n{}", self.replay, self.seed, self.said);
        }
    }
}

/// Runs the case of `seed`: one document, planned once, for a few requests over two worlds.
fn case(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(seed);
    let number = (seed % SCHEMAS.len() as u64) as usize;
    let (schema, unchecked) = (&schemas()[number], &unchecked()[number]);
    let text = document(schema, random.next());
    let mut case = Case { replay: "DIFFERENTIAL_SEED", seed, said: text.clone() };
    let set = match OperationSet::bind(schema, &parse(&text), Budget::UNLIMITED) {
        Ok(set) => set,
        Err(errors) => {
            if errors.iter().any(|error| error.message().contains(BROKEN)) {
                tally.count("literal that breaks a rule");
            }
            return tally.count("document that does not bind");
        }
    };
    tally.count("document");
    let operation = set.operation(None).expect("there is one operation");
    let kinds = random.pick(&[Kinds::Pure, Kinds::Effect, Kinds::Mixed(seed), Kinds::Mixed(seed), Kinds::Mixed(seed)]);
    let answers = Arc::new(Answers::default());
    let map = kernels(schema, kinds, &answers);
    let plan = match map.plan(operation, Budget::UNLIMITED) {
        Ok(plan) => plan,
        Err(error) => {
            assert!(error.message().contains("more than 63 combinations"), "{error}");
            return tally.count("document with too many conditions");
        }
    };
    let worlds = [(); 2].map(|()| Arc::new(World::random(schema, &mut random)));
    for number in 0..4 {
        let world = &worlds[number % 2];
        let definitions = operation.variables().iter().map(|variable| (variable.name(), variable.ty(), variable.default_value().is_some()));
        let given = given(schema, definitions, &mut random);
        case.said = format!("{text}\nvariables: {}\nkernels: {kinds:?}, request {number}\n{plan}", given.text);

        let variables = VariableSet::read(schema, plan.variables(), &given.text);
        let expected = coerce_variables(unchecked, operation, &given.values);
        let (variables, expected) = match (variables, expected) {
            (Ok(variables), Some(expected)) => (variables, expected),
            (Err(errors), None) => {
                tally.count("request error");
                if errors.iter().any(|error| error.message().contains(BROKEN)) {
                    tally.count("variable that breaks a rule");
                }
                continue;
            }
            (Ok(_), None) => panic!("the reference refuses the variables, and the library does not"),
            (Err(errors), Some(_)) => panic!("the library refuses the variables, and the reference does not: {errors}"),
        };
        assert!(variables.iter().eq(expected.iter().map(|(name, value)| (&**name, value))), "the variables are {variables:?} and {expected:?}");

        let root = world.first(operation.root_type());
        let clock = Arc::new(Clock::default());
        let context = Context::new().with(world.clone()).with(clock.clone());
        let response = run(&clock, plan.execute(&map, &world.nodes[root], variables, Request::new(&context)));
        let expected = execute(unchecked, set.source(), operation, &expected, world, root);
        if let Err(difference) = compare(&response, &expected) {
            panic!("{difference}");
        }

        tally.count("request");
        if operation.operation_type() == OperationType::Mutation {
            tally.count("mutation");
        }
        for (directive, name) in &expected.null_conditions {
            // Where the default is true, null and the default select different things.
            let default = operation.variable(name).and_then(|variable| variable.default_value()).and_then(Value::as_bool);
            tally.count(match (*directive, default) {
                ("skip", Some(true)) => "null for a skip, true by default",
                ("skip", _) => "null for a skip, false by default",
                (_, Some(true)) => "null for an include, true by default",
                _ => "null for an include, false by default",
            });
        }
        if expected.data == Json::Null {
            tally.count("data is null");
        }
        if expected.errors.len() > 1 {
            tally.count("several errors");
        }
        for error in &response.errors {
            if error.message.contains(BROKEN) {
                tally.count("argument that breaks a rule");
            }
            if error.message.contains("has no such value") {
                tally.count("name that an enum has not");
            }
        }
        for error in &expected.errors {
            tally.count("error");
            if error.place.collected != error.place.planned {
                // Only a condition that a request settles can part the two readings.
                assert!(!plan.variables().is_empty(), "{error:?}");
                tally.count("error whose first selection is left out");
            }
            tally.count(match (error.kind, &error.message) {
                (manifold_engine::ErrorKind::Null, _) => "null error",
                (manifold_engine::ErrorKind::Failed, Message::Starts(_)) => "argument error",
                (manifold_engine::ErrorKind::Failed, _) => "failure",
                _ => "wrong value",
            });
        }
    }
    for (what, answers) in ["effect at once", "effect after a wait", "effect row by row"].into_iter().zip(&answers.0) {
        *tally.0.entry(what).or_default() += answers.load(Relaxed);
    }
}

/// Runs the cases of one schema, and checks that they had something to say.
#[track_caller]
fn differential(schema: usize) -> Tally {
    let (mut tally, most) = (Tally::default(), cases(3_000, 60_000) as usize);
    for number in 0..most {
        case((number * SCHEMAS.len() + schema) as u64, &mut tally);
    }
    eprintln!("schema {schema}: {:?}", tally.0);
    tally.has("document", most * 7 / 10);
    tally.has("request", most * 2);
    for what in ["mutation", "several errors", "null error", "failure", "request error"] {
        tally.has(what, most / 50);
    }
    for directive in ["a skip", "an include"] {
        for default in [true, false] {
            tally.has(&format!("null for {directive}, {default} by default"), most / 50);
        }
    }
    for what in ["effect at once", "effect after a wait", "effect row by row"] {
        tally.has(what, most / 10);
    }
    // The place of an error by the specification is another than the library's now and then.
    tally.has("error whose first selection is left out", most / 200);
    tally.has("wrong value", most / 200);
    tally.has("data is null", most / 200);
    tally
}

#[test]
fn abstract_types() {
    let _ = differential(0);
}

#[test]
fn lists_of_lists() {
    let _ = differential(1);
}

#[test]
fn input_values() {
    let _ = differential(2);
}

#[test]
fn nothing_nullable() {
    let _ = differential(3);
}

#[test]
fn defaults_of_interfaces() {
    let _ = differential(4);
}

/// The names that resolvers give for enums, right and wrong, and values that a scalar's rule
/// refuses: in a variable before anything runs, and with a variable in them at the field.
#[test]
fn enums_and_checked_scalars() {
    let tally = differential(5);
    for what in ["name that an enum has not", "variable that breaks a rule", "argument that breaks a rule"] {
        tally.has(what, 100);
    }
    tally.has("literal that breaks a rule", 10);
}

/// The one case that `DIFFERENTIAL_SEED` says, if it says one.
#[test]
fn replay() {
    if let Ok(seed) = std::env::var("DIFFERENTIAL_SUBSCRIPTION") {
        let mut tally = Tally::default();
        subscription_case(seed.parse().expect("the seed is a number"), &mut tally);
        eprintln!("the executors agree about the subscription {seed}: {:?}", tally.0);
    }
    let Ok(seed) = std::env::var("DIFFERENTIAL_SEED") else { return };
    let seed = seed.parse().expect("the seed is a number");
    let mut tally = Tally::default();
    case(seed, &mut tally);
    let schema = &schemas()[(seed % SCHEMAS.len() as u64) as usize];
    eprintln!("the executors agree about {seed}: {:?}\n{}", tally.0, document(schema, Random::new(seed).next()));
}

// ---- Subscriptions ----------------------------------------------------------------------

/// The schema of `text` with a subscription type that has the fields of its query type.
fn with_subscriptions(text: &str) -> String {
    const QUERY: &str = "type Query ";
    let fields = &text[text.find(QUERY).expect("a schema has queries") + QUERY.len()..];
    let mut open = 0;
    let end = fields.bytes().position(|byte| {
        open += i32::from(byte == b'{') - i32::from(byte == b'}');
        open == 0
    });
    let fields = &fields[..=end.expect("the type ends")];
    let root = "mutation: Mutation }";
    assert!(text.contains(root));
    text.replacen(root, "mutation: Mutation subscription: Subscription }", 1) + &format!("    type Subscription {fields}\n")
}

/// Each schema with subscriptions, with the checks of its scalars and without them.
fn subscribing() -> &'static [(Arc<Schema>, Schema); 6] {
    static READ: OnceLock<[(Arc<Schema>, Schema); 6]> = OnceLock::new();
    READ.get_or_init(|| SCHEMAS.map(with_subscriptions).map(|text| (Arc::new(with_rules(&text)), read(&text))))
}

/// Runs the subscription of `seed`: one document, for two requests to each of two services,
/// which have a world and the events in it to themselves.
fn subscription_case(seed: u64, tally: &mut Tally) {
    let mut random = Random::new(!seed);
    let (schema, unchecked) = &subscribing()[(seed % SCHEMAS.len() as u64) as usize];
    let text = subscription(schema, random.next());
    let mut case = Case { replay: "DIFFERENTIAL_SUBSCRIPTION", seed, said: text.clone() };
    let Ok(set) = OperationSet::bind(schema, &parse(&text), Budget::UNLIMITED) else { return tally.count("document that does not bind") };
    tally.count("document");
    let operation = set.operation(None).expect("there is one operation");
    let kinds = random.pick(&[Kinds::Pure, Kinds::Effect, Kinds::Mixed(seed), Kinds::Mixed(!seed)]);
    for number in 0..2 {
        let world = Arc::new(World::random(schema, &mut random));
        let feed = Arc::new(Feed::random(schema, &world, &mut random));
        let root = |operation| {
            let node = &world.nodes[world.first(schema.root(operation).unwrap().id())];
            Node { ty: node.ty, number: node.number, values: node.values.clone() }
        };
        let builder = Service::builder(kernels(schema, kinds, &Arc::default()));
        let builder = builder.query(root(OperationType::Query)).mutation(root(OperationType::Mutation)).subscription(root(OperationType::Subscription));
        let service = builder.build().unwrap_or_else(|errors| panic!("{errors}"));
        for request in 0..2 {
            let definitions = operation.variables().iter().map(|variable| (variable.name(), variable.ty(), variable.default_value().is_some()));
            let given = given(schema, definitions, &mut random);
            case.said = format!("{text}\nvariables: {}\nkernels: {kinds:?}, service {number}, request {request}", given.text);
            let clock = Arc::new(Clock::default());
            let context = Context::new().with(world.clone()).with(feed.clone()).with(clock.clone());
            let subscribed = run(&clock, service.subscribe(&text, None, Some(&given.text), Request::new(&context)));
            let opened = std::mem::take(&mut *feed.opened.lock().unwrap());

            let Some(variables) = coerce_variables(unchecked, operation, &given.values) else {
                let refusal = subscribed.expect_err("the reference refuses the variables");
                assert_eq!((refusal.step, opened.len()), (Step::Variables, 0), "{refusal:?}");
                tally.count("request error");
                continue;
            };
            let expected = subscribe(unchecked, set.source(), operation, &variables, &world, world.first(operation.root_type()), &feed);
            let (mut subscription, arguments, responses) = match (subscribed, expected) {
                (Ok(subscription), Subscribed::Opened { arguments, responses }) => (subscription, arguments, responses),
                (Err(refusal), Subscribed::Refused(raised)) => {
                    assert_eq!((refusal.step, refusal.errors.len()), (Step::Source, 1), "{refusal:?}");
                    let error = &refusal.errors[0];
                    assert!(raised.says(error.message()), "{error} and {raised:?}");
                    // No condition is at the root, so there is one reading of where it is.
                    assert_eq!(raised.place.collected, raised.place.planned);
                    assert_eq!(error.location().map(|at| (at.line, at.column)), Some(raised.place.planned), "{error}");
                    // The kernel is not called where the arguments are wrong.
                    let arguments = matches!(raised.message, Message::Starts(_));
                    assert_eq!(opened.len(), usize::from(!arguments));
                    tally.count(if arguments { "refused for an argument" } else { "refused by the source" });
                    continue;
                }
                (Ok(_), Subscribed::Refused(raised)) => panic!("the reference refuses the subscription: {raised:?}"),
                (Err(refusal), Subscribed::Opened { .. }) => panic!("the library refuses the subscription, and the reference does not: {refusal:?}"),
            };
            assert_eq!(opened, [arguments]);
            assert!(subscription.is_stream());
            tally.count("subscription");
            for expected in &responses {
                let Some(Reply::Answered(response)) = run(&clock, subscription.next()) else { panic!("an event has no answer") };
                if let Err(difference) = compare(&response, expected) {
                    panic!("{difference}");
                }
                tally.count("event");
                if expected.data == Json::Null {
                    tally.count("data is null");
                }
                if !expected.errors.is_empty() {
                    tally.count("event with errors");
                }
            }
            for _ in 0..2 {
                assert!(run(&clock, subscription.next()).is_none());
            }
        }
    }
}

#[test]
fn subscriptions() {
    let (mut tally, most) = (Tally::default(), cases(6_000, 120_000));
    for seed in 0..most {
        subscription_case(seed, &mut tally);
    }
    eprintln!("subscriptions: {:?}", tally.0);
    let most = most as usize;
    for (what, share) in [
        ("document", 2),
        ("subscription", 1),
        ("event", 1),
        ("event with errors", 10),
        ("data is null", 30),
        ("request error", 50),
        ("refused for an argument", 200),
        ("refused by the source", 20),
    ] {
        tally.has(what, most / share);
    }
}

// ---- Responses written out by hand ------------------------------------------------------

const HOUSE: &str = r#"
    schema { query: Query mutation: Mutation }
    interface Node { id: ID! }
    interface Page { rows(first: Int! = 5): String }
    type User implements Node { id: ID! name(size: Int = 3, exact: Boolean): String friends: [User!] best: User! pet: Pet }
    type Dog implements Node { id: ID! owner: User barks: Int! }
    type Cat { lives: Int }
    type Book implements Page { rows(first: Int!): String }
    type Site implements Page { rows(first: Int! = 9): String }
    union Pet = Dog | Cat
    type Query { me: User node: Node pets: [Pet] grid: [[Int!]] all: [User!]! pages: [Page] }
    type Mutation { one: Int two: Int! three: Int }
"#;

fn house() -> &'static Arc<Schema> {
    static READ: OnceLock<Arc<Schema>> = OnceLock::new();
    READ.get_or_init(|| Arc::new(read(HOUSE)))
}

/// Ann is 0 and Bob 1, each the other's best friend. Bob's name fails. Rex is 2, a dog that
/// Ann owns, and Tom is 3, a cat. The rest are the roots and two pages.
fn residents() -> World {
    use Held::*;
    World::of(
        house(),
        &[
            ("User", &[("id", Held::text("ann")), ("name", Echo), ("friends", List(vec![Object(1), Object(0)])), ("best", Object(1)), ("pet", Object(2))]),
            ("User", &[("id", Held::text("bob")), ("name", Held::fails("no name")), ("friends", List(vec![Object(0), Null, Object(1)])), ("best", Null), ("pet", Object(3))]),
            ("Dog", &[("id", Int(7)), ("owner", Object(0)), ("barks", Null)]),
            ("Cat", &[("lives", Int(9))]),
            (
                "Query",
                &[
                    ("me", Object(0)),
                    ("node", Object(2)),
                    ("pets", List(vec![Object(3), Null, Object(2)])),
                    ("grid", List(vec![List(vec![Int(1), Int(2)]), List(vec![Int(3), Null, Int(1 << 40)]), Null, List(vec![])])),
                    ("all", List(vec![Object(0), Object(1)])),
                    ("pages", List(vec![Object(6), Object(7)])),
                ],
            ),
            ("Mutation", &[("one", Held::fails("not one")), ("two", Null), ("three", Int(3))]),
            ("Book", &[("rows", Echo)]),
            ("Site", &[("rows", Echo)]),
        ],
    )
}

/// The response to `text` over [`residents`] is `data` with `errors`, by both executors and
/// whichever fields are effects. An error is its path and its message, or its kind where the
/// data did not fail with a message. One that ends in `...` is the start of an error.
#[track_caller]
fn answers(text: &str, given: &str, data: &str, errors: &[&str]) {
    let (schema, world) = (house(), Arc::new(residents()));
    let set = common::bound(schema, text);
    let operation = set.operation(None).unwrap();
    for kinds in [Kinds::Pure, Kinds::Effect, Kinds::Mixed(1), Kinds::Mixed(2), Kinds::Mixed(3), Kinds::Mixed(4)] {
        let map = kernels(schema, kinds, &Arc::default());
        let plan = map.plan(operation, Budget::UNLIMITED).unwrap();
        let variables = VariableSet::read(schema, plan.variables(), given).unwrap();
        let known: Variables = variables.iter().map(|(name, value)| (name.to_owned(), value.clone())).collect();
        let root = world.first(operation.root_type());
        let clock = Arc::new(Clock::default());
        let context = Context::new().with(world.clone()).with(clock.clone());
        let response = run(&clock, plan.execute(&map, &world.nodes[root], variables, Request::new(&context)));

        let expected = execute(schema, set.source(), operation, &known, &world, root);
        assert_eq!(expected.data, Json::read(data), "the reference is wrong about\n{text}");
        if let Err(difference) = compare(&response, &expected) {
            panic!("{difference}in the document:\n{text}\n{plan}");
        }
        assert_eq!(std::str::from_utf8(&response.data).unwrap(), data, "{text}");
        let said = response.errors.iter().map(|error| match error.kind {
            manifold_engine::ErrorKind::Failed => format!("{} {}", error.path_json(), error.message),
            kind => format!("{} {kind:?}", error.path_json()),
        });
        let said: Vec<String> = said.collect();
        let is = |(said, error): (&String, &&str)| error.strip_suffix("...").map_or(said == error, |start| said.starts_with(start));
        assert!(said.len() == errors.len() && said.iter().zip(errors).all(is), "the errors are {said:?}, and should be {errors:?}\n{text}");
    }
}

#[test]
fn keys_stand_where_they_are_first_selected() {
    let text = "{ me { id ...F name } me { name id pet { ... on Dog { owner { id } } } } } fragment F on User { pet { ... on Dog { id } __typename } id }";
    answers(text, "{}", r#"{"me":{"id":"ann","pet":{"id":"7","__typename":"Dog","owner":{"id":"ann"}},"name":"size=3;"}}"#, &[]);
}

#[test]
fn conditions_move_a_key() {
    let text = "query ($a: Boolean!) { me { name @include(if: $a) id name } }";
    answers(text, r#"{"a": true}"#, r#"{"me":{"name":"size=3;","id":"ann"}}"#, &[]);
    answers(text, r#"{"a": false}"#, r#"{"me":{"id":"ann","name":"size=3;"}}"#, &[]);

    let text = "query ($a: Boolean!, $b: Boolean!) { me { ...F @include(if: $a) id ...F @skip(if: $b) } } fragment F on User { name pet { __typename } }";
    let (first, last) = (r#"{"me":{"name":"size=3;","pet":{"__typename":"Dog"},"id":"ann"}}"#, r#"{"me":{"id":"ann","name":"size=3;","pet":{"__typename":"Dog"}}}"#);
    answers(text, r#"{"a": true, "b": true}"#, first, &[]);
    answers(text, r#"{"a": true, "b": false}"#, first, &[]);
    answers(text, r#"{"a": false, "b": false}"#, last, &[]);
    answers(text, r#"{"a": false, "b": true}"#, r#"{"me":{"id":"ann"}}"#, &[]);
}

/// What is selected below a field depends on which selections of the field are included.
#[test]
fn conditions_reach_below_a_merged_field() {
    let text = "query ($a: Boolean!, $b: Boolean!) { me @include(if: $a) { id } me @skip(if: $b) { name id } }";
    answers(text, r#"{"a": true, "b": true}"#, r#"{"me":{"id":"ann"}}"#, &[]);
    answers(text, r#"{"a": true, "b": false}"#, r#"{"me":{"id":"ann","name":"size=3;"}}"#, &[]);
    answers(text, r#"{"a": false, "b": false}"#, r#"{"me":{"name":"size=3;","id":"ann"}}"#, &[]);
    answers(text, r#"{"a": false, "b": true}"#, "{}", &[]);
}

/// One fragment in two places, in one of them under the condition that is also inside it:
/// the same fields are selected of the dog in both, and not under the same conditions.
#[test]
fn a_condition_that_holds_in_one_place_and_not_in_another() {
    let text = "query ($a: Boolean!) { me { ...F @include(if: $a) } pets { ... on Dog { owner { ...F } } } }
        fragment F on User { pet { ... on Dog { id } } pet @include(if: $a) { __typename } }";
    answers(text, r#"{"a": true}"#, r#"{"me":{"pet":{"id":"7","__typename":"Dog"}},"pets":[{},null,{"owner":{"pet":{"id":"7","__typename":"Dog"}}}]}"#, &[]);
    answers(text, r#"{"a": false}"#, r#"{"me":{},"pets":[{},null,{"owner":{"pet":{"id":"7"}}}]}"#, &[]);
}

/// A variable that is null is not true, whatever its default: `@skip` does not skip and
/// `@include` does not include. The default is for a variable that is not sent.
#[test]
fn a_null_condition_is_not_true() {
    let text = "query ($v: Boolean = true) { me { id @skip(if: $v) name @include(if: $v) } }";
    answers(text, r#"{"v": null}"#, r#"{"me":{"id":"ann"}}"#, &[]);
    answers(text, "{}", r#"{"me":{"name":"size=3;"}}"#, &[]);

    // Under both, and on fragments and what is selected below a field.
    let text = "query ($v: Boolean = true) { me @skip(if: $v) { id } me { ... @include(if: $v) { name } ...F @skip(if: $v) } } fragment F on User { pet { __typename } }";
    answers(text, r#"{"v": null}"#, r#"{"me":{"id":"ann","pet":{"__typename":"Dog"}}}"#, &[]);
    answers(text, "{}", r#"{"me":{"name":"size=3;"}}"#, &[]);
}

#[test]
fn conditions_that_are_constant() {
    let text = "{ me { id @skip(if: true) name @include(if: true) ... @include(if: false) { best { id } } ... @skip(if: false) { pet { __typename } } } }";
    answers(text, "{}", r#"{"me":{"name":"size=3;","pet":{"__typename":"Dog"}}}"#, &[]);
}

/// A selection is there if `@skip` is false and `@include` is true.
#[test]
fn skip_and_include_together() {
    let text = "query ($s: Boolean!, $i: Boolean!) { me { id @skip(if: $s) @include(if: $i) } }";
    for (skip, include) in [(false, false), (false, true), (true, false), (true, true)] {
        let data = if !skip && include { r#"{"me":{"id":"ann"}}"# } else { r#"{"me":{}}"# };
        answers(text, &format!(r#"{{"s": {skip}, "i": {include}}}"#), data, &[]);
    }
}

#[test]
fn fragments_apply_by_the_type_of_the_object() {
    let text = "{ pets { __typename ... on Cat { lives } ... on Node { id } ... on Dog { owner { id } } } node { ... on User { name } ... on Pet { ... on Dog { __typename } } } }";
    answers(text, "null", r#"{"pets":[{"__typename":"Cat","lives":9},null,{"__typename":"Dog","id":"7","owner":{"id":"ann"}}],"node":{"__typename":"Dog"}}"#, &[]);
}

#[test]
fn arguments_come_from_values_variables_and_defaults() {
    let text = "query ($n: Int, $e: Boolean = true) { me { a: name(size: 1) b: name(size: $n) c: name(size: null, exact: $e) d: name(exact: false) } }";
    answers(text, "{}", r#"{"me":{"a":"size=1;","b":"size=3;","c":"size=null;exact=true;","d":"size=3;exact=false;"}}"#, &[]);
    answers(text, r#"{"n": 8, "e": null}"#, r#"{"me":{"a":"size=1;","b":"size=8;","c":"size=null;exact=null;","d":"size=3;exact=false;"}}"#, &[]);
    answers(text, r#"{"n": null}"#, r#"{"me":{"a":"size=1;","b":"size=null;","c":"size=null;exact=true;","d":"size=3;exact=false;"}}"#, &[]);
}

/// A null goes up to the nearest place that may be null, with one error where it came from.
/// Failures before it are listed, and what comes after it in the object is not resolved.
#[test]
fn nulls_travel_up() {
    answers("{ me { best { best { id } } id } }", "{}", r#"{"me":null}"#, &[r#"["me","best","best"] Null"#]);
    answers(
        "{ me { friends { name id } id } }",
        "{}",
        r#"{"me":{"friends":[{"name":null,"id":"bob"},{"name":"size=3;","id":"ann"}],"id":"ann"}}"#,
        &[r#"["me","friends",0,"name"] no name"#],
    );
    let errors = [r#"["all",1,"name"] no name"#, r#"["all",1,"friends",1] Null"#];
    answers("{ all { name friends { id } } }", "{}", r#"{"all":[{"name":"size=3;","friends":[{"id":"bob"},{"id":"ann"}]},{"name":null,"friends":null}]}"#, &errors);
    answers("{ pets { ... on Dog { barks } } node { id } }", "{}", r#"{"pets":[{},null,null],"node":{"id":"7"}}"#, &[r#"["pets",2,"barks"] Null"#]);
    answers("{ node { id } all { id best { id best { name } } } }", "{}", "null", &[r#"["all",0,"best","best"] Null"#]);
    answers("{ grid }", "{}", r#"{"grid":[[1,2],null,null,[]]}"#, &[r#"["grid",1,1] Null"#]);
}

#[test]
fn a_mutation_ends_where_a_null_reaches_the_root() {
    answers("mutation { three one }", "{}", r#"{"three":3,"one":null}"#, &[r#"["one"] not one"#]);
    answers("mutation { one two three }", "{}", "null", &[r#"["one"] not one"#, r#"["two"] Null"#]);
}

/// The argument is given nowhere: the interface has a default for it, so that the operation
/// may leave it out, and the type of the first page has none. The defaults that count are
/// those of the object's own type.
#[test]
fn a_default_that_only_the_interface_has() {
    answers("{ pages { ... on Site { rows } } }", "{}", r#"{"pages":[{},{"rows":"first=9;"}]}"#, &[]);
    let error = r#"["pages",0,"rows"] argument `first`..."#;
    answers("{ pages { rows } }", "{}", r#"{"pages":[{"rows":null},{"rows":"first=9;"}]}"#, &[error]);
    // The same through a variable that has no value.
    answers("query ($n: Int) { pages { rows(first: $n) } }", "{}", r#"{"pages":[{"rows":null},{"rows":"first=9;"}]}"#, &[error]);
    answers("query ($n: Int) { pages { rows(first: $n) } }", r#"{"n": 1}"#, r#"{"pages":[{"rows":"first=1;"},{"rows":"first=1;"}]}"#, &[]);
    // Null is a value, and the default does not stand in for it.
    let both = [error, r#"["pages",1,"rows"] argument `first`..."#];
    answers("query ($n: Int) { pages { rows(first: $n) } }", r#"{"n": null}"#, r#"{"pages":[{"rows":null},{"rows":null}]}"#, &both);
}

/// The comparison sees each way in which a response can differ.
#[test]
fn a_response_that_differs_is_told() {
    use manifold_engine::{Error, ErrorKind, PathStep, Place, Response};
    let key = |key: &str| PathStep::Key(key.to_owned());
    // It is the library's reading that counts.
    let here = |planned| Written { collected: (9, 9), planned };
    let place = |line, column| Some(Place { line, column });
    let expected = Expected {
        data: Json::read(r#"{"a": 1, "b": [null, "x"], "c": null}"#),
        errors: vec![
            Raised { path: vec![key("b"), PathStep::Index(0)], kind: ErrorKind::Failed, message: Message::Is("why".to_owned()), place: here((2, 3)) },
            Raised { path: vec![key("c")], kind: ErrorKind::Null, message: Message::Any, place: here((4, 5)) },
        ],
        null_conditions: BTreeSet::new(),
    };
    let response = |data: &str, change: fn(&mut Vec<Error>)| {
        let mut errors = vec![
            Error { path: vec![key("b"), PathStep::Index(0)], kind: ErrorKind::Failed, message: "why".to_owned(), source: None, place: place(2, 3) },
            Error { path: vec![key("c")], kind: ErrorKind::Null, message: "in any words".to_owned(), source: None, place: place(4, 5) },
        ];
        change(&mut errors);
        compare(&Response { data: data.into(), errors, cut: None, unlisted: 0, spent: 0 }, &expected).is_ok()
    };
    let data = r#"{"a":1.0,"b":[null,"\u0078"],"c":null}"#;
    assert!(response(data, |_| {}));
    for other in [r#"{"b":[null,"x"],"a":1,"c":null}"#, r#"{"a":1,"b":["x",null],"c":null}"#, r#"{"a":1,"b":[null,"x"]}"#, r#"{"a":1,"b":[null,"x"],"c":null,"c":null}"#, "null"] {
        assert!(!response(other, |_| {}), "{other}");
    }
    let changes: [fn(&mut Vec<Error>); 9] = [
        |errors| errors.truncate(1),
        |errors| errors.push(errors[0].clone()),
        |errors| errors[0].message.push('?'),
        |errors| errors[1].kind = ErrorKind::Failed,
        |errors| errors[0].path.truncate(1),
        |errors| errors[0].path[1] = PathStep::Index(1),
        |errors| errors[0].place = None,
        |errors| errors[0].place = Some(Place { line: 2, column: 4 }),
        |errors| errors[1].place = Some(Place { line: 9, column: 9 }),
    ];
    for change in changes {
        assert!(!response(data, change));
    }
}
