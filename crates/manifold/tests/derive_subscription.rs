//! Subscriptions through `#[resolvers]`: a block of the subscription type, how a method that
//! opens a subscription is told from one that resolves a field, and what an event of each
//! derived type is. What does not compile is in `derive_errors`.

mod derive_kit;

use std::sync::Arc;

use derive_kit::*;
use futures::channel::mpsc;
use futures::executor::block_on;
use futures::stream::StreamExt;
use manifold::*;

#[derive(Object)]
struct Query {
    version: i32,
}

#[derive(Object, Clone)]
struct Tick {
    number: i32,
}

#[resolvers]
impl Tick {
    fn odd(&self) -> bool {
        self.number % 2 == 1
    }

    async fn marked(&self, mark: &Mark) -> String {
        format!("{}{}", self.number, mark.0)
    }
}

fn tick(number: i32) -> Tick {
    Tick { number }
}

#[derive(Object)]
struct Note {
    text: String,
    number: i32,
}

#[derive(Enum, Clone, Copy)]
enum Level {
    Low,
    VeryHigh,
}

/// What a feed has.
#[derive(Union)]
enum Entry {
    Tick(Tick),
    Note(Arc<Note>),
}

#[derive(Interface)]
#[graphql(fields = ["number"])]
enum Numbered {
    Tick(Tick),
    Note(Box<Note>),
}

/// The schema of queries and of the subscription type `S`.
fn builder<S: ObjectType>() -> SchemaBuilder {
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<S>();
    b
}

#[track_caller]
fn service<S: ObjectType>(root: S) -> Service {
    let schema = builder::<S>().build().unwrap_or_else(|error| panic!("{error}"));
    schema.serve().query(Query { version: 1 }).subscription(root).build().unwrap_or_else(|errors| panic!("{errors}"))
}

/// The subscription type of the schema, as it prints.
#[track_caller]
fn printed<S: ObjectType>() -> String {
    let schema = builder::<S>().build().unwrap_or_else(|error| panic!("{error}"));
    let text = schema.definition().to_string();
    let start = text.find("type Subscription").expect("there is the type");
    text[start..].split("\n}").next().unwrap().to_owned() + "\n}"
}

/// Every reply to a subscription, or the step and the reasons that it is refused for.
#[track_caller]
fn hear(service: &Service, document: &str) -> Vec<String> {
    let context = Context::new().with(Mark("!"));
    let mut subscription = match block_on(service.subscribe(document, None, None, Request::new(&context))) {
        Ok(subscription) => subscription,
        Err(refusal) => return refusal.errors.iter().map(|error| format!("{:?}: {error}", refusal.step)).collect(),
    };
    std::iter::from_fn(|| block_on(subscription.next())).take(100).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()
}

