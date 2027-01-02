//! `Find<L>`: a load of what is always there. The field has the type that the loader's values have,
//! without null beside it, and what is not found all the same is an error. Beside a `Load<L>` of the
//! same loader, from which it differs in nothing else.

mod kit;
mod schema_kit;

use std::marker::PhantomData;
use std::sync::Arc;

use kit::{Calls, Gate, Ran, Stepped, UserById, block_on};
use manifold::*;
use schema_kit::{built, serve};

// ---- What is found ----------------------------------------------------------------------

#[derive(Object)]
struct User {
    id: i32,
}

#[resolvers]
impl User {
    /// Notes each user that it runs for.
    async fn hello(&self, ran: &Ran) -> String {
        ran.0.record(&[self.id.into()]);
        format!("hi {}", self.id)
    }
}

impl Resource for Ran {}

#[derive(Object)]
struct Tag {
    text: String,
}

#[derive(Union)]
enum Found {
    User(Arc<User>),
    Tag(Tag),
}

#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node {
    User(User),
}

#[derive(Enum, Clone, Copy)]
enum Size {
    Small,
    Large,
}

/// A scalar of one's own.
#[derive(Scalar)]
struct Cents(i32);

impl ScalarType for Cents {
    const NAME: &'static str = "Cents";

    fn read(_: &Value) -> Result<Cents, String> {
        Err("nobody gives one".to_owned())
    }

    fn write(&self, sink: &mut Sink) -> Flow {
        sink.int(self.0.into())
    }
}

/// A value that is made of a key.
trait Make: Send + Sync + 'static {
    fn make(key: i64) -> Self;
}

macro_rules! make {
    ($($value:ty: |$key:ident| $made:expr;)*) => {$(
        impl Make for $value {
            fn make($key: i64) -> Self {
                $made
            }
        }
    )*};
}
make! {
    User: |key| User { id: key as i32 };
    Tag: |key| Tag { text: format!("t{key}") };
    Found: |key| if key % 2 == 0 { Found::Tag(Tag::make(key)) } else { Found::User(Arc::new(User::make(key))) };
    Node: |key| Node::User(User::make(key));
    Size: |key| if key % 2 == 0 { Size::Small } else { Size::Large };
    Cents: |key| Cents(key as i32 * 100);
    i32: |key| key as i32;
    String: |key| format!("s{key}");
    Id: |key| Id(format!("i{key}"));
}

impl<T: Make> Make for Arc<T> {
    fn make(key: i64) -> Self {
        Arc::new(T::make(key))
    }
}

/// Nothing for an even key.
impl<T: Make> Make for Option<T> {
    fn make(key: i64) -> Self {
        (key % 2 != 0).then(|| T::make(key))
    }
}

/// The key and the one after it.
impl<T: Make> Make for Vec<T> {
    fn make(key: i64) -> Self {
        vec![T::make(key), T::make(key + 1)]
    }
}

/// Finds a `V` for a key above 0. Key 0 is missing, and one below fails.
struct Finds<V>(Calls, PhantomData<fn() -> V>);

impl<V: Make> Loader for Finds<V> {
    type Key = i64;
    type Value = V;

    async fn load(&self, keys: &[i64]) -> Vec<Loaded<V>> {
        self.0.record(keys);
        let find = |&key: &i64| match key {
            0 => Loaded::Missing,
            ..0 => Loaded::Failed(format!("nothing under {key}").into()),
            _ => Loaded::Found(V::make(key)),
        };
        keys.iter().map(find).collect()
    }
}

// ---- Each form --------------------------------------------------------------------------

/// What a row asks for.
#[derive(Clone, Copy)]
enum Ask {
    Key(i64),
    /// Nothing, which is said with a `Load`.
    Nothing,
    /// The key cannot be made.
    Fails,
}

#[derive(Clone, Copy)]
struct Row(Ask);

fn find<V: Make>(row: &Row, all: Lookup<Finds<V>>) -> Find<Finds<V>> {
    match row.0 {
        Ask::Key(key) => all.find(key),
        Ask::Nothing => Find::from(all.none()),
        Ask::Fails => all.fail("no key").into(),
    }
}

fn load<V: Make>(row: &Row, all: Lookup<Finds<V>>) -> Load<Finds<V>> {
    match row.0 {
        Ask::Key(key) => all.load(key),
        Ask::Nothing => all.none(),
        Ask::Fails => all.fail("no key"),
    }
}

/// What a field is for which nothing is found.
#[derive(Clone, Copy, PartialEq)]
enum Nothing {
    /// An error, and its row is null.
    Error,
    /// Null, as what is found may be.
    Null,
    Empty,
}

