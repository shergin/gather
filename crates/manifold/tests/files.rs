//! A schema that is a file, or several, with Rust types behind it: what is served is the schema of
//! the files, and each kind of type finds its place in it. What does not fit is in `files_fit`, and
//! what is not written yet in `files_missing`.

mod files_kit;
mod schema_kit;

use std::sync::{Arc, Mutex};

use files_kit::*;
use manifold::data::{DirectiveLocation, TypeKind};
use manifold::engine::{Flow, Sink};
use manifold::plan::object_id;
use manifold::*;
use schema_kit::*;

// ---- The cinema -------------------------------------------------------------------------

/// The types of the files as Rust has them: with names of their own, in another order, and with
/// other things said of them.
#[derive(Object)]
struct Query;

#[derive(Object)]
struct Mutation;

#[derive(Object)]
struct Subscription;

/// What is shown.
#[derive(Object, Clone)]
struct Film {
    minutes: Option<f64>,
    title: String,
    released: Day,
    genre: Genre,
    id: Id,
    #[graphql(skip)]
    by: &'static str,
}

#[derive(Object, Clone)]
struct Person {
    name: String,
    id: Id,
}

#[derive(Object, Clone)]
struct Booking {
    id: Id,
    made: Day,
    seat: i32,
    #[graphql(skip)]
    of: &'static str,
}

/// One page of anything that has an id.
#[derive(Object)]
struct Page<T: ObjectType> {
    next: Option<Id>,
    items: Vec<T>,
}

#[derive(Enum, Clone, Copy, PartialEq)]
enum Genre {
    Musical,
    ScienceFiction,
    Drama,
}

#[derive(Enum, Clone, Copy, PartialEq, Debug)]
enum Order {
    NewestFirst,
    Title,
}

#[derive(Enum, Clone, Copy, PartialEq, Debug)]
enum Place {
    Balcony,
    Stalls,
}

#[derive(Scalar, Clone, PartialEq, PartialOrd, Debug)]
struct Day(String);

impl ScalarType for Day {
    const NAME: &'static str = "Day";

    fn read(value: &Value) -> Result<Day, String> {
        let text = value.as_str().filter(|text| text.split('-').map(str::len).eq([4, 2, 2]));
        text.map(|text| Day(text.to_owned())).ok_or("it is not a day".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.str(&self.0)
    }
}

#[derive(Union)]
enum Found {
    Booking(Booking),
    Person(Person),
    Film(Film),
}

#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node {
    Person(Person),
    Film(Film),
    Booking(Booking),
}

#[derive(InputObject, Clone)]
struct SeatFilter {
    place: Place,
    row: i32,
}

#[derive(InputObject, Clone)]
struct NewBooking {
    made: Day,
    seat: i32,
    film: Id,
}

#[derive(Arguments)]
struct Wanted {
    first: Option<u32>,
    order: Vec<Order>,
    genre: Option<Genre>,
}

fn films() -> Vec<Film> {
    let film = |id: &str, title: &str, released: &str, genre, by| Film { id: id.into(), title: title.into(), released: Day(released.into()), genre, minutes: Some(121.5), by };
    vec![
        film("f1", "Star Wars", "1977-05-25", Genre::ScienceFiction, "p1"),
        film("f2", "The Conversation", "1974-04-07", Genre::Drama, "p2"),
        film("f3", "American Graffiti", "1973-08-11", Genre::Drama, "p1"),
    ]
}

fn film(id: &str) -> Film {
    films().into_iter().find(|film| film.id.0 == id).expect("there is such a film")
}

fn people() -> [Person; 2] {
    [("p1", "George Lucas"), ("p2", "Francis Ford Coppola")].map(|(id, name)| Person { id: id.into(), name: name.into() })
}

fn booking(number: i32) -> Booking {
    Booking { id: format!("b{number}").into(), made: Day("2027-01-01".into()), seat: number, of: "f2" }
}

#[resolvers]
impl Query {
    fn search(&self, text: &str) -> Vec<Found> {
        let films = films().into_iter().filter(|film| film.title.contains(text)).map(Found::Film);
        films.chain(people().into_iter().filter(|person| person.name.contains(text)).map(Found::Person)).chain([Found::Booking(booking(1))]).collect()
    }

    fn node(&self, id: Id) -> Option<Node> {
        match &id.0[..1] {
            "f" => Some(Node::Film(film(&id.0))),
            "p" => people().into_iter().find(|person| person.id == id).map(Node::Person),
            "b" => Some(Node::Booking(booking(7))),
            _ => None,
        }
    }