/// The `data` of every reply, where nothing fails.
#[track_caller]
fn check_events(service: &Service, document: &str, data: &[&str]) {
    let expected: Vec<String> = data.iter().map(|data| format!(r#"{{"data":{data}}}"#)).collect();
    assert_eq!(hear(service, document), expected, "{document}");
}

/// What is wrong with a schema whose subscription type is `S`.
#[track_caller]
fn wrong<S: ObjectType>() -> String {
    builder::<S>().build().expect_err("the schema is wrong").to_string()
}

// ---- A block ----------------------------------------------------------------------------

/// Methods of every form that a resolver has, with every kind of parameter.
#[test]
fn a_block_with_several_fields() {
    #[derive(Object)]
    struct Subscription {
        #[graphql(skip)]
        base: i32,
    }

    #[resolvers]
    impl Subscription {
        /// The numbers from `from`.
        fn ticks(
            &self,
            /// The first.
            #[graphql(default = 1)]
            from: i32,
            to: Option<i32>,
        ) -> EventStream<Tick> {
            EventStream::of((from..=to.unwrap_or(from + 1)).map(tick))
        }

        #[graphql(name = "later", deprecated = "use `ticks`")]
        async fn slow_ticks(&self, mark: &Mark, word: &str) -> EventStream<String> {
            let text = format!("{word}{}", mark.0);
            EventStream::of([text])
        }

        fn paged(&self, Args(page): Args<Page>) -> Result<EventStream<Tick>, String> {
            if page.first > 100 { Err(format!("{} is too many", page.first)) } else { Ok(EventStream::of((0..page.first).map(tick))) }
        }

        fn borrowed<'a>(&'a self, n: i32, mark: &'a Mark) -> EventStream<String> {
            EventStream::of([format!("{} {n} {}", self.base, mark.0)])
        }

        /// It waits for each event.
        fn awaited(&self) -> EventStream<i32> {
            let mut left = self.base..self.base + 2;
            EventStream::from_fn(move || {
                let next = left.next();
                async move {
                    std::future::ready(()).await;
                    next
                }
            })
        }

        #[graphql(skip)]
        fn no_field(&self) -> EventStream<std::time::Duration> {
            EventStream::of([])
        }

        /// It does not take `&self`, and is no field.
        fn new() -> Subscription {
            Subscription { base: 7 }
        }
    }

    assert_eq!(
        printed::<Subscription>(),
        r#"type Subscription {
  """The numbers from `from`."""
  ticks(
    """The first."""
    from: Int! = 1
    to: Int
  ): Tick!
  later(word: String!): String! @deprecated(reason: "use `ticks`")
  paged(first: Int! = 10, after: Int): Tick!
  borrowed(n: Int!): String!
  """It waits for each event."""
  awaited: Int!
}"#
    );
    let service = service(Subscription::new());
    let _ = Subscription::new().no_field();
    check_events(&service, "subscription { ticks { number odd marked } }", &[r#"{"ticks":{"number":1,"odd":true,"marked":"1!"}}"#, r#"{"ticks":{"number":2,"odd":false,"marked":"2!"}}"#]);
    check_events(&service, "subscription { ticks(from: 5, to: 4) { number } }", &[]);
    check_events(&service, r#"subscription { later(word: "x") }"#, &[r#"{"later":"x!"}"#]);
    check_events(&service, "subscription { paged(first: 1) { number } }", &[r#"{"paged":{"number":0}}"#]);
    assert_eq!(hear(&service, "subscription { paged(first: 101) { number } }"), ["Source: 101 is too many, at line 1, column 16"]);
    check_events(&service, "subscription { borrowed(n: 3) }", &[r#"{"borrowed":"7 3 !"}"#]);
    check_events(&service, "subscription { awaited }", &[r#"{"awaited":7}"#, r#"{"awaited":8}"#]);
}

/// The field is of the type of one event, whatever type that is.
#[test]
fn events_of_derived_types() {
    #[derive(Object)]
    struct Subscription;

    #[resolvers]
    impl Subscription {
        fn level(&self) -> EventStream<Level> {
            EventStream::of([Level::Low, Level::VeryHigh])
        }

        fn maybe(&self) -> EventStream<Option<Tick>> {
            EventStream::of([None, Some(tick(1))])
        }

        fn number(&self) -> EventStream<Option<f64>> {
            EventStream::of([Some(0.5), None])
        }

        fn many(&self) -> EventStream<Vec<Tick>> {
            EventStream::of([vec![tick(1), tick(2)], vec![]])
        }

        fn grid(&self) -> EventStream<Vec<Option<Vec<i32>>>> {
            EventStream::of([vec![Some(vec![1]), None]])
        }

        fn shared(&self) -> EventStream<Arc<Tick>> {
            let one = Arc::new(tick(3));
            EventStream::of([one.clone(), one])
        }

        fn boxed(&self) -> EventStream<Box<Tick>> {
            EventStream::of([Box::new(tick(4))])
        }

        fn id(&self) -> EventStream<Id> {
            EventStream::of([Id::from("5")])
        }

        fn literal(&self) -> EventStream<&'static str> {
            EventStream::of(["said"])
        }

        fn entry(&self) -> EventStream<Entry> {
            EventStream::of([Entry::Tick(tick(1)), Entry::Note(Arc::new(Note { text: "n".to_owned(), number: 2 }))])
        }

        fn entries(&self) -> EventStream<Vec<Option<Entry>>> {
            EventStream::of([vec![Some(Entry::Tick(tick(1))), None]])
        }

        fn numbered(&self) -> EventStream<Option<Numbered>> {
            EventStream::of([Some(Numbered::Tick(tick(1))), Some(Numbered::Note(Box::new(Note { text: "n".to_owned(), number: 2 }))), None])
        }

        fn numbers(&self) -> EventStream<Arc<Numbered>> {
            EventStream::of([Arc::new(Numbered::Tick(tick(9)))])
        }
    }

    assert_eq!(
        printed::<Subscription>(),
        "type Subscription {\n  level: Level!\n  maybe: Tick\n  number: Float\n  many: [Tick!]!\n  grid: [[Int!]]!\n  shared: Tick!\n  boxed: Tick!\n  id: ID!\n  literal: String!\n  entry: Entry!\n  entries: [Entry]!\n  numbered: Numbered\n  numbers: Numbered!\n}"
    );
    let service = service(Subscription);
    for (document, data) in [
        ("subscription { level }", &[r#"{"level":"LOW"}"#, r#"{"level":"VERY_HIGH"}"#][..]),
        ("subscription { maybe { number } }", &[r#"{"maybe":null}"#, r#"{"maybe":{"number":1}}"#]),
        ("subscription { number }", &[r#"{"number":0.5}"#, r#"{"number":null}"#]),
        ("subscription { many { marked } }", &[r#"{"many":[{"marked":"1!"},{"marked":"2!"}]}"#, r#"{"many":[]}"#]),
        ("subscription { grid }", &[r#"{"grid":[[1],null]}"#]),
        ("subscription { shared { odd } }", &[r#"{"shared":{"odd":true}}"#, r#"{"shared":{"odd":true}}"#]),
        ("subscription { boxed { marked } }", &[r#"{"boxed":{"marked":"4!"}}"#]),
        ("subscription { id }", &[r#"{"id":"5"}"#]),
        ("subscription { literal }", &[r#"{"literal":"said"}"#]),
        (
            "subscription { entry { __typename ... on Tick { marked } ... on Note { text } } }",
            &[r#"{"entry":{"__typename":"Tick","marked":"1!"}}"#, r#"{"entry":{"__typename":"Note","text":"n"}}"#],
        ),
        ("subscription { entries { ... on Tick { number } } }", &[r#"{"entries":[{"number":1},null]}"#]),
        ("subscription { numbered { number ... on Note { text } } }", &[r#"{"numbered":{"number":1}}"#, r#"{"numbered":{"number":2,"text":"n"}}"#, r#"{"numbered":null}"#]),
        ("subscription { numbers { number } }", &[r#"{"numbers":{"number":9}}"#]),
    ] {
        check_events(&service, document, data);
    }
}

/// A resolver that hands over the receiving end of a channel: what is sent is heard in order by
/// whoever subscribed, the end of the channel is the end of the subscription, and who leaves lets
/// go of it.
#[test]
fn a_resolver_that_listens_to_a_channel() {
    type Listeners = Arc<std::sync::Mutex<Vec<mpsc::UnboundedSender<i32>>>>;

    #[derive(Object)]
    struct Subscription {
        #[graphql(skip)]
        listeners: Listeners,
    }

    #[resolvers]
    impl Subscription {
        /// The even numbers that are sent from now on.
        fn ticks(&self) -> EventStream<Tick> {
            let (send, receive) = mpsc::unbounded();
            self.listeners.lock().unwrap().push(send);
            EventStream::unfold(receive, async |mut receive| {
                loop {
                    let number = receive.next().await?;
                    if number % 2 == 0 {
                        return Some((tick(number), receive));
                    }
                }
            })
        }
    }

    let listeners = Listeners::default();
    let service = service(Subscription { listeners: listeners.clone() });
    let context = Context::new().with(Mark("!"));
    let subscribed = || block_on(service.subscribe("subscription { ticks { marked } }", None, None, Request::new(&context))).unwrap();
    let send = |number: i32| listeners.lock().unwrap().iter().for_each(|listener| _ = listener.unbounded_send(number));
    let heard = |subscription: &mut manifold::Subscription<'_>| block_on(subscription.next()).map(|reply| String::from_utf8(reply.to_json()).unwrap());
    let answer = |number: i32| Some(format!(r#"{{"data":{{"ticks":{{"marked":"{number}!"}}}}}}"#));

    let mut first = subscribed();
    (1..=4).for_each(send);
    let mut second = subscribed();
    assert_eq!((heard(&mut first), heard(&mut first)), (answer(2), answer(4)));
    {
        let mut waiting = std::pin::pin!(second.next());
        assert!(waiting.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
    }
    send(6);
    assert_eq!((heard(&mut second), heard(&mut first)), (answer(6), answer(6)));

    drop(first);
    assert_eq!(listeners.lock().unwrap().iter().map(|listener| listener.is_closed()).collect::<Vec<_>>(), [true, false]);
    send(8);
    listeners.lock().unwrap().clear();
    assert_eq!((heard(&mut second), heard(&mut second), heard(&mut second)), (answer(8), None, None));
}

// ---- Which methods open a subscription --------------------------------------------------

mod own {
    pub type Outcome<T> = Result<T, String>;
}

/// What counts is the last name of the type that is written, alone or in a `Result`.
#[test]
fn the_ways_to_write_the_type() {
    #[derive(Object)]
    struct Subscription;

    #[resolvers]
    impl Subscription {
        fn bare(&self) -> EventStream<i32> {
            EventStream::of([1])
        }

        fn path(&self) -> manifold::EventStream<i32> {
            EventStream::of([2])
        }

        fn long_path(&self) -> ::manifold::subscribe::EventStream<i32> {
            EventStream::of([3])
        }

        fn result(&self) -> Result<EventStream<i32>, Failure> {
            Ok(EventStream::of([4]))
        }

        async fn result_by_path(&self) -> std::result::Result<manifold::EventStream<i32>, String> {
            Err("not this one".to_owned())
        }
    }
    let service = service(Subscription);
    for (field, value) in [("bare", 1), ("path", 2), ("longPath", 3), ("result", 4)] {
        check_events(&service, &format!("subscription {{ {field} }}"), &[&format!(r#"{{"{field}":{value}}}"#)]);
    }
    assert_eq!(hear(&service, "subscription { resultByPath }"), ["Source: not this one, at line 1, column 16"]);
}

/// A type whose name only looks like it is the type of a field, on the subscription type's
/// events as anywhere.
#[test]
fn a_type_with_a_name_like_it() {
    #[derive(Object)]
    struct DataEventStream {
        length: i32,
    }

    #[derive(Object)]
    struct File;

    #[resolvers]
    impl File {
        fn data(&self) -> DataEventStream {
            DataEventStream { length: 3 }
        }
    }

    #[derive(Object)]
    struct Subscription;

    #[resolvers]
    impl Subscription {
        fn files(&self) -> EventStream<File> {
            EventStream::of([File])
        }
    }
    check_events(&service(Subscription), "subscription { files { data { length } } }", &[r#"{"files":{"data":{"length":3}}}"#]);
}

/// A method that says its type by another name is added by hand. A macro sees the name alone.
#[test]
fn a_method_with_an_alias_is_added_by_hand() {
    struct Subscription;

    #[resolvers]
    impl Subscription {
        #[graphql(skip)]
        fn aliased(&self) -> own::Outcome<EventStream<i32>> {
            Ok(EventStream::of([1]))
        }

        fn other(&self) -> EventStream<i32> {
            EventStream::of([2])
        }
    }

    impl ObjectType for Subscription {
        const NAME: &'static str = "Subscription";

        fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Subscription>>) {
            schema.subscribe(this, "aliased", INT, Subscription::aliased);
            Subscription::resolvers(schema, this);
        }
    }

    impl OutputType for Subscription {
        type Kind = manifold::Object<Subscription>;

        fn ty(schema: &mut SchemaBuilder) -> Type<manifold::Object<Subscription>> {
            object_type::<Subscription>(schema)
        }
    }
    let service = service(Subscription);
    check_events(&service, "subscription { aliased }", &[r#"{"aliased":1}"#]);
    check_events(&service, "subscription { other }", &[r#"{"other":2}"#]);
}

// ---- What a schema is refused for -------------------------------------------------------

const NOT_ROOT: &str = "a source is given to something that is not a field of the schema's subscription type";

/// A subscription type has nothing but what is subscribed to, whether it is a field of the
/// struct or a method.
#[test]
fn a_subscription_type_with_other_fields() {
    #[derive(Object)]
    struct Subscription {
        plain: i32,
    }

    #[resolvers]
    impl Subscription {
        fn method(&self) -> i32 {
            1
        }

        fn ticks(&self) -> EventStream<i32> {
            EventStream::of([self.plain])
        }
    }
    let missing = |field: &str| format!("field `Subscription.{field}` is given no source: a field of the subscription type has a kernel that opens it");
    assert_eq!(wrong::<Subscription>(), [missing("plain"), missing("method")].join("\n"));
}

/// Any other type has no subscriptions: the query type, one that is not a root, and one that
/// would be the root by another name.
#[test]
fn a_stream_from_a_method_of_another_type() {
    #[derive(Object)]
    struct Feed;

    #[resolvers]
    impl Feed {
        fn ticks(&self) -> EventStream<i32> {
            EventStream::of([1])
        }
    }
    assert_eq!(wrong::<Feed>(), NOT_ROOT);

    #[derive(Object)]
    #[graphql(name = "Subscription")]
    struct Named;

    #[resolvers]
    impl Named {
        fn ticks(&self) -> EventStream<i32> {
            EventStream::of([1])
        }
    }
    check_events(&service(Named), "subscription { ticks }", &[r#"{"ticks":1}"#]);
}

#[test]
fn a_cost_of_a_subscription() {
    #[derive(Object)]
    struct Subscription;

    #[resolvers]
    impl Subscription {
        #[graphql(cost = 2)]
        async fn ticks(&self) -> EventStream<i32> {
            EventStream::of([1])
        }
    }
    assert_eq!(wrong::<Subscription>(), "field `Subscription.ticks` is not resolved by an effect, and only an effect has a cost");
}