/// One form of a value: the field, its type for a `Find` and for a `Load`, what is selected of it, its
/// JSON for key 1 and for key 2, and what it is where there is nothing.
type Form = (&'static str, &'static str, &'static str, &'static str, [&'static str; 2], Nothing);

const FOUND: &str = "{ ... on User { id } ... on Tag { text } }";

const FORMS: [Form; 16] = [
    ("row", "User!", "User", "{ id }", [r#"{"id":1}"#, r#"{"id":2}"#], Nothing::Error),
    ("arc", "User!", "User", "{ hello }", [r#"{"hello":"hi 1"}"#, r#"{"hello":"hi 2"}"#], Nothing::Error),
    ("maybe", "User", "User", "{ id }", [r#"{"id":1}"#, "null"], Nothing::Null),
    ("rows", "[User!]!", "[User!]!", "{ id }", [r#"[{"id":1},{"id":2}]"#, r#"[{"id":2},{"id":3}]"#], Nothing::Empty),
    ("holes", "[User]!", "[User]!", "{ id }", [r#"[{"id":1},null]"#, r#"[null,{"id":3}]"#], Nothing::Empty),
    ("maybeRows", "[User!]", "[User!]", "{ id }", [r#"[{"id":1},{"id":2}]"#, "null"], Nothing::Empty),
    ("union", "Found!", "Found", FOUND, [r#"{"id":1}"#, r#"{"text":"t2"}"#], Nothing::Error),
    ("unions", "[Found!]!", "[Found!]!", FOUND, [r#"[{"id":1},{"text":"t2"}]"#, r#"[{"text":"t2"},{"id":3}]"#], Nothing::Empty),
    ("interface", "Node!", "Node", "{ id }", [r#"{"id":1}"#, r#"{"id":2}"#], Nothing::Error),
    ("int", "Int!", "Int", "", ["1", "2"], Nothing::Error),
    ("string", "String!", "String", "", [r#""s1""#, r#""s2""#], Nothing::Error),
    ("id", "ID!", "ID", "", [r#""i1""#, r#""i2""#], Nothing::Error),
    ("size", "Size!", "Size", "", [r#""LARGE""#, r#""SMALL""#], Nothing::Error),
    ("cents", "Cents!", "Cents", "", ["100", "200"], Nothing::Error),
    ("maybeInt", "Int", "Int", "", ["1", "null"], Nothing::Null),
    ("ints", "[Int!]!", "[Int!]!", "", ["[1,2]", "[2,3]"], Nothing::Empty),
];

/// A type with two fields of each form, one that finds and one that loads, and the same by hand.
macro_rules! rows {
    ($($name:ident $field:literal $loads:ident $beside:literal: $value:ty;)*) => {
        impl ObjectType for Row {
            const NAME: &'static str = "Row";

            fn fields(schema: &mut SchemaBuilder, this: Type<Object<Row>>) {
                Row::resolvers(schema, this);
            }
        }

        impl OutputType for Row {
            type Kind = Object<Row>;

            fn ty(schema: &mut SchemaBuilder) -> Type<Object<Row>> {
                object_type::<Row>(schema)
            }
        }

        #[resolvers]
        impl Row {
            $(
                fn $name(&self, all: Lookup<Finds<$value>>) -> Find<Finds<$value>> {
                    find(self, all)
                }

                fn $loads(&self, all: Lookup<Finds<$value>>) -> Load<Finds<$value>> {
                    load(self, all)
                }
            )*
        }

        /// The fields of a row, each given to a type that is written by hand. The type of each is what
        /// the value is as the result of a method.
        fn by_hand(b: &mut SchemaBuilder, row: Type<Object<Row>>) {
            $(
                let ty = <$value as OutputType>::ty(b);
                b.field(row, $field, ty, |row: &Row, all: Lookup<Finds<$value>>| find(row, all));
                let ty = <Load<Finds<$value>> as OutputType>::ty(b);
                b.field(row, $beside, ty, |row: &Row, all: Lookup<Finds<$value>>| load(row, all));
            )*
        }

        /// A context with a loader of each, all of which note their calls in one place.
        fn context(calls: &Calls) -> Context {
            Context::new().with(Ran::default())$(.with(Finds::<$value>(calls.clone(), PhantomData)))*
        }
    };
}
rows! {
    row "row" row_loaded "rowLoaded": User;
    arc "arc" arc_loaded "arcLoaded": Arc<User>;
    maybe "maybe" maybe_loaded "maybeLoaded": Option<User>;
    rows "rows" rows_loaded "rowsLoaded": Vec<User>;
    holes "holes" holes_loaded "holesLoaded": Vec<Option<User>>;
    maybe_rows "maybeRows" maybe_rows_loaded "maybeRowsLoaded": Option<Vec<User>>;
    union "union" union_loaded "unionLoaded": Found;
    unions "unions" unions_loaded "unionsLoaded": Vec<Found>;
    interface "interface" interface_loaded "interfaceLoaded": Node;
    int "int" int_loaded "intLoaded": i32;
    string "string" string_loaded "stringLoaded": String;
    id "id" id_loaded "idLoaded": Id;
    size "size" size_loaded "sizeLoaded": Size;
    cents "cents" cents_loaded "centsLoaded": Cents;
    maybe_int "maybeInt" maybe_int_loaded "maybeIntLoaded": Option<i32>;
    ints "ints" ints_loaded "intsLoaded": Vec<i32>;
}

/// A row may be null here, so that an error below it is seen where it is.
#[derive(Object)]
struct Query {
    #[graphql(skip)]
    rows: Vec<Row>,
}

#[resolvers]
impl Query {
    fn rows(&self) -> Vec<Option<Row>> {
        self.rows.iter().map(|&row| Some(row)).collect()
    }

    /// The same where no row may be null.
    fn all(&self) -> Option<Vec<Row>> {
        Some(self.rows.clone())
    }

    /// One at the root, which may not be null either.
    fn first(&self, all: Lookup<Finds<User>>) -> Find<Finds<User>> {
        find(&self.rows[0], all)
    }
}

const ASKS: [Ask; 7] = [Ask::Key(1), Ask::Key(0), Ask::Key(2), Ask::Nothing, Ask::Fails, Ask::Key(-5), Ask::Key(1)];

fn query(asks: &[Ask]) -> Query {
    Query { rows: asks.iter().copied().map(Row).collect() }
}

/// A service whose types say what they are themselves.
fn by_methods(asks: &[Ask]) -> Service {
    let mut b = Schema::builder();
    b.register::<Query>();
    serve(built(b).serve().query(query(asks)))
}

#[track_caller]
fn ask(service: &Service, context: &Context, document: &str) -> Response {
    match block_on(service.execute(document, None, None, Request::new(context))) {
        Reply::Answered(response) => response,
        Reply::Refused(refusal) => panic!("{refusal:?}"),
    }
}

const NO_NULL: &str = "a non-null field resolved to null";

/// An error as its message, its kind and its path.
type Problem = (String, ErrorKind, String);

fn problems(response: &Response) -> Vec<Problem> {
    response.errors.iter().map(|error| (error.message.to_string(), error.kind, error.path_json())).collect()
}

/// Compares the whole response.
#[track_caller]
fn answers(response: &Response, data: &str, errors: &[(&str, ErrorKind, &str)]) {
    assert_eq!(String::from_utf8(response.data.clone()).unwrap(), data);
    assert_eq!(problems(response), errors.iter().map(|(message, kind, path)| ((*message).to_owned(), *kind, (*path).to_owned())).collect::<Vec<_>>());
}

/// Checks the two fields of a form, for what each of [`ASKS`] asks for.
#[track_caller]
fn check_form(service: &Service, (name, found, loaded, selection, [one, two], none): Form) {
    let beside = format!("{name}Loaded");
    let schema = service.schema();
    let ty = |field: &str| schema.written(schema.type_named("Row").unwrap().field(field).unwrap().ty()).to_string();
    assert_eq!((&*ty(name), &*ty(&beside)), (found, loaded), "{name}");

    for (field, ty, finds) in [(name, found, true), (&beside, loaded, false)] {
        let calls = Calls::default();
        let response = ask(service, &context(&calls), &format!("{{ rows {{ {field} {selection} }} }}"));
        let mut errors: Vec<Problem> = Vec::new();
        let mut at = |row: usize, message: &str, kind| errors.push((message.to_owned(), kind, format!(r#"["rows",{row},"{field}"]"#)));
        // What may not be null takes its row with it.
        let null = if ty.ends_with('!') { None } else { Some("null") };
        let empty = match none {
            Nothing::Empty => Some("[]"),
            Nothing::Error if finds => {
                at(1, NO_NULL, ErrorKind::Null);
                at(3, NO_NULL, ErrorKind::Null);
                None
            }
            _ => Some("null"),
        };
        at(4, "no key", ErrorKind::Failed);
        at(5, "nothing under -5", ErrorKind::Failed);
        errors.sort_by(|one, other| one.2.cmp(&other.2));
        let rows = [Some(one), empty, Some(two), empty, null, null, Some(one)].map(|value| value.map_or("null".to_owned(), |value| format!(r#"{{"{field}":{value}}}"#)));
        assert_eq!(String::from_utf8(response.data.clone()).unwrap(), format!(r#"{{"rows":[{}]}}"#, rows.join(",")), "{field}");
        assert_eq!(problems(&response), errors, "{field}");
        assert_eq!(calls.get(), [[1, 0, 2, -5]], "{field}");
    }
}

/// A method that returns a `Find` is a field of the type that the loader's values have, as they have it:
/// non-null unless the value is an `Option`. What is found is the same as for a `Load`.
#[test]
fn each_form_by_a_method() {
    let service = by_methods(&ASKS);
    FORMS.into_iter().for_each(|form| check_form(&service, form));
}

/// The same fields by hand.
#[test]
fn each_form_by_hand() {
    let mut b = Schema::builder();
    let (query_type, row) = (b.object::<Query>("Query"), b.object::<Row>("Row"));
    b.field(query_type, "rows", row.list().non_null(), |query: &Query| query.rows.iter().map(|&row| Some(row)).collect::<Vec<_>>());
    by_hand(&mut b, row);
    let service = serve(built(b).serve().query(query(&ASKS)));
    FORMS.into_iter().for_each(|form| check_form(&service, form));
}

/// It is the type that is declared that says whether null is an error, and by hand that may be any: then
/// a `Find` is what a `Load` is.
#[test]
fn a_field_by_hand_that_may_be_null() {
    let mut b = Schema::builder();
    let (query_type, row, user) = (b.object::<Query>("Query"), b.object::<Row>("Row"), b.register::<User>());
    b.field(query_type, "rows", row.list().non_null(), |query: &Query| query.rows.clone());
    b.field(row, "user", user, |row: &Row, all: Lookup<Finds<User>>| find(row, all));
    b.field(row, "int", INT, |row: &Row, all: Lookup<Finds<i32>>| all.find(if let Ask::Key(key) = row.0 { key } else { 0 }));
    b.field(row, "ints", INT.list(), |row: &Row, all: Lookup<Finds<Vec<i32>>>| find(row, all));
    let service = serve(built(b).serve().query(query(&[Ask::Key(0), Ask::Key(1), Ask::Nothing])));
    let response = ask(&service, &context(&Calls::default()), "{ rows { user { id } int ints } }");
    answers(&response, r#"{"rows":[{"user":null,"int":null,"ints":[]},{"user":{"id":1},"int":1,"ints":[1,2]},{"user":null,"int":null,"ints":[]}]}"#, &[]);
}

// ---- What becomes null ------------------------------------------------------------------

/// The null that a `Find` may not be moves up to what may be null: the object that the field is of, or
/// the list around it, or the whole of `data`.
#[test]
fn nothing_found_is_null_further_up() {
    let missing = by_methods(&[Ask::Key(1), Ask::Key(0), Ask::Key(2)]);
    let context = || context(&Calls::default());
    let response = ask(&missing, &context(), "{ rows { row { id } int } }");
    // The row is null once, and both of its fields had nothing. Which of them is told is the engine's.
    assert_eq!(String::from_utf8(response.data.clone()).unwrap(), r#"{"rows":[{"row":{"id":1},"int":1},null,{"row":{"id":2},"int":2}]}"#);
    assert!(!response.errors.is_empty() && problems(&response).iter().all(|(message, kind, path)| message == NO_NULL && *kind == ErrorKind::Null && path.starts_with(r#"["rows",1,"#)));

    answers(&ask(&missing, &context(), "{ all { row { id } } }"), r#"{"all":null}"#, &[(NO_NULL, ErrorKind::Null, r#"["all",1,"row"]"#)]);
    // Of the fields of the same object, and of the query, the others are as they were.
    answers(
        &ask(&missing, &context(), "{ all { int: intLoaded } rows { rowLoaded { id } } other: rows { row { id } } }"),
        r#"{"all":[{"int":1},{"int":null},{"int":2}],"rows":[{"rowLoaded":{"id":1}},{"rowLoaded":null},{"rowLoaded":{"id":2}}],"other":[{"row":{"id":1}},null,{"row":{"id":2}}]}"#,
        &[(NO_NULL, ErrorKind::Null, r#"["other",1,"row"]"#)],
    );

    answers(&ask(&missing, &context(), "{ first { id } }"), r#"{"first":{"id":1}}"#, &[]);
    for (asked, error) in [
        (Ask::Key(0), (NO_NULL, ErrorKind::Null, r#"["first"]"#)),
        (Ask::Nothing, (NO_NULL, ErrorKind::Null, r#"["first"]"#)),
        (Ask::Fails, ("no key", ErrorKind::Failed, r#"["first"]"#)),
        (Ask::Key(-1), ("nothing under -1", ErrorKind::Failed, r#"["first"]"#)),
    ] {
        answers(&ask(&by_methods(&[asked]), &context(), "{ first { id } }"), "null", &[error]);
    }
}

/// The error of a key that is not found has the place of its field in the document, as any other has.
#[test]
fn the_reply_for_a_key_that_is_not_found() {
    let service = by_methods(&[Ask::Key(0)]);
    let reply = block_on(service.execute("{ rows { who: row { id } } }", None, None, Request::new(&context(&Calls::default()))));
    assert_eq!(
        String::from_utf8(reply.to_json()).unwrap(),
        r#"{"errors":[{"message":"a non-null field resolved to null","locations":[{"line":1,"column":10}],"path":["rows",0,"who"]}],"data":{"rows":[null]}}"#
    );
}

/// A failure that keeps a value keeps it here too, the loader's and the one that `fail` is given, and
/// those who asked for one key share it.
#[test]
fn what_a_failure_keeps() {
    #[derive(Debug, PartialEq)]
    struct Denied(i64);
    impl std::fmt::Display for Denied {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "denied with {}", self.0)
        }
    }
    struct Denies;
    impl Loader for Denies {
        type Key = i64;
        type Value = User;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            keys.iter().map(|&key| Loaded::Failed(Denied(key).into())).collect()
        }
    }
    let mut b = Schema::builder();
    let (query_type, row, user) = (b.object::<Query>("Query"), b.object::<Row>("Row"), b.register::<User>());
    b.field(query_type, "rows", row.list().non_null(), |query: &Query| query.rows.iter().map(|&row| Some(row)).collect::<Vec<_>>());
    b.field(row, "user", user.non_null(), |row: &Row, all: Lookup<Denies>| -> Find<Denies> {
        match row.0 {
            Ask::Key(key) => all.find(key),
            _ => all.fail(Failure::from(Denied(0)).of_kind(ErrorKind::Mistake)).into(),
        }
    });
    let service = serve(built(b).serve().query(query(&[Ask::Key(4), Ask::Fails, Ask::Key(4)])));
    let response = ask(&service, &Context::new().with(Denies), "{ rows { user { id } } }");
    answers(
        &response,
        r#"{"rows":[null,null,null]}"#,
        &[
            ("denied with 4", ErrorKind::Failed, r#"["rows",0,"user"]"#),
            ("denied with 0", ErrorKind::Mistake, r#"["rows",1,"user"]"#),
            ("denied with 4", ErrorKind::Failed, r#"["rows",2,"user"]"#),
        ],
    );
    assert_eq!(response.errors.iter().map(|error| error.source::<Denied>().unwrap().0).collect::<Vec<_>>(), [4, 0, 4]);
    let source = |at: usize| response.errors[at].source.as_ref().unwrap();
    assert!(Arc::ptr_eq(source(0), source(2)));
}

// ---- Beside a `Load` --------------------------------------------------------------------

/// Two types of an interface whose fields of one name differ: one finds, and the other loads. What is
/// selected of the interface is one position for the objects of both.
fn of_an_interface(asks: &[Ask]) -> Service {
    struct Sure(Row);
    struct Unsure(Row);
    #[derive(Interface)]
    #[graphql(name = "Any", fields = ["user", "found"])]
    enum Either {
        // The first says what the interface's fields are, which may be null then.
        Unsure(Unsure),
        Sure(Sure),
    }
    macro_rules! object {
        ($($ty:ident)*) => {$(
            impl OutputType for $ty {
                type Kind = Object<$ty>;

                fn ty(schema: &mut SchemaBuilder) -> Type<Object<$ty>> {
                    object_type::<$ty>(schema)
                }
            }
        )*};
    }
    object!(Sure Unsure);
    impl ObjectType for Sure {
        const NAME: &'static str = "Sure";

        fn fields(b: &mut SchemaBuilder, this: Type<Object<Sure>>) {
            let (user, found) = (<Find<Finds<User>> as OutputType>::ty(b), <Find<Finds<Found>> as OutputType>::ty(b));
            b.field(this, "user", user, |sure: &Sure, all: Lookup<Finds<User>>| find(&sure.0, all));
            b.field(this, "found", found, |sure: &Sure, all: Lookup<Finds<Found>>| find(&sure.0, all));
        }
    }
    impl ObjectType for Unsure {
        const NAME: &'static str = "Unsure";

        fn fields(b: &mut SchemaBuilder, this: Type<Object<Unsure>>) {
            let (user, found) = (<Load<Finds<User>> as OutputType>::ty(b), <Load<Finds<Found>> as OutputType>::ty(b));
            b.field(this, "user", user, |unsure: &Unsure, all: Lookup<Finds<User>>| load(&unsure.0, all));
            b.field(this, "found", found, |unsure: &Unsure, all: Lookup<Finds<Found>>| load(&unsure.0, all));
        }
    }

    let mut b = Schema::builder();
    let (query_type, either) = (b.object::<Query>("Query"), b.register_interface::<Either>());
    // Of each row the one and then the other, and then the other way round.
    b.field(query_type, "rows", either.list().non_null(), |query: &Query| {
        let both = |&row: &Row| [Some(Either::Sure(Sure(row))), Some(Either::Unsure(Unsure(row)))];
        query.rows.iter().flat_map(both).collect::<Vec<_>>()
    });
    b.field(query_type, "swapped", either.list().non_null(), |query: &Query| {
        let both = |&row: &Row| [Some(Either::Unsure(Unsure(row))), Some(Either::Sure(Sure(row)))];
        query.rows.iter().flat_map(both).collect::<Vec<_>>()
    });
    serve(built(b).serve().query(query(asks)))
}

/// A `Find` and a `Load` of one key are one key in one call. Where their objects go to one position,
/// they share them, and what is below runs once.
#[test]
fn a_find_and_a_load_of_one_key_share_what_is_found() {
    let service = of_an_interface(&[Ask::Key(3), Ask::Key(1), Ask::Key(3)]);
    let of = |field: &str, id: i64| format!(r#"{{"{field}":{{"hello":"hi {id}"}}}}"#);
    for (field, selection) in [("user", "{ hello }"), ("found", "{ ... on User { hello } }")] {
        for rows in ["rows", "swapped"] {
            let calls = Calls::default();
            let context = context(&calls);
            let response = ask(&service, &context, &format!("{{ {rows} {{ {field} {selection} }} }}"));
            answers(&response, &format!(r#"{{"{rows}":[{}]}}"#, [3, 3, 1, 1, 3, 3].map(|id| of(field, id)).join(",")), &[]);
            assert_eq!(calls.get(), [[3, 1]]);
            assert_eq!(kit::sorted(context.get::<Ran>().unwrap().0.flat()), [1, 3]);
        }
    }
    // Two fields of one type are two positions, and still one call.
    let service = by_methods(&[Ask::Key(3), Ask::Key(1)]);
    let calls = Calls::default();
    let context = context(&calls);
    let response = ask(&service, &context, "{ rows { row { hello } rowLoaded { hello } } }");
    let both = |id: i64| format!(r#"{{"row":{{"hello":"hi {id}"}},"rowLoaded":{{"hello":"hi {id}"}}}}"#);
    answers(&response, &format!(r#"{{"rows":[{},{}]}}"#, both(3), both(1)), &[]);
    assert_eq!((calls.get(), kit::sorted(context.get::<Ran>().unwrap().0.flat())), (vec![vec![3, 1]], vec![1, 1, 3, 3]));
}

/// What is missing is shared as well, and is null for the one and an error for the other, whichever asks
/// first: of objects at one position and at two, and of leaves, which have none.
#[test]
fn a_find_and_a_load_of_one_key_that_is_missing() {
    let service = of_an_interface(&[Ask::Key(0), Ask::Key(0)]);
    for (rows, sure, data) in [("rows", [0, 2], r#"[null,{"x":null},null,{"x":null}]"#), ("swapped", [1, 3], r#"[{"x":null},null,{"x":null},null]"#)] {
        for (field, selection) in [("user", "{ hello }"), ("found", "{ ... on User { hello } }")] {
            let calls = Calls::default();
            let response = ask(&service, &context(&calls), &format!("{{ {rows} {{ x: {field} {selection} }} }}"));
            let paths = sure.map(|row| format!(r#"["{rows}",{row},"x"]"#));
            answers(&response, &format!(r#"{{"{rows}":{data}}}"#), &paths.each_ref().map(|path| (NO_NULL, ErrorKind::Null, &**path)));
            assert_eq!(calls.get(), [[0]]);
        }
    }
    let service = by_methods(&[Ask::Key(0), Ask::Key(0)]);
    for (found, loaded) in [("row: row { hello }", "row: rowLoaded { hello }"), ("row: int", "row: intLoaded"), ("row: size", "row: sizeLoaded")] {
        let (none, null) = ("[null,null]", r#"[{"row":null},{"row":null}]"#);
        for (a, b, data, name) in [(found, loaded, [none, null], "a"), (loaded, found, [null, none], "b")] {
            let calls = Calls::default();
            let response = ask(&service, &context(&calls), &format!("{{ a: rows {{ {a} }} b: rows {{ {b} }} }}"));
            let paths = [0, 1].map(|row| format!(r#"["{name}",{row},"row"]"#));
            answers(&response, &format!(r#"{{"a":{},"b":{}}}"#, data[0], data[1]), &paths.each_ref().map(|path| (NO_NULL, ErrorKind::Null, &**path)));
            assert_eq!(calls.get(), [[0]], "{a} {b}");
        }
    }
}

/// A plan that is made by hand, where a `Find`, a `Load` and a `get` ask for the same keys in any order,
/// and the objects of the first two go to one position.
#[test]
fn a_find_a_load_and_a_get_in_a_plan_by_hand() {
    fn key(row: &Row) -> i64 {
        if let Ask::Key(key) = row.0 { key } else { panic!("each has a key") }
    }
    let forms = ["found", "loaded", "awaited"];
    for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0]] {
        let mut b = Operation::builder();
        let (root, row, user) = (b.position::<Query>(), b.position::<Row>(), b.position::<kit::User>());
        b.field(root, "rows", row.list(), by_ref(|query: &Query| &query.rows));
        b.field(user, "hello", Ty::STRING, kit::hello);
        for form in order {
            match forms[form] {
                "found" => _ = b.field(row, "found", user.object().non_null(), |row: &Row, users: Lookup<UserById>| users.find(key(row))),
                "loaded" => _ = b.field(row, "loaded", user.object(), |row: &Row, users: Lookup<UserById>| users.load(key(row))),
                _ => _ = b.field(row, "awaited", Ty::INT, async |row: &Row, users: Lookup<'_, UserById>| users.get(key(row)).await.map(|user| user.map(|user| user.id))),
            }
        }
        let op = kit::Op::new(b, root);
        let (users, ran) = (UserById::default(), Ran::default());
        let calls = users.calls.clone();
        let response = op.run_with(&query(&[Ask::Key(3), Ask::Key(0), Ask::Key(3)]), &Context::new().with(users).with(ran.clone()));
        let three = order.map(|form| [r#""found":{"hello":"hi 3"}"#, r#""loaded":{"hello":"hi 3"}"#, r#""awaited":3"#][form]).join(",");
        answers(&response, &format!(r#"{{"rows":[{{{three}}},null,{{{three}}}]}}"#), &[(NO_NULL, ErrorKind::Null, r#"["rows",1,"found"]"#)]);
        assert_eq!((calls.get(), ran.0.get()), (vec![vec![3, 0]], vec![vec![3]]), "{order:?}");
    }
}

/// A key that was answered long before, for a `Find` or for a `Load`, is there for the other at once.
#[test]
fn a_find_of_a_key_that_was_answered() {
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Waves {
        waves: Vec<Wave>,
    }
    #[derive(Object)]
    struct Wave {
        number: i32,
    }
    struct Turn(Arc<Gate>);
    impl Resource for Turn {}
    #[resolvers]
    impl Wave {
        async fn rows(&self, turn: &Turn) -> Vec<Option<Row>> {
            turn.0.wait(self.number.into()).await;
            [1, 0, 3].map(|key| Some(Row(Ask::Key(key)))).into()
        }
    }
    let mut b = Schema::builder();
    b.register::<Waves>();
    let service = serve(built(b).serve().query(Waves { waves: vec![Wave { number: 0 }, Wave { number: 1 }] }));
    let (first, later) = ("rows { row { ...U } }", "rows { row: rowLoaded { ...U } }");
    for (fields, null_first) in [([first, later], true), ([later, first], false)] {
        let (calls, gate) = (Calls::default(), Arc::<Gate>::default());
        let context = context(&calls).with(Turn(gate.clone()));
        // Each wave has both fields, and the null that one of them may not be.
        let document = format!("{{ waves {{ a: {} b: {} }} }} fragment U on User {{ id hello }}", fields[0], fields[1]);
        let mut request = Stepped::new(service.execute(&document, None, None, Request::new(&context)));
        request.expect_parked();
        gate.open(0);
        request.expect_parked();
        assert_eq!(calls.get(), [[1, 0, 3]]);
        gate.open(1);
        let Reply::Answered(response) = request.expect_done() else { panic!("the request is right") };
        let user = |id| format!(r#"{{"row":{{"id":{id},"hello":"hi {id}"}}}}"#);
        let rows = |null: &str| format!("[{},{null},{}]", user(1), user(3));
        let (one, other) = (rows("null"), rows(r#"{"row":null}"#));
        let wave = if null_first { format!(r#"{{"a":{one},"b":{other}}}"#) } else { format!(r#"{{"a":{other},"b":{one}}}"#) };
        let name = if null_first { "a" } else { "b" };
        let paths = [0, 1].map(|wave| format!(r#"["waves",{wave},"{name}",1,"row"]"#));
        answers(&response, &format!(r#"{{"waves":[{wave},{wave}]}}"#), &paths.each_ref().map(|path| (NO_NULL, ErrorKind::Null, &**path)));
        assert_eq!(calls.get().len(), 1);
        // Once at each of the two positions, and not again in the second wave.
        assert_eq!(kit::sorted(context.get::<Ran>().unwrap().0.flat()), [1, 1, 3, 3]);
    }
}

// ---- Requests that are cut short --------------------------------------------------------

/// A `Find` that the request did not get to is an error of that kind, and no null that it found.
#[test]
fn a_find_without_the_points() {
    struct Dear;
    impl Loader for Dear {
        type Key = i64;
        type Value = User;
        const COST: u32 = 5;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<User>> {
            panic!("{keys:?} were not paid for");
        }
    }
    let mut b = Schema::builder();
    let (query_type, user) = (b.object::<Query>("Query"), b.register::<User>());
    b.field(query_type, "user", user.non_null(), |_: &Query, users: Lookup<Dear>| users.find(1));
    b.field(query_type, "one", INT, |_: &Query| 1);
    let service = serve(built(b).serve().query(query(&[])));
    let context = Context::new().with(Dear).with(Ran::default());
    let request = Request::new(&context).budget(Budget { points: 4, ..Budget::UNLIMITED });
    let Reply::Answered(response) = block_on(service.execute("{ one user { id } }", None, None, request)) else { panic!("the request is right") };
    answers(&response, "null", &[("field `user` was not resolved: the request had not enough points left", ErrorKind::Cut, r#"["user"]"#)]);
    assert_eq!(response.cut, Some(Cut::Points));
}

// ---- In a generic type ------------------------------------------------------------------

/// A loader that has the parameter of a type, and a type that finds with it.
#[test]
fn in_a_generic_type() {
    #[derive(Object)]
    struct Pinned<T: ObjectType + Make> {
        #[graphql(skip)]
        key: i64,
        #[graphql(skip)]
        _of: PhantomData<fn() -> T>,
    }

    #[resolvers]
    impl<T: ObjectType + Make> Pinned<T> {
        fn item(&self, all: Lookup<Finds<T>>) -> Find<Finds<T>> {
            all.find(self.key)
        }

        fn maybe_item(&self, all: Lookup<Finds<T>>) -> Load<Finds<T>> {
            all.load(self.key)
        }

        /// By an argument, and as a list.
        fn items(&self, key: i32, all: Lookup<Finds<Vec<T>>>) -> Find<Finds<Vec<T>>> {
            all.find(key.into())
        }
    }

    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Pins {
        user: Pinned<User>,
        tag: Option<Pinned<Tag>>,
    }

    let mut b = Schema::builder();
    b.register::<Pins>();
    let schema = built(b);
    let printed = schema.definition().to_string();
    for (name, item) in [("UserPinned", "User"), ("TagPinned", "Tag")] {
        let expected = format!("type {name} {{\n  item: {item}!\n  maybeItem: {item}\n");
        assert!(printed.contains(&expected) && printed.contains(&format!("  items(key: Int!): [{item}!]!\n")), "{printed}");
    }
    fn pinned<T: ObjectType + Make>(key: i64) -> Pinned<T> {
        Pinned { key, _of: PhantomData }
    }
    let service = serve(schema.serve().query(Pins { user: pinned(1), tag: Some(pinned(0)) }));
    let calls = Calls::default();
    let context = context(&calls).with(Finds::<Tag>(calls.clone(), PhantomData)).with(Finds::<Vec<Tag>>(calls.clone(), PhantomData));
    answers(
        &ask(&service, &context, "{ user { item { id } maybeItem { id } items(key: 3) { id } } tag { maybeItem { text } items(key: 0) { text } } }"),
        r#"{"user":{"item":{"id":1},"maybeItem":{"id":1},"items":[{"id":3},{"id":4}]},"tag":{"maybeItem":null,"items":[]}}"#,
        &[],
    );
    assert_eq!(kit::sorted(calls.flat()), [0, 0, 1, 3]);
    answers(&ask(&service, &context, "{ tag { item { text } maybeItem { text } } }"), r#"{"tag":null}"#, &[(NO_NULL, ErrorKind::Null, r#"["tag","item"]"#)]);
}
