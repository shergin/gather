//! What a loader may find, and what a field is that is resolved with it: whatever a resolver may
//! return a reference to. Each form by the derive and by hand, for a key that is found, one that is
//! missing and one that failed.

mod kit;
mod schema_kit;

use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use kit::{Calls, Gate, Ran, Stepped, block_on};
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

#[derive(Object)]
struct Tag {
    text: String,
}

/// A union that holds one of its rows in an `Arc` and the other as it is.
#[derive(Union)]
enum Found {
    User(Arc<User>),
    Tag(Tag),
}

#[derive(Interface)]
#[graphql(fields = ["hello"])]
enum Greets {
    User(User),
}

#[derive(Enum, Clone, Copy)]
enum Size {
    Small,
    VeryLarge,
}

impl Resource for Ran {}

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
    Found: |key| if key % 2 == 0 { Found::Tag(Tag { text: format!("t{key}") }) } else { Found::User(Arc::new(User::make(key))) };
    Greets: |key| Greets::User(User::make(key));
    Size: |key| if key % 2 == 0 { Size::Small } else { Size::VeryLarge };
    i32: |key| key as i32;
    f64: |key| key as f64 / 2.0;
    bool: |key| key % 2 == 0;
    String: |key| format!("s{key}");
    Arc<str>: |key| format!("s{key}").into();
    Id: |key| Id(format!("i{key}"));
}

impl<T: Make> Make for Arc<T> {
    fn make(key: i64) -> Self {
        Arc::new(T::make(key))
    }
}

impl<T: Make> Make for Box<T> {
    fn make(key: i64) -> Self {
        Box::new(T::make(key))
    }
}

/// Nothing for an even key.
impl<T: Make> Make for Option<T> {
    fn make(key: i64) -> Self {
        (key % 2 != 0).then(|| T::make(key))
    }
}