    fn films(&self, Args(wanted): Args<Wanted>) -> Page<Film> {
        let mut films = films();
        films.retain(|film| wanted.genre.is_none_or(|genre| film.genre == genre));
        match wanted.order[..] {
            [Order::Title] => films.sort_by(|a, b| a.title.cmp(&b.title)),
            _ => films.sort_by(|a, b| b.released.partial_cmp(&a.released).unwrap()),
        }
        let first = wanted.first.map_or(films.len(), |first| first as usize);
        Page { next: films.get(first).map(|film| film.id.clone()), items: films.into_iter().take(first).collect() }
    }

    fn bookings(&self, first: i32) -> Vec<Booking> {
        (1..=first).map(booking).collect()
    }
}

#[resolvers]
impl Film {
    fn director(&self) -> Option<Person> {
        people().into_iter().find(|person| person.id.0 == self.by)
    }

    fn seats(&self, of: Option<SeatFilter>) -> i32 {
        of.map_or(200, |of| of.row * if of.place == Place::Stalls { 10 } else { 1 })
    }

    fn length(&self) -> Option<i32> {
        self.minutes.map(|minutes| minutes as i32)
    }
}

#[resolvers]
impl Person {
    fn films(&self) -> Vec<Film> {
        films().into_iter().filter(|film| film.by == self.id.0).collect()
    }
}

#[resolvers]
impl Booking {
    fn film(&self) -> Film {
        film(self.of)
    }
}

#[resolvers]
impl Mutation {
    fn book(&self, booking: NewBooking) -> Booking {
        Booking { id: format!("b of {}", booking.film).into(), made: booking.made, seat: booking.seat, of: "f1" }
    }
}

#[resolvers]
impl Subscription {
    fn booked(&self, film: Option<Id>) -> EventStream<Booking> {
        EventStream::of((1..=if film.is_some() { 1 } else { 2 }).map(booking))
    }
}

/// The cinema with its code: types are registered in an order that is not that of the files.
fn cinema() -> SchemaBuilder {
    let mut b = Schema::builder();
    b.files(CINEMA).extensions_define(true);
    // What the tool reads is nothing to this server.
    b.ignored(["model", "method"]);
    b.register::<Subscription>();
    b.register::<Person>();
    b.register::<Mutation>();
    b.register::<Query>();
    b
}

fn open() -> Service {
    serve(built(cinema()).serve().query(Query).mutation(Mutation).subscription(Subscription))
}

/// What is served is what the files say, all of it: it prints as they do without any code.
#[test]
fn the_schema_is_the_one_of_the_files() {
    let schema = built(cinema());
    let text = schema.definition().to_string();
    assert_eq!(text, printed(&CINEMA));
    // What only the files say, and what the code says otherwise.
    for part in [
        "\"\"\"A film that is on, or was.\"\"\"\ntype Film implements Node @model(name: \"cinema.Film\") {\n  \"\"\"How many seats are left.\"\"\"\n  seats(of: SeatFilter = {row: 2}): Int! @method(name: \"SeatsLeft\")\n  id: ID!",
        "  genre: Genre\n",
        "  length: Int @deprecated(reason: \"Use `minutes`.\")\n",
        "enum Genre {\n  DRAMA\n  \"\"\"And what was called so then.\"\"\"\n  SCIENCE_FICTION\n  MUSICAL @deprecated\n}",
        "scalar Day @model(name: \"time.Time\")",
        "union Found = Person | Film | Booking",
        "directive @method(name: String) on FIELD_DEFINITION | INPUT_FIELD_DEFINITION",
    ] {
        assert!(text.contains(part), "{part}\nis not in\n{text}");
    }
    assert!(!text.contains("What is shown") && !text.contains("One page of anything"), "{text}");
}