/// As many as the key says, of the keys from it on.
impl<T: Make> Make for Vec<T> {
    fn make(key: i64) -> Self {
        (key..key * 2).map(T::make).collect()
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

/// The same value without a loader: what a resolver returns a reference to.
struct Kept<V>(V);

impl<V: Send + Sync + 'static> Resource for Kept<V> {}

/// The key that is kept as well.
const KEPT: i64 = 3;

/// A row that asks for what is under its key, or for nothing if it has none.
#[derive(Clone, Copy)]
struct Row {
    key: Option<i64>,
}

fn ask<V: Make>(row: &Row, all: Lookup<Finds<V>>) -> Load<Finds<V>> {
    row.key.map_or_else(|| all.none(), |key| all.load(key))
}

// ---- Each form --------------------------------------------------------------------------

/// One form of a value: the field that a load makes of it, its type, what is selected of it, and its
/// JSON for key 1, for key 2 and for key [`KEPT`].
type Form = (&'static str, &'static str, &'static str, [&'static str; 3]);

const FORMS: [Form; 24] = [
    ("row", "User", "{ id }", [r#"{"id":1}"#, r#"{"id":2}"#, r#"{"id":3}"#]),
    ("arc", "User", "{ id }", [r#"{"id":1}"#, r#"{"id":2}"#, r#"{"id":3}"#]),
    ("boxed", "User", "{ hello }", [r#"{"hello":"hi 1"}"#, r#"{"hello":"hi 2"}"#, r#"{"hello":"hi 3"}"#]),
    ("maybe", "User", "{ id }", [r#"{"id":1}"#, "null", r#"{"id":3}"#]),
    ("rows", "[User!]!", "{ id }", [r#"[{"id":1}]"#, r#"[{"id":2},{"id":3}]"#, r#"[{"id":3},{"id":4},{"id":5}]"#]),
    ("arcs", "[User!]!", "{ hello }", [r#"[{"hello":"hi 1"}]"#, r#"[{"hello":"hi 2"},{"hello":"hi 3"}]"#, r#"[{"hello":"hi 3"},{"hello":"hi 4"},{"hello":"hi 5"}]"#]),
    ("arcOfRows", "[User!]!", "{ id }", [r#"[{"id":1}]"#, r#"[{"id":2},{"id":3}]"#, r#"[{"id":3},{"id":4},{"id":5}]"#]),
    ("holes", "[User]!", "{ id }", [r#"[{"id":1}]"#, r#"[null,{"id":3}]"#, r#"[{"id":3},null,{"id":5}]"#]),
    // The one list that a loader can say is null.
    ("maybeRows", "[User!]", "{ id }", [r#"[{"id":1}]"#, "null", r#"[{"id":3},{"id":4},{"id":5}]"#]),
    ("lists", "[[User!]!]!", "{ id }", [r#"[[{"id":1}]]"#, r#"[[{"id":2},{"id":3}],[{"id":3},{"id":4},{"id":5}]]"#, LISTS]),
    ("union", "Found", FOUND, [r#"{"id":1}"#, r#"{"text":"t2"}"#, r#"{"id":3}"#]),
    ("unions", "[Found!]!", FOUND, [r#"[{"id":1}]"#, r#"[{"text":"t2"},{"id":3}]"#, r#"[{"id":3},{"text":"t4"},{"id":5}]"#]),
    ("arcOfUnion", "Found", FOUND, [r#"{"id":1}"#, r#"{"text":"t2"}"#, r#"{"id":3}"#]),
    ("interface", "Greets", "{ hello }", [r#"{"hello":"hi 1"}"#, r#"{"hello":"hi 2"}"#, r#"{"hello":"hi 3"}"#]),
    ("interfaces", "[Greets!]!", "{ hello }", [r#"[{"hello":"hi 1"}]"#, r#"[{"hello":"hi 2"},{"hello":"hi 3"}]"#, r#"[{"hello":"hi 3"},{"hello":"hi 4"},{"hello":"hi 5"}]"#]),
    ("int", "Int", "", ["1", "2", "3"]),
    ("float", "Float", "", ["0.5", "1", "1.5"]),
    ("boolean", "Boolean", "", ["false", "true", "false"]),
    ("string", "String", "", [r#""s1""#, r#""s2""#, r#""s3""#]),
    ("arcStr", "String", "", [r#""s1""#, r#""s2""#, r#""s3""#]),
    ("id", "ID", "", [r#""i1""#, r#""i2""#, r#""i3""#]),
    ("size", "Size", "", [r#""VERY_LARGE""#, r#""SMALL""#, r#""VERY_LARGE""#]),
    ("maybeInt", "Int", "", ["1", "null", "3"]),
    ("ints", "[Int!]!", "", ["[1]", "[2,3]", "[3,4,5]"]),
];

const FOUND: &str = "{ ... on User { id } ... on Tag { text } }";
const LISTS: &str = r#"[[{"id":3},{"id":4},{"id":5}],[{"id":4},{"id":5},{"id":6},{"id":7}],[{"id":5},{"id":6},{"id":7},{"id":8},{"id":9}]]"#;

/// A type of each form, with its field and with one that returns a reference to the kept value.
macro_rules! rows {
    ($($name:ident $kept:ident: $value:ty;)*) => {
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
                fn $name(&self, all: Lookup<Finds<$value>>) -> Load<Finds<$value>> {
                    ask(self, all)
                }

                fn $kept<'a>(&self, kept: &'a Kept<$value>) -> &'a $value {
                    &kept.0
                }
            )*
        }

        /// A context with a loader of each, and with each of them kept.
        fn context(calls: &Calls) -> Context {
            Context::new().with(Ran::default())$(.with(Finds::<$value>(calls.clone(), PhantomData)).with(Kept(<$value>::make(KEPT))))*
        }
    };
}
rows! {
    row kept_row: User;
    arc kept_arc: Arc<User>;
    boxed kept_boxed: Box<User>;
    maybe kept_maybe: Option<User>;
    rows kept_rows: Vec<User>;
    arcs kept_arcs: Vec<Arc<User>>;
    arc_of_rows kept_arc_of_rows: Arc<Vec<User>>;
    holes kept_holes: Vec<Option<User>>;
    maybe_rows kept_maybe_rows: Option<Vec<User>>;
    lists kept_lists: Vec<Vec<User>>;
    union kept_union: Found;
    unions kept_unions: Vec<Found>;
    arc_of_union kept_arc_of_union: Arc<Found>;
    interface kept_interface: Greets;
    interfaces kept_interfaces: Vec<Greets>;
    int kept_int: i32;
    float kept_float: f64;
    boolean kept_boolean: bool;
    string kept_string: String;
    arc_str kept_arc_str: Arc<str>;
    id kept_id: Id;
    size kept_size: Size;
    maybe_int kept_maybe_int: Option<i32>;
    ints kept_ints: Vec<i32>;
}

/// Each row may be null, so that a failure below it is seen where it is.
#[derive(Object)]
struct Query {
    #[graphql(skip)]
    keys: Vec<Option<i64>>,
}

#[resolvers]
impl Query {
    fn rows(&self) -> Vec<Option<Row>> {
        self.keys.iter().map(|&key| Some(Row { key })).collect()
    }
}

/// The reply to a query for `rows`, each under its key.
fn answer(service: &Service, context: &Context, selected: &str) -> String {
    let reply = block_on(service.execute(&format!("{{ rows {{ {selected} }} }}"), None, None, Request::new(context)));
    String::from_utf8(reply.to_json()).unwrap()
}

fn rows_json<'a>(name: &str, values: impl IntoIterator<Item = &'a str>) -> String {
    let rows: Vec<String> = values.into_iter().map(|value| if value == "lost" { "null".to_owned() } else { format!(r#"{{"{name}":{value}}}"#) }).collect();
    format!(r#""data":{{"rows":[{}]}}"#, rows.join(","))
}

/// The JSON of a field of this type for which nothing is found.
fn nothing(ty: &str) -> &'static str {
    if ty.starts_with('[') { "[]" } else { "null" }
}

const KEYS: [Option<i64>; 7] = [Some(1), Some(0), Some(2), None, Some(3), Some(2), Some(-5)];

/// Checks a field of each form: keys that are found, two of them one key; one that is missing and no
/// key at all, which are null, or the empty list where the field is a list; and a key that failed,
/// which is an error, and null if the field may be that.
#[track_caller]
fn check_form(service: &Service, (name, ty, selection, [one, two, three]): Form) {
    let (calls, error) = (Calls::default(), r#""errors":[{"message":"nothing under -5","locations":[{"line":1,"column":10}],"path":["rows",6,"#);
    let none = nothing(ty);
    // A list may not be null, and takes the row with it.
    let failed = if ty.ends_with('!') { "lost" } else { "null" };
    let expected = format!(r#"{{{error}"{name}"]}}],{}}}"#, rows_json(name, [one, none, two, none, three, two, failed]));
    assert_eq!(answer(service, &context(&calls), &format!("{name} {selection}")), expected, "{name}");
    assert_eq!(calls.get(), [[1, 0, 2, 3, -5]], "{name}");
}

fn type_of(service: &Service, field: &str) -> String {
    let schema = service.schema();
    schema.written(schema.type_named("Row").unwrap().field(field).unwrap_or_else(|| panic!("no field `{field}`")).ty()).to_string()
}

/// A method that returns a load is a field of the type that the loader's values have. It is nullable,
/// unless it is a list, which is empty where nothing is found.
#[test]
fn each_form_by_a_method() {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = serve(built(b).serve().query(Query { keys: KEYS.into() }));
    for form in FORMS {
        assert_eq!(type_of(&service, form.0), form.1);
        check_form(&service, form);
        // It is resolved as by a method that returns a reference to what the loader finds.
        let kept = format!("kept{}{}", form.0[..1].to_uppercase(), &form.0[1..]);
        let calls = Calls::default();
        let found = answer(&service, &context(&calls), &format!("kept: {kept} {}", form.2));
        assert_eq!(found, format!("{{{}}}", rows_json("kept", [form.3[2]; 7])), "{kept}");
        assert!(calls.get().is_empty());
    }
}

/// The same fields, each given to a type that is written by hand, where the type says what the
/// resolver returns.
#[test]
fn each_form_by_hand() {
    let mut b = Schema::builder();
    let (query, row) = (b.object::<Query>("Query"), b.object::<Row>("Row"));
    let (user, found, greets) = (b.register::<User>(), <Found as OutputType>::ty(&mut b).or_null(), <Greets as OutputType>::ty(&mut b).or_null());
    let size = <Size as OutputType>::ty(&mut b).or_null();
    b.field(query, "rows", row.list().non_null(), |query: &Query| query.keys.iter().map(|&key| Some(Row { key })).collect::<Vec<_>>());
    let users = user.non_null().list().non_null();
    b.field(row, "row", user, |row: &Row, all: Lookup<Finds<User>>| ask(row, all));
    b.field(row, "arc", user, |row: &Row, all: Lookup<Finds<Arc<User>>>| ask(row, all));
    b.field(row, "boxed", user, |row: &Row, all: Lookup<Finds<Box<User>>>| ask(row, all));
    b.field(row, "maybe", user, |row: &Row, all: Lookup<Finds<Option<User>>>| ask(row, all));
    b.field(row, "rows", users, |row: &Row, all: Lookup<Finds<Vec<User>>>| ask(row, all));
    b.field(row, "arcs", users, |row: &Row, all: Lookup<Finds<Vec<Arc<User>>>>| ask(row, all));
    b.field(row, "arcOfRows", users, |row: &Row, all: Lookup<Finds<Arc<Vec<User>>>>| ask(row, all));
    b.field(row, "holes", user.list().non_null(), |row: &Row, all: Lookup<Finds<Vec<Option<User>>>>| ask(row, all));
    b.field(row, "maybeRows", user.non_null().list(), |row: &Row, all: Lookup<Finds<Option<Vec<User>>>>| ask(row, all));
    b.field(row, "lists", users.list().non_null(), |row: &Row, all: Lookup<Finds<Vec<Vec<User>>>>| ask(row, all));
    b.field(row, "union", found, |row: &Row, all: Lookup<Finds<Found>>| ask(row, all));
    b.field(row, "unions", found.non_null().list().non_null(), |row: &Row, all: Lookup<Finds<Vec<Found>>>| ask(row, all));
    b.field(row, "arcOfUnion", found, |row: &Row, all: Lookup<Finds<Arc<Found>>>| ask(row, all));
    b.field(row, "interface", greets, |row: &Row, all: Lookup<Finds<Greets>>| ask(row, all));
    b.field(row, "interfaces", greets.non_null().list().non_null(), |row: &Row, all: Lookup<Finds<Vec<Greets>>>| ask(row, all));
    b.field(row, "int", INT, |row: &Row, all: Lookup<Finds<i32>>| ask(row, all));
    b.field(row, "float", FLOAT, |row: &Row, all: Lookup<Finds<f64>>| ask(row, all));
    b.field(row, "boolean", BOOLEAN, |row: &Row, all: Lookup<Finds<bool>>| ask(row, all));
    b.field(row, "string", STRING, |row: &Row, all: Lookup<Finds<String>>| ask(row, all));
    b.field(row, "arcStr", STRING, |row: &Row, all: Lookup<Finds<Arc<str>>>| ask(row, all));
    b.field(row, "id", ID, |row: &Row, all: Lookup<Finds<Id>>| ask(row, all));
    b.field(row, "size", size, |row: &Row, all: Lookup<Finds<Size>>| ask(row, all));
    b.field(row, "maybeInt", INT, |row: &Row, all: Lookup<Finds<Option<i32>>>| ask(row, all));
    b.field(row, "ints", INT.non_null().list().non_null(), |row: &Row, all: Lookup<Finds<Vec<i32>>>| ask(row, all));
    let service = serve(built(b).serve().query(Query { keys: KEYS.into() }));
    for form in FORMS {
        assert_eq!(type_of(&service, form.0), form.1);
        check_form(&service, form);
    }
}

/// By hand a field may be declared otherwise than a method would be: a list that may be null, which is
/// empty all the same where nothing is found, and an object that may not be, which then is an error.
#[test]
fn nothing_at_a_field_declared_otherwise() {
    let mut b = Schema::builder();
    let (query, row, user) = (b.object::<Query>("Query"), b.object::<Row>("Row"), b.register::<User>());
    b.field(query, "rows", row.list().non_null(), |query: &Query| query.keys.iter().map(|&key| Some(Row { key })).collect::<Vec<_>>());
    b.field(row, "rows", user.list(), |row: &Row, all: Lookup<Finds<Vec<User>>>| ask(row, all));
    b.field(row, "ints", INT.list(), |row: &Row, all: Lookup<Finds<Vec<i32>>>| ask(row, all));
    b.field(row, "lists", user.list().list(), |row: &Row, all: Lookup<Finds<Vec<Vec<User>>>>| ask(row, all));
    b.field(row, "row", user.non_null(), |row: &Row, all: Lookup<Finds<User>>| ask(row, all));
    b.field(row, "int", INT.non_null(), |row: &Row, all: Lookup<Finds<i32>>| ask(row, all));
    let service = serve(built(b).serve().query(Query { keys: vec![Some(0), None, Some(1), Some(0)] }));
    let calls = Calls::default();
    for (field, one) in [("rows { id }", r#"[{"id":1}]"#), ("ints", "[1]"), ("lists { id }", r#"[[{"id":1}]]"#)] {
        let name = field.split(' ').next().unwrap();
        assert_eq!(answer(&service, &context(&calls), field), format!("{{{}}}", rows_json(name, ["[]", "[]", one, "[]"])));
    }
    for (field, one) in [("row { id }", r#"{"id":1}"#), ("int", "1")] {
        let name = field.split(' ').next().unwrap();
        let error = |row: usize| format!(r#"{{"message":"a non-null field resolved to null","locations":[{{"line":1,"column":10}}],"path":["rows",{row},"{name}"]}}"#);
        let expected = format!(r#"{{"errors":[{},{},{}],{}}}"#, error(0), error(1), error(3), rows_json(name, ["lost", "lost", one, "lost"]));
        assert_eq!(answer(&service, &context(&calls), field), expected);
    }
}

// ---- Places that are alike --------------------------------------------------------------

/// Rows at two places of a document that are selected from by one fragment: what is found goes to one
/// position, and an effect below it runs once for each object. Two selections, though they say the
/// same, are two positions.
#[test]
fn one_fragment_at_two_places_shares_what_is_found() {
    let mut b = Schema::builder();
    b.register::<Query>();
    let service = serve(built(b).serve().query(Query { keys: vec![Some(2), Some(1), Some(2)] }));
    let (rows, arcs) = (r#"[{"hello":"hi 2"},{"hello":"hi 3"}]"#, r#"[{"hello":"hi 1"}]"#);
    let all = format!(r#"[{{"rows":{rows}}},{{"rows":{arcs}}},{{"rows":{rows}}}]"#);
    for (document, runs) in [("{ a: rows { ...R } b: rows { ...R } } fragment R on Row { rows { hello } }", 1), ("{ a: rows { rows { hello } } b: rows { rows { hello } } }", 2)] {
        let calls = Calls::default();
        let context = context(&calls);
        let reply = block_on(service.execute(document, None, None, Request::new(&context)));
        assert_eq!(String::from_utf8(reply.to_json()).unwrap(), format!(r#"{{"data":{{"a":{all},"b":{all}}}}}"#));
        assert_eq!(calls.get(), [[2, 1]]);
        assert_eq!(kit::sorted(context.get::<Ran>().unwrap().0.flat()), [1, 2, 3].into_iter().flat_map(|id| vec![id; runs]).collect::<Vec<i64>>());
    }
}

// ---- Failures ---------------------------------------------------------------------------

/// The loader fails a key with an error of the application's, no key could be made for another, and
/// the loader returns too few results for a third: each fails the field, a list as any other, and is
/// of the kind that it is.
#[test]
fn a_load_of_a_list_that_fails() {
    #[derive(Debug, PartialEq)]
    struct Denied(i64);
    impl std::fmt::Display for Denied {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "denied with {}", self.0)
        }
    }

    struct Denies {
        miscounts: bool,
    }
    impl Loader for Denies {
        type Key = i64;
        type Value = Vec<Tag>;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Vec<Tag>>> {
            keys.iter().skip(usize::from(self.miscounts)).map(|&key| Loaded::Failed(Denied(key).into())).collect()
        }
    }

    #[derive(Object)]
    struct Query {
        items: Vec<Option<Item>>,
    }

    #[derive(Object)]
    struct Item {
        key: i32,
    }

    #[resolvers]
    impl Item {
        fn tags(&self, all: Lookup<Denies>) -> Load<Denies> {
            if self.key == 9 { all.fail(Denied(-9)) } else { all.load(self.key.into()) }
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let items = [4, 9, 4].map(|key| Some(Item { key }));
    let service = serve(built(b).serve().query(Query { items: items.into() }));
    let run = |miscounts| {
        let context = Context::new().with(Denies { miscounts });
        match block_on(service.execute("{ items { tags { text } } }", None, None, Request::new(&context))) {
            Reply::Answered(response) => response,
            Reply::Refused(refusal) => panic!("{refusal:?}"),
        }
    };
    let response = run(false);
    assert_eq!(response.data, br#"{"items":[null,null,null]}"#);
    let sources: Vec<_> = response.errors.iter().map(|error| (error.kind, error.path_json(), error.source::<Denied>().unwrap().0)).collect();
    let path = |item| format!(r#"["items",{item},"tags"]"#);
    assert_eq!(sources, [(ErrorKind::Failed, path(0), 4), (ErrorKind::Failed, path(1), -9), (ErrorKind::Failed, path(2), 4)]);
    // The two that asked for one key have the one value that it failed with.
    let source = |at: usize| response.errors[at].source.as_ref().unwrap();
    assert!(Arc::ptr_eq(source(0), source(2)));

    let response = run(true);
    assert_eq!(response.data, br#"{"items":[null,null,null]}"#);
    assert_eq!(response.errors.iter().map(|error| error.kind).collect::<Vec<_>>(), [ErrorKind::Mistake, ErrorKind::Failed, ErrorKind::Mistake]);
}

// ---- Beside `get` -----------------------------------------------------------------------

/// A field that is loaded and a resolver that awaits the same key: the loader is asked for it once,
/// and both have the value where the loader put it, whichever is first, and also if one of them asks
/// when the other was answered long before.
#[test]
fn a_load_beside_a_get_of_the_same_key() {
    /// A key with the addresses of what was found for it.
    type Put = (i64, Vec<String>);

    /// Notes where it put the places of each key.
    #[derive(Clone, Default)]
    struct Places(Calls, Arc<Mutex<Vec<Put>>>);
    impl Loader for Places {
        type Key = i64;
        type Value = Vec<Place>;

        async fn load(&self, keys: &[i64]) -> Vec<Loaded<Vec<Place>>> {
            self.0.record(keys);
            let find = |&key: &i64| {
                let places: Vec<Place> = (0..key).map(|id| Place { id: id as i32 }).collect();
                self.1.lock().unwrap().push((key, places.iter().map(Place::address).collect()));
                if key == 0 { Loaded::Missing } else { Loaded::Found(places) }
            };
            keys.iter().map(find).collect()
        }
    }

    #[derive(Object)]
    struct Place {
        id: i32,
    }

    #[resolvers]
    impl Place {
        fn address(&self) -> String {
            std::ptr::from_ref(self).addr().to_string()
        }
    }

    struct Wait(Arc<Gate>);
    impl Resource for Wait {}

    #[derive(Object)]
    struct Query {
        keys: Vec<Key>,
    }

    #[derive(Object)]
    struct Key {
        key: i32,
    }

    #[resolvers]
    impl Key {
        async fn awaited(&self, places: Lookup<'_, Places>) -> Result<Vec<String>, Failure> {
            Ok(places.get(self.key.into()).await?.into_iter().flatten().map(Place::address).collect())
        }

        fn loaded(&self, places: Lookup<Places>) -> Load<Places> {
            places.load(self.key.into())
        }

        /// The same object, when its key was answered long before.
        async fn later(&self, wait: &Wait) -> Key {
            wait.0.wait(1).await;
            Key { key: self.key }
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let keys = [2, 0, 2, 1];
    let service = serve(built(b).serve().query(Query { keys: keys.map(|key| Key { key }).into() }));
    for (fields, later) in [("awaited loaded { address }", "loaded { address } awaited"), ("loaded { address } awaited", "awaited loaded { address }")] {
        let (places, gate) = (Places::default(), Arc::<Gate>::default());
        let context = Context::new().with(places.clone()).with(Wait(gate.clone()));
        let document = format!("{{ keys {{ {fields} later {{ {later} }} }} }}");
        let mut request = Stepped::new(service.execute(&document, None, None, Request::new(&context)));
        request.expect_parked();
        gate.open(1);
        let reply = request.expect_done();

        let at = places.1.lock().unwrap().clone();
        let object = |fields: &str, key: i64| {
            let (_, places) = at.iter().find(|(known, _)| *known == key).unwrap();
            let awaited = format!(r#""awaited":[{}]"#, places.iter().map(|at| format!(r#""{at}""#)).collect::<Vec<_>>().join(","));
            let loaded = format!(r#""loaded":[{}]"#, places.iter().map(|at| format!(r#"{{"address":"{at}"}}"#)).collect::<Vec<_>>().join(","));
            if fields.starts_with("awaited") { format!("{awaited},{loaded}") } else { format!("{loaded},{awaited}") }
        };
        let expected = keys.map(|key| format!(r#"{{{},"later":{{{}}}}}"#, object(fields, key.into()), object(later, key.into()))).join(",");
        assert_eq!(String::from_utf8(reply.to_json()).unwrap(), format!(r#"{{"data":{{"keys":[{expected}]}}}}"#));
        assert_eq!(places.0.get(), [[2, 0, 1]]);
    }
}