/// Every kind of type is answered for: objects, a list that is a page of them, an interface, a
/// union, enums, a scalar, and arguments with the defaults of the files.
#[test]
fn a_schema_of_files_answers() {
    let service = open();
    data(
        &service,
        "{ films { items { id title genre released minutes length director { name films { id } } seats } next } }",
        concat!(
            r#"{"films":{"items":["#,
            r#"{"id":"f3","title":"American Graffiti","genre":"DRAMA","released":"1973-08-11","minutes":121.5,"length":121,"director":{"name":"George Lucas","films":[{"id":"f1"},{"id":"f3"}]},"seats":20},"#,
            r#"{"id":"f1","title":"Star Wars","genre":"SCIENCE_FICTION","released":"1977-05-25","minutes":121.5,"length":121,"director":{"name":"George Lucas","films":[{"id":"f1"},{"id":"f3"}]},"seats":20}"#,
            r#"],"next":"f2"}}"#
        ),
    );
    data(
        &service,
        "{ films(genre: DRAMA, order: NEWEST_FIRST, first: null) { items { title } next } }",
        r#"{"films":{"items":[{"title":"The Conversation"},{"title":"American Graffiti"}],"next":null}}"#,
    );
    data(
        &service,
        r#"{ search(text: "Co") { __typename ... on Film { title } ... on Person { name } ... on Node { id } ... on Booking { seat made film { title } } } }"#,
        r#"{"search":[{"__typename":"Film","title":"The Conversation","id":"f2"},{"__typename":"Person","name":"Francis Ford Coppola","id":"p2"},{"__typename":"Booking","id":"b1","seat":1,"made":"2027-01-01","film":{"title":"The Conversation"}}]}"#,
    );
    data(
        &service,
        r#"{ a: node(id: "f1") { id __typename ... on Film { title } } b: node(id: "p2") { __typename } c: node(id: "b7") { __typename id } d: node(id: "x") { id } }"#,
        r#"{"a":{"id":"f1","__typename":"Film","title":"Star Wars"},"b":{"__typename":"Person"},"c":{"__typename":"Booking","id":"b7"},"d":null}"#,
    );
    data(&service, r#"mutation { book(booking: { film: "f1" }) { id seat made } }"#, r#"{"book":{"id":"b of f1","seat":1,"made":"1977-05-25"}}"#);
    data(&service, "{ bookings { id } }", r#"{"bookings":[{"id":"b1"},{"id":"b2"}]}"#);
}

#[test]
fn a_subscription_of_the_files() {
    let service = open();
    let hear = |document: &str| {
        let mut subscription = block_on(service.subscribe(document, None, None, Request::default())).unwrap_or_else(|refusal| panic!("{refusal:?}"));
        std::iter::from_fn(|| block_on(subscription.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect::<Vec<_>>()
    };
    let event = |seat: i32| format!(r#"{{"data":{{"booked":{{"seat":{seat},"film":{{"title":"The Conversation"}}}}}}}}"#);
    assert_eq!(hear("subscription { booked { seat film { title } } }"), [event(1), event(2)]);
    assert_eq!(hear(r#"subscription { booked(film: "f2") { seat film { title } } }"#), [event(1)]);
}

/// A type has the number in the code that it has in the files, in whatever order Rust types come:
/// nothing that holds on to one has to be told.
#[test]
fn a_type_has_the_number_of_the_files() {
    let mut b = Schema::builder();
    b.files(CINEMA).extensions_define(true);
    b.ignored(["model", "method"]);
    let order = b.register_enum::<Order>().id();
    let booking = b.register::<Booking>().id();
    let found = b.register_union::<Found>().id();
    let page = b.register::<Page<Film>>().id();
    let node = b.register_interface::<Node>().id();
    let day = b.register_scalar::<Day>().id();
    let filter = b.register_input_object::<SeatFilter>().id();
    for root in [b.register::<Subscription>().id(), b.register::<Mutation>().id(), b.register::<Query>().id()] {
        assert!(root != booking);
    }
    let schema = built(b);
    for (id, name) in [(order, "Order"), (booking, "Booking"), (found, "Found"), (page, "FilmPage"), (node, "Node"), (day, "Day"), (filter, "SeatFilter")] {
        assert_eq!(schema.definition().type_named(name).unwrap().id(), id, "{name}");
    }
}

/// Introspection tells what the files say, and not what the code does.
#[test]
fn introspection_tells_of_the_files() {
    data(
        &open(),
        r#"{ __type(name: "Film") { description fields { name } } genre: __type(name: "Genre") { enumValues { name } } }"#,
        concat!(
            r#"{"__type":{"description":"A film that is on, or was.","fields":[{"name":"seats"},{"name":"id"},{"name":"title"},{"name":"genre"},{"name":"released"},{"name":"director"},{"name":"minutes"}]},"#,
            r#""genre":{"enumValues":[{"name":"DRAMA"},{"name":"SCIENCE_FICTION"}]}}"#
        ),
    );
}

// ---- The last word ----------------------------------------------------------------------

/// Where the two say different things that no request depends on, the files have the last word:
/// order, descriptions, deprecations, directives, and what a field may be.
#[test]
fn what_the_code_says_for_readers_is_not_looked_at() {
    /// The code's query.
    #[derive(Object)]
    #[graphql(directives = Directive::new("nowhere"))]
    struct Query {
        #[graphql(deprecated = "the code says so", directives = Directive::new("defined"))]
        old: i32,
        /// The code's field.
        name: String,
    }
    #[resolvers]
    impl Query {
        fn page(
            &self,
            after: Option<i32>,
            /// The code's argument.
            first: Option<i32>,
        ) -> Vec<i32> {
            vec![after.unwrap_or(-1), first.unwrap_or(-1)]
        }
    }
    let text = r#"directive @unit(of: String! = "one") on FIELD_DEFINITION | ARGUMENT_DEFINITION

"""Where queries start."""
type Query {
  page(
    """How many."""
    first: Int = 3 @unit
    after: Int
  ): [Int] @unit(of: "page")
  """Somebody's."""
  name: String @deprecated(reason: "the files say so")
  old: Int!
}"#;
    let mut b = from(text);
    b.ignored(["unit"]).register::<Query>();
    let schema = built(b);
    assert_eq!(schema.definition().to_string(), text);
    let service = serve(schema.serve().query(Query { old: 1, name: "ada".into() }));
    data(&service, "{ old name page all: page(first: null, after: 1) }", r#"{"old":1,"name":"ada","page":[-1,3],"all":[1,-1]}"#);
}

/// The default of the files is what a resolver is given where a request gives nothing, in every
/// form that one is taken in, and none of them is said again in Rust.
#[test]
fn a_default_of_the_files_is_what_a_resolver_gets() {
    #[derive(Enum, Clone, Copy, Debug)]
    enum Color {
        Blue,
        Red,
    }
    #[derive(InputObject, Clone, Debug)]
    struct Inner {
        size: i32,
        color: Color,
        words: Vec<String>,
    }
    #[derive(InputObject, Clone, Debug)]
    struct Outer {
        inner: Inner,
        other: Option<Inner>,
        left: Option<i32>,
    }
    #[derive(Arguments)]
    struct Given {
        color: Color,
        first: u32,
        ratio: Option<f64>,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn by_name(&self, first: u32, after: Option<&str>, colors: Vec<Color>, id: Id) -> String {
            format!("{first} {after:?} {colors:?} {id}")
        }
        fn by_value(&self, Args(Given { color, first, ratio }): Args<Given>) -> String {
            format!("{color:?} {first} {ratio:?}")
        }
        fn by_object(&self, outer: Option<Outer>) -> String {
            match outer {
                Some(Outer { inner, other, left }) => format!("{} {:?} {:?} / {} / {left:?}", inner.size, inner.color, inner.words, other.is_some()),
                None => "nothing".into(),
            }
        }
    }
    let mut b = from(
        r#"
        enum Color { RED BLUE }
        type Query {
          byName(first: Int! = 7, after: String = "here", colors: [Color!]! = BLUE, id: ID! = 4): String!
          byValue(first: Int! = 3, ratio: Float = 1, color: Color! = RED): String!
          byObject(outer: Outer = { left: 5 }): String!
        }
        input Inner { size: Int! = 9, color: Color! = BLUE, words: [String!]! = ["a", "b"] }
        input Outer { inner: Inner! = { size: 8 }, other: Inner, left: Int }
        "#,
    );
    b.register::<Query>();
    let service = service(b, Query);
    data(&service, "{ byName }", r#"{"byName":"7 Some(\"here\") [Blue] 4"}"#);
    data(&service, r#"{ byName(first: 1, after: null, colors: [], id: "x") }"#, r#"{"byName":"1 None [] x"}"#);
    data(&service, "{ byValue }", r#"{"byValue":"Red 3 Some(1.0)"}"#);
    data(&service, "{ byObject }", r#"{"byObject":"8 Blue [\"a\", \"b\"] / false / Some(5)"}"#);
    data(&service, "{ byObject(outer: null) }", r#"{"byObject":"nothing"}"#);
    data(&service, "{ byObject(outer: { inner: { words: [] }, other: {} }) }", r#"{"byObject":"9 Blue [] / true / None"}"#);
    // Left out by a variable is left out.
    let document = "query ($first: Int, $outer: Outer) { byObject(outer: $outer) }";
    assert!(ask(&service, document).contains("variable `$first`"), "{}", ask(&service, document));
    data(&service, "query ($outer: Outer) { byObject(outer: $outer) }", r#"{"byObject":"8 Blue [\"a\", \"b\"] / false / Some(5)"}"#);
}

/// The code may say the default of the files again, written as it writes values.
#[test]
fn a_default_that_the_code_says_too() {
    #[derive(Enum, Clone, Copy, Debug)]
    enum Color {
        Red,
    }
    #[derive(InputObject, Clone, Debug)]
    struct Filter {
        #[graphql(default = Color::Red)]
        color: Color,
        #[graphql(default = 10)]
        most: i32,
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn find(&self, #[graphql(default = 1.0)] ratio: f64, #[graphql(default = vec!["a"])] words: Vec<String>, filter: Filter) -> String {
            format!("{ratio} {words:?} {} {:?}", filter.most, filter.color)
        }
    }
    let mut b =
        from(r#"type Query { find(ratio: Float! = 1, words: [String!]! = "a", filter: Filter! = {}): String } input Filter { most: Int! = 10 color: Color! = RED } enum Color { RED }"#);
    b.register::<Query>();
    data(&service(b, Query), "{ find }", r#"{"find":"1 [\"a\"] 10 Red"}"#);
}

// ---- Kinds of types ---------------------------------------------------------------------

/// An interface of the code says which fields its object types share, for a schema that is made of
/// the code. The files have their own, so it may name one that an object does not have yet, and
/// needs not name them all.
#[test]
fn an_interface_has_the_fields_of_the_files() {
    #[derive(Object)]
    struct Cat {
        name: String,
    }
    #[derive(Object)]
    struct Dog {
        name: String,
        age: i32,
    }
    #[derive(Interface)]
    #[graphql(fields = ["owner", "age"])]
    enum Pet {
        Cat(Cat),
        Dog(Dog),
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn pets(&self) -> Vec<Pet> {
            vec![Pet::Dog(Dog { name: "Rex".into(), age: 3 }), Pet::Cat(Cat { name: "Tom".into() })]
        }
    }
    let text = "
        type Query { pets: [Pet!]! }
        interface Pet { name: String! age: Int owner: String }
        type Cat implements Pet { name: String! age: Int owner: String }
        type Dog implements Pet { name: String! age: Int owner: String }
    ";
    let mut b = from(text);
    b.missing(["Cat.age", "Cat.owner", "Dog.owner"]);
    b.register::<Query>();
    let service = service(b, Query);
    assert_eq!(service.schema().to_string(), printed(&[("", text)]));
    data(&service, "{ pets { __typename name ... on Dog { age } } }", r#"{"pets":[{"__typename":"Dog","name":"Rex","age":3},{"__typename":"Cat","name":"Tom"}]}"#);
    fails(&service, "{ pets { name age } }", &[("nothing resolves `Cat.age` yet", 15, r#"["pets",1,"age"]"#)], r#"{"pets":[{"name":"Rex","age":3},{"name":"Tom","age":null}]}"#);
}

/// An interface of the files may implement another, which an enum has no word for: what matters is
/// which object types there are of each.
#[test]
fn an_interface_that_implements_another() {
    #[derive(Object)]
    struct Query;
    #[derive(Object)]
    struct Star {
        id: Id,
        name: String,
    }
    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Node {
        Star(Star),
    }
    #[derive(Interface)]
    #[graphql(fields = ["id", "name"])]
    enum Named {
        Star(Star),
    }
    fn star() -> Star {
        Star { id: "s".into(), name: "Vega".into() }
    }
    #[resolvers]
    impl Query {
        fn node(&self) -> Node {
            Node::Star(star())
        }
        fn named(&self) -> Option<Named> {
            Some(Named::Star(star()))
        }
    }
    let mut b = from(
        "type Query { node: Node! named: Named } interface Node { id: ID! } interface Named implements Node { id: ID! name: String } type Star implements Node & Named { id: ID! name: String }",
    );
    b.register::<Query>();
    data(
        &service(b, Query),
        "{ node { id ... on Named { name } } named { id name ... on Node { __typename } } }",
        r#"{"node":{"id":"s","name":"Vega"},"named":{"id":"s","name":"Vega","__typename":"Star"}}"#,
    );
}

/// A scalar takes what the code says it takes: in a request, and where the files have a default.
#[test]
fn a_scalar_is_held_to_its_code() {
    let service = open();
    let refused = ask(&service, r#"mutation { book(booking: { film: "f1", made: "today" }) { id } }"#);
    assert!(refused.contains("it is not a day") && !refused.contains("data"), "{refused}");

    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn on(&self, day: Day) -> Day {
            day
        }
    }
    let with = |default: &str| {
        let mut b = from(&format!("type Query {{\n  on(day: Day! = {default}): Day!\n}}\nscalar Day"));
        b.register::<Query>();
        b
    };
    data(&schema_kit::service(with(r#""1999-12-31""#), Query), "{ on }", r#"{"on":"1999-12-31"}"#);
    assert_eq!(
        schema_errors(with(r#""soon""#)),
        ["the default of argument `Query.on(day:)` is `\"soon\"`, which is not a value of `Day!`: it is not a day, in schema.graphql at line 2, column 6"]
    );
}

/// A generic type is a type of the files for each that it is used with.
#[test]
fn a_page_of_each_type() {
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn people(&self) -> Page<Person> {
            Page { next: None, items: people().into() }
        }
        fn films(&self) -> Option<Page<Seat>> {
            Some(Page { next: Some("2".into()), items: vec![Seat { row: 1 }] })
        }
    }
    #[derive(Object)]
    struct Seat {
        row: i32,
    }
    #[derive(Object)]
    struct Person {
        name: String,
    }
    fn people() -> [Person; 1] {
        [Person { name: "Ada".into() }]
    }
    let mut b = from(
        "type SeatPage { items: [Seat!]! next: ID } type Seat { row: Int! } type Person { name: String }
         type PersonPage { items: [Person]! next: ID } type Query { films: SeatPage people: PersonPage! }",
    );
    b.register::<Query>();
    data(
        &service(b, Query),
        "{ people { __typename items { name } next } films { __typename items { row } next } }",
        r#"{"people":{"__typename":"PersonPage","items":[{"name":"Ada"}],"next":null},"films":{"__typename":"SeatPage","items":[{"row":1}],"next":"2"}}"#,
    );
}

/// Rows of one Rust type that are of several object types say which, by a number: it is the one of
/// the files, though the types come in another order there, among others.
#[test]
fn rows_that_say_which_type_they_are_of() {
    /// A row of any shape.
    struct Shape {
        object: ObjectId,
        sides: i32,
    }
    impl Typed for Shape {
        fn object(&self) -> ObjectId {
            self.object
        }
    }
    struct Shapes {
        all: Vec<Shape>,
        spare: [i32; 2],
    }
    /// Has the compiler take a closure for a function that lends of whatever it is lent.
    fn lends<F: for<'a> Fn(&'a Shapes) -> Vec<engine::Object<'a>>>(f: F) -> F {
        f
    }
    let mut b = from(
        "
        enum Unused { A }
        type Square implements Shape { sides: Int! }
        union Drawn = Circle | Square
        type Circle implements Shape { sides: Int! }
        interface Shape { sides: Int! }
        type Left { at: Int }
        union Side = Left | Right
        type Right { at: Int }
        type Query { drawn: [Drawn!]! shapes: [Shape!]! sides: [Side!]! }
        ",
    );
    b.register_enum::<Unused>();
    #[derive(Enum)]
    #[allow(dead_code)]
    enum Unused {
        A,
    }
    let (query, circle) = (b.object::<Shapes>("Query"), b.object::<Shape>("Circle"));
    let (shape, drawn) = (b.interface_of::<Shape>("Shape"), b.union_of::<Shape>("Drawn"));
    let square = b.object::<Shape>("Square");
    b.member(drawn, square).member(drawn, circle).implement(circle, shape).implement(square, shape);
    for ty in [circle, square] {
        b.field(ty, "sides", INT.non_null(), |shape: &Shape| shape.sides);
    }
    b.field(query, "drawn", drawn.non_null().list().non_null(), by_ref(|shapes: &Shapes| &shapes.all));
    b.field(query, "shapes", shape.non_null().list().non_null(), by_ref(|shapes: &Shapes| &shapes.all));
    // And one whose rows are told apart where they are yielded.
    let (right, left, side) = (b.object::<i32>("Right"), b.object::<i32>("Left"), b.union("Side"));
    b.member(side, left).member(side, right);
    b.field(right, "at", INT, |at: &i32| *at);
    b.field(left, "at", INT, |at: &i32| *at);
    b.field(query, "sides", side.non_null().list().non_null(), lends(move |shapes| vec![right.of(&shapes.spare[0]), left.of(&shapes.spare[1])]));

    let schema = built(b);
    for (ty, name) in [(circle.id(), "Circle"), (square.id(), "Square"), (right.id(), "Right"), (left.id(), "Left")] {
        assert_eq!(schema.definition().type_named(name).unwrap().id(), ty);
    }
    let all = vec![Shape { object: object_id(square.id()), sides: 4 }, Shape { object: object_id(circle.id()), sides: 1 }];
    let service = serve(schema.serve().query(Shapes { all, spare: [1, 2] }));
    let both = r#"[{"__typename":"Square","sides":4},{"__typename":"Circle","sides":1}]"#;
    data(
        &service,
        "{ drawn { __typename ... on Square { sides } ... on Circle { sides } } shapes { __typename sides } sides { __typename ... on Left { at } ... on Right { at } } }",
        &format!(r#"{{"drawn":{both},"shapes":{both},"sides":[{{"__typename":"Right","at":1}},{{"__typename":"Left","at":2}}]}}"#),
    );
}

/// Everything that a builder adds by hand stands behind the files as what a derive writes does.
#[test]
fn types_without_derives() {
    struct Root {
        seen: Arc<Mutex<Vec<String>>>,
    }
    fn find(root: &Root, Args(given): Args<ArgumentSet>) -> Vec<&'static str> {
        root.seen.lock().unwrap().push(given.get("by").unwrap().to_string());
        vec!["RED"]
    }
    let mut b = from(
        "
        type Root { find(by: By! = { even: 2 }): [Color!]! }
        input By { colors: [Color!] = [BLUE], even: Even }
        enum Color { RED BLUE }
        scalar Even
        schema { query: Root }
        ",
    );
    let even = b.scalar("Even");
    b.check(even, |value| if value.as_i32().is_some_and(|number| number % 2 == 0) { Ok(()) } else { Err("it is odd".into()) });
    let color = b.enumeration("Color", ["BLUE", "RED"]);
    let by = b.input_object("By");
    b.input_field(by, "even", even, None).input_field(by, "colors", color.non_null().list(), Some(Value::List(vec![Value::enumeration("BLUE")])));
    let root = b.object::<Root>("Root");
    b.query(root);
    b.field(root, "find", color.non_null().list().non_null(), find).argument("by", by.non_null());
    let schema = built(b);
    let seen = Arc::default();
    let service = serve(schema.serve().query(Root { seen: Arc::clone(&seen) }));
    data(&service, "{ find }", r#"{"find":["RED"]}"#);
    assert_eq!(*seen.lock().unwrap(), ["{colors: [BLUE], even: 2}"]);
    let refused = ask(&service, "{ find(by: { even: 3 }) }");
    assert!(refused.contains("it is odd"), "{refused}");
}

// ---- The files --------------------------------------------------------------------------

/// What `files` returns is the schema of the files as data. What is said of it there is a part of it
/// like the rest: a directive that the files use, or a type that they do not have.
#[test]
fn more_than_the_files_say() {
    #[derive(Object)]
    struct Query {
        ok: bool,
    }
    #[derive(Object)]
    struct Late {
        n: i32,
    }
    #[resolvers]
    impl Query {
        fn late(&self) -> Late {
            Late { n: 1 }
        }
    }
    let mut b = Schema::builder();
    let files = b.files([("a.graphql", "type Query @owner { ok: Boolean late: Late }"), ("b.graphql", "extend type Extra { n: Int }")]);
    files.directive("owner").location(DirectiveLocation::Object);
    let (extra, int) = (files.define(TypeKind::Object, "Extra").id(), files.named("Int"));
    files.define(TypeKind::Object, "Late").field("n", data::TypeRef::new(int).non_null());
    // `Extra` has no Rust type, and is found by its number all the same.
    b.missing(["Extra"]).ignored(["owner"]);
    let late = b.register::<Late>().id();
    b.register::<Query>();
    let schema = built(b);
    assert_eq!(
        schema.definition().to_string(),
        "directive @owner on OBJECT\n\ntype Query @owner {\n  ok: Boolean\n  late: Late\n}\n\ntype Late {\n  n: Int!\n}\n\ntype Extra {\n  n: Int\n}"
    );
    assert_eq!((schema.definition().type_named("Late").unwrap().id(), schema.definition().type_named("Extra").unwrap().id()), (late, extra));
    data(&serve(schema.serve().query(Query { ok: true })), "{ ok late { n } }", r#"{"ok":true,"late":{"n":1}}"#);
}

/// Files may come in several calls, and are one schema, whose errors say which file they are in.
#[test]
fn files_in_several_calls() {
    #[derive(Object)]
    struct Query {
        a: i32,
        b: i32,
    }
    let mut b = Schema::builder();
    b.files([("a.graphql", "extend type Query { b: Int }")]);
    b.introspection(true).missing(["Query.c"]);
    b.files(vec![("b.graphql".to_owned(), "type Query { a: Int }".to_owned()), ("c.graphql".to_owned(), "extend type Query { c: Int }".to_owned())]);
    b.register::<Query>();
    let service = service(b, Query { a: 1, b: 2 });
    assert_eq!(service.schema().to_string(), "type Query {\n  b: Int\n  a: Int\n  c: Int\n}");
    data(&service, "{ b a }", r#"{"b":2,"a":1}"#);

    let mut b = Schema::builder();
    b.files([("a.graphql", "type Query { a: Int }")]);
    b.files([("b.graphql", "\n\nextend type Query { b: Int! }")]);
    b.register::<Query>();
    b.files([("c.graphql", "extend type Query { c: Int! }")]);
    assert_eq!(schema_errors(b), ["field `Query.c` is in the schema, and not in the code, in c.graphql at line 1, column 21"]);
}

/// The types of the files have to be known before one of Rust is, which has its number from there.
#[test]
fn files_after_a_type() {
    #[derive(Object)]
    struct Query {
        #[allow(dead_code)]
        a: i32,
    }
    let after = |say: fn(&mut SchemaBuilder)| {
        panic_of(|| {
            let mut b = Schema::builder();
            say(&mut b);
            b.files([("a.graphql", "type Query { a: Int! }")]);
        })
    };
    let message = Some("the files of a schema come before the Rust types that stand behind it".to_owned());
    assert_eq!(after(|b| _ = b.register::<Query>()), message);
    assert_eq!(after(|b| _ = b.scalar("Day")), message);
    assert_eq!(
        after(|b| {
            b.files([("b.graphql", "type Other { a: Int }")]);
            b.register::<Query>();
        }),
        message
    );
    // Nothing of these is a type.
    assert_eq!(after(|b| _ = b.missing(["Query.b"]).introspection(false)), None);
}

/// The schema of the Rust types as data knows the types of the files too, before there is one of Rust:
/// the argument of a directive may be of one.
#[test]
fn a_type_of_the_files_that_is_named_first() {
    #[derive(Enum, Clone, Copy)]
    enum Role {
        Admin,
    }
    #[derive(Object)]
    struct Query {
        role: Role,
    }
    let mut b = from("type Query { role: Role } enum Role { ADMIN }");
    let role = b.data().named("Role");
    b.data().directive("for").location(DirectiveLocation::Object).argument("role", data::TypeRef::new(role));
    b.register::<Query>();
    data(&service(b, Query { role: Role::Admin }), "{ role }", r#"{"role":"ADMIN"}"#);
}

/// A schema of files that does not answer for itself, by the same word as any.
#[test]
fn files_without_introspection() {
    let mut b = cinema();
    b.introspection(false);
    let service = serve(built(b).serve().query(Query).mutation(Mutation).subscription(Subscription));
    let refused = ask(&service, "{ __schema { types { name } } }");
    assert!(refused.contains("errors") && !refused.contains("data"), "{refused}");
    data(&service, "{ __typename }", r#"{"__typename":"Query"}"#);
}

/// That extensions define can be said where the files are given, or of the schema as data, which has no
/// other use for it. What is missing can be a constant.
#[test]
fn extensions_that_define_said_in_either_place() {
    const MISSING: &[&str] = &["Query.later"];
    let built = |say: fn(&mut SchemaBuilder)| {
        let mut b = Schema::builder();
        b.files([("query.graphql", "extend type Query { now: Boolean later: Boolean }")]);
        say(&mut b);
        b.missing(MISSING);
        let query = b.object::<()>("Query");
        b.field(query, "now", BOOLEAN, |_: &()| true);
        b.build().map(|schema| schema.definition().query_type().fields().len()).map_err(|error| error.to_string())
    };
    assert_eq!(built(|b| _ = b.files([("", ""); 0]).extensions_define(true)), Ok(2));
    assert_eq!(built(|b| _ = b.data().extensions_define(true)), Ok(2));
    assert!(built(|_| {}).unwrap_err().contains("is extended, and is not defined"));
}
