//! Rust types as GraphQL types: the object type a struct is the rows of, the type of a field
//! by what its resolver returns, and the type of an argument by what it is read as.

// Pointers to what needs none, and to one another, are what some of these tests are about.
#![allow(clippy::borrowed_box, clippy::box_collection, clippy::redundant_allocation, clippy::type_complexity, clippy::vec_box)]

mod schema_kit;

use std::fmt::Debug;
use std::sync::{Arc, Mutex, Weak};

use manifold::*;
use schema_kit::*;

// ---- Object types -----------------------------------------------------------------------

struct Author {
    name: String,
    books: Vec<Book>,
}

struct Book {
    title: String,
}

/// A query root and, to look things up in, every author.
struct Library(Vec<Author>);

impl Library {
    fn authors(&self) -> &[Author] {
        &self.0
    }
}

impl Resource for Library {}

/// Refers to `Book`, which refers back, and to itself.
impl ObjectType for Author {
    const NAME: &'static str = "Author";

    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Author>>) {
        fn friends<'a>(author: &Author, library: &'a Library) -> Vec<&'a Author> {
            library.0.iter().filter(|other| other.name != author.name).collect()
        }
        let book = schema.register::<Book>();
        schema.field(this, "name", STRING.non_null(), by_ref(|author: &Author| &author.name));
        schema.field(this, "books", book.non_null().list().non_null(), by_ref(|author: &Author| &author.books));
        schema.field(this, "friends", this.non_null().list().non_null(), friends);
    }
}

impl ObjectType for Book {
    const NAME: &'static str = "Book";

    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Book>>) {
        fn author<'a>(book: &Book, library: &'a Library) -> Option<&'a Author> {
            library.0.iter().find(|author| author.books.iter().any(|own| own.title == book.title))
        }
        let author_type = schema.register::<Author>();
        schema.field(this, "title", STRING.non_null(), by_ref(|book: &Book| &book.title));
        schema.field(this, "author", author_type, author);
    }
}

impl OutputType for Book {
    type Kind = Object<Book>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Book>> {
        object_type::<Book>(schema)
    }
}

impl ObjectType for Library {
    const NAME: &'static str = "Query";

    fn fields(schema: &mut SchemaBuilder, this: Type<Object<Library>>) {
        let authors = <&[Author]>::ty(schema);
        schema.field(this, "authors", authors, Library::authors);
    }
}

impl OutputType for Library {
    type Kind = Object<Library>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Library>> {
        object_type::<Library>(schema)
    }
}

impl OutputType for Author {
    type Kind = Object<Author>;

    fn ty(schema: &mut SchemaBuilder) -> Type<Object<Author>> {
        object_type::<Author>(schema)
    }
}

fn library() -> Library {
    let author = |name: &str, titles: &[&str]| Author { name: name.into(), books: titles.iter().map(|title| Book { title: (*title).into() }).collect() };
    Library(vec![author("Ada", &["Notes"]), author("Bob", &["Tides", "Looms"])])
}

const LIBRARY: &str = "type Query {
  authors: [Author!]!
}

type Author {
  name: String!
  books: [Book!]!
  friends: [Author!]!
}

type Book {
  title: String!
  author: Author
}";

/// Types that refer to each other in a circle are each added once, however they are reached
/// and however often they are asked for.
#[test]
fn a_type_is_registered_once() {
    let mut b = Schema::builder();
    let query = b.register::<Library>();
    let (author, book) = (b.register::<Author>(), b.register::<Book>());
    assert_eq!(query.id(), b.register::<Library>().id());
    assert_eq!(author.id(), b.register::<Author>().id());
    assert_eq!(author.id(), object_type::<Author>(&mut b).id());
    assert_ne!(author.id(), book.id());
    assert_eq!(built(b).definition().to_string(), LIBRARY);
}

/// Each builder has the types for itself, with numbers of its own.
#[test]
fn builders_register_the_same_type_apart() {
    let (mut first, mut second) = (Schema::builder(), Schema::builder());
    second.scalar("Before");
    let (of_first, of_second) = (first.register::<Library>(), second.register::<Library>());
    assert_ne!(of_first.id(), of_second.id());
    assert_eq!(built(first).definition().to_string(), LIBRARY);
    assert_eq!(built(second).definition().to_string(), format!("scalar Before\n\n{LIBRARY}"));
}

#[test]
fn registered_types_answer() {
    let mut b = Schema::builder();
    b.register::<Library>();
    let service = service(b, library());
    let context = Context::new().with(library());
    let document = "{ authors { name books { title author { name } } friends { name } } }";
    let expected = concat!(
        r#"{"data":{"authors":[{"name":"Ada","books":[{"title":"Notes","author":{"name":"Ada"}}],"friends":[{"name":"Bob"}]},"#,
        r#"{"name":"Bob","books":[{"title":"Tides","author":{"name":"Bob"}},{"title":"Looms","author":{"name":"Bob"}}],"friends":[{"name":"Ada"}]}]}}"#
    );
    assert_eq!(ask_with(&service, document, None, Request::new(&context)), expected);
}

/// Two Rust types that take one name are an error that names both, and says nothing of their
/// fields. An object type that was defined by hand is not the registered one.
#[test]
fn a_name_is_registered_for_one_rust_type() {
    struct Impostor;
    impl ObjectType for Impostor {
        const NAME: &'static str = "Author";

        fn fields(schema: &mut SchemaBuilder, this: Type<Object<Impostor>>) {
            schema.field(this, "fake", BOOLEAN, |_: &Impostor| true);
        }
    }

    impl OutputType for Impostor {
        type Kind = Object<Impostor>;

        fn ty(schema: &mut SchemaBuilder) -> Type<Object<Impostor>> {
            object_type::<Impostor>(schema)
        }
    }
    let mut b = Schema::builder();
    b.register::<Library>();
    b.register::<Impostor>();
    let two = "object type `Author` is two Rust types, `rust_types::Author` and `rust_types::a_name_is_registered_for_one_rust_type::Impostor`: one of them has to have another name";
    assert_eq!(schema_errors(b), [two]);

    let mut b = Schema::builder();
    b.object::<Author>("Author");
    b.register::<Library>();
    assert_eq!(schema_errors(b), ["type `Author` is defined twice"]);
}

// ---- Types of fields --------------------------------------------------------------------

/// The type of a field that returns a `T`, as a schema writes it.
fn output<T: OutputType + ?Sized>() -> String {
    let mut b = Schema::builder();
    b.register::<Library>();
    let ty = T::ty(&mut b);
    built(b).definition().written(ty.written()).to_string()
}

#[test]
fn a_field_has_the_type_of_what_it_returns() {
    let table = [
        (output::<i32>(), "Int!"),
        (output::<i64>(), "Int!"),
        (output::<u32>(), "Int!"),
        (output::<f64>(), "Float!"),
        (output::<bool>(), "Boolean!"),
        (output::<String>(), "String!"),
        (output::<str>(), "String!"),
        (output::<Id>(), "ID!"),
        (output::<Author>(), "Author!"),
        (output::<&str>(), "String!"),
        (output::<&&i32>(), "Int!"),
        (output::<Box<str>>(), "String!"),
        (output::<Arc<Author>>(), "Author!"),
        (output::<Option<bool>>(), "Boolean"),
        (output::<Option<Option<bool>>>(), "Boolean"),
        (output::<&Option<Id>>(), "ID"),
        (output::<Option<&Author>>(), "Author"),
        (output::<Result<Author, String>>(), "Author!"),
        (output::<Result<Option<i32>, Failure>>(), "Int"),
        (output::<Option<Result<i32, String>>>(), "Int"),
        (output::<Vec<i32>>(), "[Int!]!"),
        (output::<[f64]>(), "[Float!]!"),
        (output::<&[Author]>(), "[Author!]!"),
        (output::<Vec<Option<String>>>(), "[String]!"),
        (output::<[Option<&Author>]>(), "[Author]!"),
        (output::<Option<Vec<i32>>>(), "[Int!]"),
        (output::<Option<&[i32]>>(), "[Int!]"),
        (output::<Option<Vec<Option<Author>>>>(), "[Author]"),
        (output::<Vec<Vec<i32>>>(), "[[Int!]!]!"),
        (output::<Vec<Option<Vec<Option<Id>>>>>(), "[[ID]]!"),
        (output::<Result<Vec<Result<&Author, String>>, String>>(), "[Author!]!"),
        (output::<Arc<Vec<Box<Option<Arc<str>>>>>>(), "[String]!"),
    ];
    for (number, (written, expected)) in table.iter().enumerate() {
        assert_eq!(written, expected, "row {number}");
    }
}

/// The type of what a resolver returns is one the resolver can be given for: the kind that
/// `OutputType` says is the kind of the declared field.
#[test]
fn a_resolver_fits_the_type_of_what_it_returns() {
    fn add<P, T: OutputType, Form>(b: &mut SchemaBuilder, on: Type<Object<P>>, name: &str, resolver: impl Resolver<P, T::Kind, Form>) {
        let ty = T::ty(b);
        b.field(on, name, ty, resolver);
    }
    struct Query {
        library: Library,
        id: Id,
    }
    fn first(query: &Query) -> Option<&Author> {
        query.library.0.first()
    }
    fn nested(query: &Query) -> Vec<Vec<&Author>> {
        vec![vec![], query.library.0.iter().collect()]
    }
    fn failing(_: &Query) -> Result<Option<Id>, String> {
        Err("no".into())
    }
    fn wide(_: &Query) -> i64 {
        1 << 31
    }
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    add::<_, Vec<Option<i32>>, _>(&mut b, query, "numbers", |_: &Query| vec![Some(1), None]);
    add::<_, Id, _>(&mut b, query, "id", |_: &Query| Id::from("a\"b"));
    add::<_, &Id, _>(&mut b, query, "sameId", by_ref(|query: &Query| &query.id));
    add::<_, Option<&Author>, _>(&mut b, query, "first", first);
    add::<_, Vec<Vec<&Author>>, _>(&mut b, query, "nested", nested);
    add::<_, Result<Option<Id>, String>, _>(&mut b, query, "failing", failing);
    add::<_, u32, _>(&mut b, query, "most", |_: &Query| i32::MAX as u32);
    add::<_, Option<i64>, _>(&mut b, query, "wide", wide);
    let service = service(b, Query { library: library(), id: Id::from(7.to_string()) });
    data(&service, "{ numbers id sameId most }", r#"{"numbers":[1,null],"id":"a\"b","sameId":"7","most":2147483647}"#);
    data(&service, "{ first { name } nested { name } }", r#"{"first":{"name":"Ada"},"nested":[[],[{"name":"Ada"},{"name":"Bob"}]]}"#);
    fails(&service, "{ failing }", &[("no", 3, r#"["failing"]"#)], r#"{"failing":null}"#);
    // An integer that is no `Int` is an error of the field.
    fails(&service, "{ wide }", &[("Int cannot represent the value 2147483648", 3, r#"["wide"]"#)], r#"{"wide":null}"#);
}

// ---- What a struct keeps ----------------------------------------------------------------

/// A row of an object type, and one that says which it is.
#[derive(Clone)]
struct Item {
    name: &'static str,
    object: ObjectId,
}

impl Typed for Item {
    fn object(&self) -> ObjectId {
        self.object
    }
}

/// The items that a shelf is made of.
struct Items {
    a: Item,
    b: Item,
    c: Item,
}

/// A struct with a field for each line of `kept`, and a field of the schema for each way to
/// return what it keeps: `lent` by reference and `owned` by value, each from a function that is
/// pure, that is `async`, and that is called once for all shelves. A line of `picked` is what a
/// function makes of a shelf, returned by the same three.
///
/// Each line is `name: Rust type, wrappers of the declared type, the value, the response`.
macro_rules! shelf {
    ($items:ident; kept { $($own:ident: $own_ty:ty, [$($own_wrap:tt)*], $own_value:expr, $own_expected:literal;)* } picked($shelf:ident) { $($lend:ident: $lend_ty:ty, [$($lend_wrap:tt)*], $lend_value:expr, $lend_expected:literal;)* }) => {
        struct Shelf {
            $($own: $own_ty,)*
        }

        impl Shelf {
            fn new($items: &Items) -> Shelf {
                Shelf { $($own: $own_value,)* }
            }
        }

        mod lent {
            use super::*;
            $(pub fn $own(shelf: &Shelf) -> &$own_ty { &shelf.$own })*
        }
        mod lent_later {
            use super::*;
            $(pub async fn $own(shelf: &Shelf) -> &$own_ty { Pause(1).await; &shelf.$own })*
        }
        mod lent_together {
            use super::*;
            $(pub async fn $own(shelves: Vec<&Shelf>) -> Vec<&$own_ty> { shelves.into_iter().map(lent::$own).collect() })*
        }
        mod owned {
            use super::*;
            $(pub fn $own(shelf: &Shelf) -> $own_ty { shelf.$own.clone() })*
        }
        mod owned_later {
            use super::*;
            $(pub async fn $own(shelf: &Shelf) -> $own_ty { Pause(1).await; shelf.$own.clone() })*
        }
        mod owned_together {
            use super::*;
            $(pub async fn $own(shelves: Vec<&Shelf>) -> Vec<$own_ty> { shelves.into_iter().map(owned::$own).collect() })*
        }

        mod picked {
            use super::*;
            $(pub fn $lend($shelf: &Shelf) -> $lend_ty { $lend_value })*
        }
        mod picked_later {
            use super::*;
            $(pub async fn $lend(shelf: &Shelf) -> $lend_ty { Pause(1).await; picked::$lend(shelf) })*
        }
        mod picked_together {
            use super::*;
            $(pub async fn $lend(shelves: Vec<&Shelf>) -> Vec<$lend_ty> { shelves.into_iter().map(picked::$lend).collect() })*
        }

        shelf!(@fields fields_of_an_object, Object<Item>; $($own [$($own_wrap)*])*; $($lend [$($lend_wrap)*])*);
        shelf!(@fields fields_of_a_typed_row, OneOf<Item>; $($own [$($own_wrap)*])*; $($lend [$($lend_wrap)*])*);

        /// Every line, with the value that its fields have to have and whether it is `kept`.
        const SHELF: &[(&str, &str, bool)] = &[$((stringify!($own), $own_expected, true),)* $((stringify!($lend), $lend_expected, false),)*];
    };
    (@fields $function:ident, $kind:ty; $($own:ident [$($own_wrap:tt)*])*; $($lend:ident [$($lend_wrap:tt)*])*) => {
        fn $function(b: &mut SchemaBuilder, on: Type<Object<Shelf>>, item: Type<$kind>) {
            $(b.field(on, concat!("lent_", stringify!($own)), item $($own_wrap)*, lent::$own);)*
            $(b.field(on, concat!("lent_later_", stringify!($own)), item $($own_wrap)*, lent_later::$own);)*
            $(b.field(on, concat!("lent_together_", stringify!($own)), item $($own_wrap)*, lent_together::$own);)*
            $(b.field(on, concat!("owned_", stringify!($own)), item $($own_wrap)*, owned::$own);)*
            $(b.field(on, concat!("owned_later_", stringify!($own)), item $($own_wrap)*, owned_later::$own);)*
            $(b.field(on, concat!("owned_together_", stringify!($own)), item $($own_wrap)*, owned_together::$own);)*
            $(b.field(on, concat!("picked_", stringify!($lend)), item $($lend_wrap)*, picked::$lend);)*
            $(b.field(on, concat!("picked_later_", stringify!($lend)), item $($lend_wrap)*, picked_later::$lend);)*
            $(b.field(on, concat!("picked_together_", stringify!($lend)), item $($lend_wrap)*, picked_together::$lend);)*
        }
    };
}

shelf! {
    items;
    kept {
        plain: Item, [], items.a.clone(), "A";
        option: Option<Item>, [], Some(items.b.clone()), "B";
        none: Option<Item>, [], None, "null";
        nested_option: Option<Option<Item>>, [], Some(Some(items.a.clone())), "A";
        boxed: Box<Item>, [], Box::new(items.b.clone()), "B";
        arc: Arc<Item>, [], Arc::new(items.c.clone()), "C";
        maybe_box: Option<Box<Item>>, [], Some(Box::new(items.a.clone())), "A";
        maybe_arc: Option<Arc<Item>>, [], Some(Arc::new(items.b.clone())), "B";
        no_arc: Option<Arc<Item>>, [], None, "null";
        box_maybe: Box<Option<Item>>, [], Box::new(Some(items.c.clone())), "C";
        arc_maybe: Arc<Option<Item>>, [], Arc::new(None), "null";
        arc_box: Arc<Box<Item>>, [], Arc::new(Box::new(items.a.clone())), "A";
        box_arc: Box<Arc<Item>>, [], Box::new(Arc::new(items.a.clone())), "A";
        vec: Vec<Item>, [.list()], vec![items.a.clone(), items.b.clone()], "[A,B]";
        empty: Vec<Item>, [.list()], vec![], "[]";
        maybe_vec: Option<Vec<Item>>, [.list()], Some(vec![items.c.clone()]), "[C]";
        no_vec: Option<Vec<Item>>, [.list()], None, "null";
        arc_vec: Arc<Vec<Item>>, [.list()], Arc::new(vec![items.b.clone(), items.a.clone()]), "[B,A]";
        box_vec: Box<Vec<Item>>, [.list()], Box::new(vec![items.a.clone()]), "[A]";
        holes: Vec<Option<Item>>, [.list()], vec![None, Some(items.a.clone()), None, Some(items.c.clone())], "[null,A,null,C]";
        boxes: Vec<Box<Item>>, [.list()], vec![Box::new(items.c.clone()), Box::new(items.a.clone())], "[C,A]";
        arcs: Vec<Arc<Item>>, [.list()], vec![Arc::new(items.b.clone()), Arc::new(items.c.clone())], "[B,C]";
        no_arcs: Vec<Arc<Item>>, [.list()], vec![], "[]";
        hole_boxes: Vec<Option<Box<Item>>>, [.list()], vec![None, Some(Box::new(items.b.clone()))], "[null,B]";
        hole_arcs: Vec<Option<Arc<Item>>>, [.list()], vec![Some(Arc::new(items.b.clone())), None], "[B,null]";
        arc_arcs: Arc<Vec<Arc<Item>>>, [.list()], Arc::new(vec![Arc::new(items.a.clone()), Arc::new(items.b.clone())]), "[A,B]";
        rows: Vec<Vec<Item>>, [.list().list()], vec![vec![items.a.clone()], vec![], vec![items.b.clone(), items.c.clone()]], "[[A],[],[B,C]]";
        row_holes: Vec<Option<Vec<Item>>>, [.list().list()], vec![None, Some(vec![items.a.clone()])], "[null,[A]]";
        rows_of_holes: Vec<Vec<Option<Item>>>, [.list().list()], vec![vec![None], vec![Some(items.b.clone())]], "[[null],[B]]";
        rows_of_arcs: Vec<Vec<Arc<Item>>>, [.list().list()], vec![vec![Arc::new(items.b.clone())], vec![]], "[[B],[]]";
        arc_rows: Vec<Arc<Vec<Item>>>, [.list().list()], vec![Arc::new(vec![items.a.clone(), items.b.clone()])], "[[A,B]]";
        box_rows: Vec<Box<Vec<Item>>>, [.list().list()], vec![Box::new(vec![items.a.clone(), items.b.clone()]), Box::new(vec![])], "[[A,B],[]]";
        cube: Vec<Vec<Vec<Item>>>, [.list().list().list()], vec![vec![vec![items.a.clone()], vec![]], vec![]], "[[[A],[]],[]]";
        deep: Option<Vec<Option<Arc<Vec<Option<Box<Item>>>>>>>, [.list().list()], Some(vec![None, Some(Arc::new(vec![None, Some(Box::new(items.c.clone()))]))]), "[null,[null,C]]";
        box_slice: Box<[Item]>, [.list()], Box::new([items.a.clone(), items.b.clone()]), "[A,B]";
        arc_slice: Arc<[Item]>, [.list()], Arc::new([items.c.clone()]), "[C]";
        no_slice: Arc<[Item]>, [.list()], Arc::new([]), "[]";
        maybe_slice: Option<Arc<[Item]>>, [.list()], Some(Arc::new([items.a.clone()])), "[A]";
        box_holes: Box<[Option<Item>]>, [.list()], Box::new([None, Some(items.b.clone())]), "[null,B]";
        arc_slice_of_arcs: Arc<[Arc<Item>]>, [.list()], Arc::new([Arc::new(items.b.clone()), Arc::new(items.a.clone())]), "[B,A]";
        box_slice_of_rows: Box<[Vec<Item>]>, [.list().list()], Box::new([vec![items.a.clone()], vec![]]), "[[A],[]]";
        box_slices: Vec<Box<[Item]>>, [.list().list()], vec![Box::new([items.a.clone()]), Box::new([])], "[[A],[]]";
        arc_slices: Vec<Arc<[Item]>>, [.list().list()], vec![Arc::new([]), Arc::new([items.b.clone(), items.c.clone()])], "[[],[B,C]]";
    }
    picked(shelf) {
        slice_of_holes: &[Option<Item>], [.list()], &shelf.holes[1..], "[A,null,C]";
        slice_of_boxes: &[Box<Item>], [.list()], &shelf.boxes, "[C,A]";
        slice_of_arcs: &[Arc<Item>], [.list()], &shelf.arcs[..1], "[B]";
        empty_slice_of_arcs: &[Arc<Item>], [.list()], &shelf.no_arcs, "[]";
        slice_of_hole_arcs: &[Option<Arc<Item>>], [.list()], &shelf.hole_arcs, "[B,null]";
        slice_of_rows: &[Vec<Item>], [.list().list()], &shelf.rows, "[[A],[],[B,C]]";
        slice_of_rows_of_arcs: &[Vec<Arc<Item>>], [.list().list()], &shelf.rows_of_arcs, "[[B],[]]";
        slice_of_slices: &[Arc<[Item]>], [.list().list()], &shelf.arc_slices, "[[],[B,C]]";
        lent_holes: Vec<&Option<Item>>, [.list()], shelf.holes.iter().rev().collect(), "[C,null,A,null]";
        lent_boxes: Vec<&Box<Item>>, [.list()], shelf.boxes.iter().collect(), "[C,A]";
        lent_arcs: Vec<&Arc<Item>>, [.list()], shelf.arcs.iter().rev().collect(), "[C,B]";
        lent_slices: Vec<&Box<[Item]>>, [.list().list()], shelf.box_slices.iter().collect(), "[[A],[]]";
        lent_rows: Vec<&Vec<Item>>, [.list().list()], shelf.rows.iter().rev().collect(), "[[B,C],[],[A]]";
        lent_rows_of_holes: Vec<&Vec<Option<Item>>>, [.list().list()], shelf.rows_of_holes.iter().collect(), "[[null],[B]]";
        slices_of_rows: Vec<&[Item]>, [.list().list()], vec![&shelf.vec, &shelf.vec[1..], &[]], "[[A,B],[B],[]]";
        slices_of_arcs: Vec<&[Arc<Item>]>, [.list().list()], vec![&shelf.arcs, &[]], "[[B,C],[]]";
        slices_of_holes: Vec<&[Option<Item>]>, [.list().list()], shelf.holes.chunks(2).collect(), "[[null,A],[null,C]]";
        maybe_slice_of_arcs: Option<&[Arc<Item>]>, [.list()], Some(&shelf.arcs), "[B,C]";
        no_slice_of_arcs: Option<&[Arc<Item>]>, [.list()], shelf.arcs.get(5..), "null";
        tried_slice_of_arcs: Result<&[Arc<Item>], String>, [.list()], Ok(&shelf.arcs), "[B,C]";
        maybe_lent: Vec<Option<&Arc<Item>>>, [.list()], vec![None, shelf.arcs.first()], "[null,B]";
        slices_or_none: Vec<Option<&[Arc<Item>]>>, [.list().list()], vec![Some(&shelf.arcs), None], "[[B,C],null]";
    }
}

/// Everything a struct may keep of rows is a result by reference and by value, and so are
/// slices of it and what is picked out of it, for objects of one type and for rows that say
/// their own.
#[test]
fn what_a_struct_keeps_is_returned_as_it_is() {
    struct Query(Vec<Shelf>);
    for typed in [false, true] {
        let mut b = Schema::builder();
        let (query, shelf_type, item) = (b.object::<Query>("Query"), b.object::<Shelf>("Shelf"), b.object::<Item>("Item"));
        b.field(query, "shelves", shelf_type.list(), by_ref(|query: &Query| &query.0));
        b.field(item, "name", STRING, |item: &Item| item.name.to_owned());
        let other = b.object::<Item>("Other");
        b.field(other, "name", STRING, |item: &Item| item.name.to_uppercase());
        if typed {
            let any = b.union_of::<Item>("Any");
            b.member(any, item).member(any, other);
            fields_of_a_typed_row(&mut b, shelf_type, any);
        } else {
            fields_of_an_object(&mut b, shelf_type, item);
        }
        let named = |name, ty: Type<Object<Item>>| Item { name, object: manifold::plan::object_id(ty.id()) };
        let items = Items { a: named("a", item), b: named("b", other), c: named("c", item) };
        // Two, so that what is called once for all is called for more than one.
        let service = service(b, Query(vec![Shelf::new(&items), Shelf::new(&items)]));
        // The second item is of the other type, where a row says which it is.
        let (select, second) = if typed { ("{ ... on Item { name } ... on Other { name } }", "B") } else { ("{ name }", "b") };
        for (field, expected, kept) in SHELF {
            let expected = expected.replace('A', r#"{"name":"_"}"#).replace('B', &format!(r#"{{"name":"{second}"}}"#)).replace('C', r#"{"name":"c"}"#).replace('_', "a");
            let forms: &[&str] = if *kept { &["lent", "lent_later", "lent_together", "owned", "owned_later", "owned_together"] } else { &["picked", "picked_later", "picked_together"] };
            for form in forms {
                let document = format!("{{ shelves {{ value: {form}_{field} {select} }} }}");
                data(&service, &document, &format!(r#"{{"shelves":[{{"value":{expected}}},{{"value":{expected}}}]}}"#));
            }
        }
    }
}

/// An item of a list that has to be there and is not, inside what a struct keeps: the null
/// goes up as from any list.
#[test]
fn a_hole_in_what_a_struct_keeps_is_a_null() {
    struct Query {
        holes: Vec<Option<Arc<Item>>>,
        rows: Vec<Vec<Option<Item>>>,
        none: Option<Item>,
    }
    let mut b = Schema::builder();
    let (query, item) = (b.object::<Query>("Query"), b.object::<Item>("Item"));
    b.field(item, "name", STRING, |item: &Item| item.name.to_owned());
    b.field(query, "holes", item.non_null().list(), by_ref(|query: &Query| &query.holes));
    b.field(query, "rows", item.non_null().list().list(), by_ref(|query: &Query| &query.rows));
    b.field(query, "none", item.non_null(), by_ref(|query: &Query| &query.none));
    let a = Item { name: "a", object: ObjectId(0) };
    let service = service(b, Query { holes: vec![Some(Arc::new(a.clone())), None], rows: vec![vec![Some(a.clone())], vec![Some(a), None]], none: None });
    let no_item = "a non-null list item resolved to null";
    fails(&service, "{ holes { name } }", &[(no_item, 3, r#"["holes",1]"#)], r#"{"holes":null}"#);
    fails(&service, "{ rows { name } }", &[(no_item, 3, r#"["rows",1,1]"#)], r#"{"rows":[[{"name":"a"}],null]}"#);
    fails(&service, "{ none { name } }", &[("a non-null field resolved to null", 3, r#"["none"]"#)], "null");
}

/// A row that is itself a `Box`, an `Arc`, an `Option` or a `Vec` is a row, and what is
/// returned of it is read as it would be of any type.
#[test]
fn rows_that_are_containers_are_rows() {
    macro_rules! forms {
        ($($row:ty, $make:expr, $name:expr;)*) => {$({
            struct Query {
                rows: Vec<$row>,
            }
            fn one(query: &Query) -> &$row { &query.rows[0] }
            fn own(query: &Query) -> $row { query.rows[0].clone() }
            async fn own_later(query: &Query) -> $row { query.rows[0].clone() }
            fn some(query: &Query) -> Option<&$row> { query.rows.first() }
            fn tried(query: &Query) -> Result<$row, String> { Ok(query.rows[0].clone()) }
            fn slice(query: &Query) -> &[$row] { &query.rows }
            fn vec(query: &Query) -> &Vec<$row> { &query.rows }
            fn own_vec(query: &Query) -> Vec<$row> { query.rows.clone() }
            fn lent(query: &Query) -> Vec<&$row> { query.rows.iter().collect() }
            fn holes(query: &Query) -> Vec<Option<&$row>> { query.rows.iter().map(Some).collect() }
            fn own_holes(query: &Query) -> Vec<Option<$row>> { query.rows.iter().cloned().map(Some).collect() }
            fn tries(query: &Query) -> Vec<Result<&$row, String>> { query.rows.iter().map(Ok).collect() }
            fn nested(query: &Query) -> Vec<Vec<$row>> { vec![query.rows.clone()] }
            fn slices(query: &Query) -> Vec<&[$row]> { vec![&query.rows] }
            let mut b = Schema::builder();
            let (query, item) = (b.object::<Query>("Query"), b.object::<$row>("Item"));
            b.field(item, "name", STRING, $name);
            b.field(query, "one", item, one);
            b.field(query, "own", item, own);
            b.field(query, "ownLater", item, own_later);
            b.field(query, "some", item, some);
            b.field(query, "tried", item, tried);
            b.field(query, "slice", item.list(), slice);
            b.field(query, "vec", item.list(), vec);
            b.field(query, "ownVec", item.list(), own_vec);
            b.field(query, "lent", item.list(), lent);
            b.field(query, "holes", item.list(), holes);
            b.field(query, "ownHoles", item.list(), own_holes);
            b.field(query, "tries", item.list(), tries);
            b.field(query, "nested", item.list().list(), nested);
            b.field(query, "slices", item.list().list(), slices);
            let service = service(b, Query { rows: vec![$make] });
            for (fields, expected) in [
                (&["one", "own", "ownLater", "some", "tried"][..], r#"{"name":"a"}"#),
                (&["slice", "vec", "ownVec", "lent", "holes", "ownHoles", "tries"][..], r#"[{"name":"a"}]"#),
                (&["nested", "slices"][..], r#"[[{"name":"a"}]]"#),
            ] {
                for field in fields {
                    data(&service, &format!("{{ {field} {{ name }} }}"), &format!(r#"{{"{field}":{expected}}}"#));
                }
            }
        })*};
    }
    #[derive(Clone)]
    struct Text(&'static str);
    forms! {
        Arc<Text>, Arc::new(Text("a")), |row: &Arc<Text>| row.0.to_owned();
        Box<Text>, Box::new(Text("a")), |row: &Box<Text>| row.0.to_owned();
        Option<Text>, Some(Text("a")), |row: &Option<Text>| row.as_ref().map(|text| text.0.to_owned());
        Vec<Text>, vec![Text("a")], |row: &Vec<Text>| row[0].0.to_owned();
        Vec<Arc<Text>>, vec![Arc::new(Text("a"))], |row: &Vec<Arc<Text>>| row[0].0.to_owned();
    }
}

/// A leaf behind a pointer is the leaf, by reference and by value, in lists and options.
#[test]
fn a_leaf_behind_a_pointer_is_the_leaf() {
    struct Query {
        boxed: Box<str>,
        shared: Arc<str>,
        lent: &'static str,
        number: Box<i32>,
        id: Arc<Id>,
        maybe: Option<Arc<str>>,
        none: Option<Box<str>>,
        list: Vec<Arc<str>>,
        lents: Vec<&'static str>,
        numbers: Arc<[f64]>,
        deep: Arc<Vec<Option<Box<str>>>>,
    }
    macro_rules! both {
        ($b:ident, $on:ident: $($name:ident: $ty:ty, $declared:expr;)*) => {$({
            fn lent(query: &Query) -> &$ty { &query.$name }
            fn owned(query: &Query) -> $ty { query.$name.clone() }
            async fn later(query: &Query) -> $ty { query.$name.clone() }
            async fn lent_later(query: &Query) -> &$ty { &query.$name }
            $b.field($on, concat!("lent_", stringify!($name)), $declared, lent);
            $b.field($on, concat!("owned_", stringify!($name)), $declared, owned);
            $b.field($on, concat!("later_", stringify!($name)), $declared, later);
            $b.field($on, concat!("lent_later_", stringify!($name)), $declared, lent_later);
        })*};
    }
    let mut b = Schema::builder();
    let query = b.object::<Query>("Query");
    both! {
        b, query:
        boxed: Box<str>, STRING; shared: Arc<str>, STRING; lent: &'static str, STRING; number: Box<i32>, INT; id: Arc<Id>, ID;
        maybe: Option<Arc<str>>, STRING; none: Option<Box<str>>, STRING; list: Vec<Arc<str>>, STRING.list(); lents: Vec<&'static str>, STRING.list();
        numbers: Arc<[f64]>, FLOAT.list(); deep: Arc<Vec<Option<Box<str>>>>, STRING.list();
    }
    let row = Query {
        boxed: "b\"".into(),
        shared: "s".into(),
        lent: "l",
        number: Box::new(-7),
        id: Arc::new(Id::from("i")),
        maybe: Some("m".into()),
        none: None,
        list: vec!["x".into(), "y".into()],
        lents: vec!["z"],
        numbers: Arc::new([0.5, 2.0]),
        deep: Arc::new(vec![None, Some("d".into())]),
    };
    let service = service(b, row);
    let expected = [
        ("boxed", r#""b\"""#),
        ("shared", r#""s""#),
        ("lent", r#""l""#),
        ("number", "-7"),
        ("id", r#""i""#),
        ("maybe", r#""m""#),
        ("none", "null"),
        ("list", r#"["x","y"]"#),
        ("lents", r#"["z"]"#),
        ("numbers", "[0.5,2]"),
        ("deep", r#"[null,"d"]"#),
    ];
    for (name, value) in expected {
        for form in ["lent", "owned", "later", "lent_later"] {
            data(&service, &format!("{{ {form}_{name} }}"), &format!(r#"{{"{form}_{name}":{value}}}"#));
        }
    }
}

/// An `Arc` that a resolver returns by value is kept for as long as the response needs it,
/// also where the last other one is gone, and no longer.
#[test]
fn an_arc_by_value_lives_until_the_response_is_written() {
    async fn slow(item: &Item) -> String {
        Pause(3).await;
        item.name.to_owned()
    }
    fn fresh(_: &(), made: &Made) -> Vec<Arc<Item>> {
        let items: Vec<Arc<Item>> = ["a", "b"].map(|name| Arc::new(Item { name, object: ObjectId(0) })).into();
        made.0.lock().unwrap().extend(items.iter().map(Arc::downgrade));
        items
    }
    async fn fresh_later(row: &(), made: &Made) -> Vec<Arc<Item>> {
        fresh(row, made)
    }
    #[derive(Default)]
    struct Made(Mutex<Vec<Weak<Item>>>);
    impl Resource for Made {}
    let mut b = Schema::builder();
    let (query, item) = (b.object::<()>("Query"), b.object::<Item>("Item"));
    b.field(item, "name", STRING, |item: &Item| item.name.to_owned());
    b.field(item, "slow", STRING, slow);
    b.field(query, "fresh", item.list(), fresh);
    b.field(query, "freshLater", item.list(), fresh_later);
    let service = service(b, ());
    for field in ["fresh", "freshLater"] {
        for select in ["name", "slow"] {
            let context = Context::new().with(Made::default());
            let response = ask_with(&service, &format!("{{ {field} {{ {select} }} }}"), None, Request::new(&context));
            assert_eq!(response, format!(r#"{{"data":{{"{field}":[{{"{select}":"a"}},{{"{select}":"b"}}]}}}}"#));
            let made = context.get::<Made>().unwrap().0.lock().unwrap();
            assert!(!made.is_empty() && made.iter().all(|item| item.upgrade().is_none()), "{field} {select}");
        }
    }
}

// ---- Types of arguments -----------------------------------------------------------------

/// The type of an argument that is read as a `T`, as a schema writes it.
fn input<T: InputType>() -> String {
    let mut b = Schema::builder();
    b.register::<Library>();
    let ty = T::ty(&mut b);
    built(b).definition().written(ty.written()).to_string()
}

#[test]
fn an_argument_has_the_type_it_is_read_as() {
    let table = [
        (input::<i32>(), "Int!"),
        (input::<i64>(), "Int!"),
        (input::<u32>(), "Int!"),
        (input::<Option<Vec<u32>>>(), "[Int!]"),
        (input::<f64>(), "Float!"),
        (input::<Option<f32>>(), "Float"),
        (input::<Vec<f32>>(), "[Float!]!"),
        (input::<bool>(), "Boolean!"),
        (input::<String>(), "String!"),
        (input::<Id>(), "ID!"),
        (input::<Option<i32>>(), "Int"),
        (input::<Vec<Id>>(), "[ID!]!"),
        (input::<Option<Vec<f64>>>(), "[Float!]"),
        (input::<Vec<Option<bool>>>(), "[Boolean]!"),
        (input::<Option<Vec<Option<Vec<String>>>>>(), "[[String!]]"),
    ];
    for (written, expected) in table {
        assert_eq!(written, expected);
    }
}

fn int(text: &str) -> Value {
    Value::Int(text.into())
}

fn list(items: impl Into<Vec<Value>>) -> Value {
    Value::List(items.into())
}

/// Each value is read as what stands beside it.
#[track_caller]
fn reads<T: InputType + Debug + PartialEq>(cases: impl IntoIterator<Item = (Value, T)>) {
    for (value, expected) in cases {
        assert_eq!(T::read(Some(&value)), Ok(expected), "{value}");
    }
}

/// None of the values can be read as a `T`.
#[track_caller]
fn refuses<T: InputType + Debug + PartialEq>(message: &str, values: impl IntoIterator<Item = Value>) {
    for value in values {
        assert_eq!(T::read(Some(&value)), Err(message.to_owned()), "{value}");
    }
}

/// Neither can null, nor an argument that has no value.
#[track_caller]
fn refuses_nothing<T: InputType + Debug + PartialEq>(message: &str) {
    refuses::<T>(message, [Value::Null]);
    assert_eq!(T::read(None), Err(message.to_owned()));
}

#[test]
fn a_leaf_is_read_from_a_value_of_its_type() {
    let not = "it is not an integer of 32 bits";
    reads::<i32>([(int("7"), 7), (int("-2147483648"), i32::MIN), (int("2147483647"), i32::MAX)]);
    refuses::<i32>(not, [int("2147483648"), Value::from(1.0), Value::from("7"), Value::from(true), list([int("7")])]);
    refuses_nothing::<i32>(not);

    reads::<i64>([(int("7"), 7), (int("-2147483648"), i64::from(i32::MIN)), (int("2147483647"), i64::from(i32::MAX))]);
    refuses::<i64>(not, [int("2147483648"), int("-2147483649"), Value::from(1.0), Value::from("7"), Value::from(true)]);
    refuses_nothing::<i64>(not);

    let not = "it is not an integer of 32 bits that is not negative";
    reads::<u32>([(int("0"), 0), (int("-0"), 0), (int("2147483647"), i32::MAX as u32)]);
    refuses::<u32>(not, [int("-1"), int("-2147483648"), int("2147483648"), int("4294967295"), Value::from(1.0), Value::from("7")]);
    refuses_nothing::<u32>(not);

    let not = "it is not a number";
    reads::<f64>([(Value::from(0.25), 0.25), (Value::Float("-1e3".into()), -1000.0), (int("3"), 3.0)]);
    refuses::<f64>(not, [Value::Float("1e999".into()), Value::from("3"), Value::from(false)]);
    refuses_nothing::<f64>(not);

    let not = "it is not a number that an `f32` has";
    reads::<f32>([(Value::from(0.25), 0.25), (Value::from(0.1), 0.1), (int("3"), 3.0), (Value::from(f64::from(f32::MAX)), f32::MAX), (Value::from(1e-60), 0.0)]);
    // What a default is made from is the number as it is written, which is read as the same `f32`.
    for (number, written) in [(0.1, "0.1"), (-1.5, "-1.5"), (16777217.0, "16777216"), (f32::MAX, "3.4028235e38")] {
        assert_eq!(Value::from(number).to_string().trim_end_matches(".0"), written);
        reads::<f32>([(Value::from(number), number)]);
    }
    refuses::<f32>(not, [Value::from(1e39), Value::from(-1e39), Value::Float("1e999".into()), Value::from("3"), Value::from(false)]);
    refuses_nothing::<f32>(not);

    let not = "it is not true or false";
    reads::<bool>([(Value::from(true), true), (Value::from(false), false)]);
    refuses::<bool>(not, [int("1"), Value::from("true"), Value::enumeration("TRUE")]);
    refuses_nothing::<bool>(not);

    let not = "it is not a string";
    reads::<String>([(Value::from("a"), "a".to_owned()), (Value::from(""), String::new())]);
    refuses::<String>(not, [Value::enumeration("A"), int("1"), list([Value::from("a")]), Value::Object(vec![])]);
    refuses_nothing::<String>(not);

    let not = "it is not an `ID`";
    reads::<Id>([(Value::from("a"), Id::from("a"))]);
    refuses::<Id>(not, [int("1"), Value::enumeration("A")]);
    refuses_nothing::<Id>(not);
}

#[test]
fn an_option_is_none_for_null_and_for_nothing() {
    reads::<Option<i32>>([(int("7"), Some(7)), (Value::Null, None)]);
    assert_eq!(Option::<i32>::read(None), Ok(None));
    refuses::<Option<i32>>("it is not an integer of 32 bits", [Value::from("7")]);
    reads::<Option<Vec<i32>>>([(list([]), Some(vec![])), (Value::Null, None)]);
    assert_eq!(Option::<Vec<i32>>::read(None), Ok(None));
    refuses::<Option<Vec<i32>>>("it is not a list", [int("7")]);
}

#[test]
fn a_list_is_read_item_by_item() {
    let (one, two) = (int("1"), int("2"));
    reads::<Vec<i32>>([(list([one.clone(), two.clone(), one.clone()]), vec![1, 2, 1]), (list([]), vec![])]);
    refuses::<Vec<i32>>("in item 2, it is not an integer of 32 bits", [list([one.clone(), Value::Null, Value::Null])]);
    refuses::<Vec<i32>>("it is not a list", [one.clone(), Value::Object(vec![])]);
    refuses_nothing::<Vec<i32>>("it is not a list");
    reads::<Vec<Option<i32>>>([(list([Value::Null, two.clone()]), vec![None, Some(2)])]);
    reads::<Vec<Vec<i32>>>([(list([list([one.clone()]), list([])]), vec![vec![1], vec![]])]);
    refuses::<Vec<Vec<i32>>>("in item 2, in item 1, it is not an integer of 32 bits", [list([list([one]), list([Value::from(true), two])])]);
}

/// `Id` as a value of its own.
#[test]
fn an_id_is_its_text() {
    let id = Id::from("user:1");
    assert_eq!(id, Id::from("user:1".to_owned()));
    assert_eq!(id, Id("user:1".into()));
    assert_eq!(id.to_string(), "user:1");
    assert_eq!(Id::default().to_string(), "");
    assert!(Id::from("a") < Id::from("b"));
}
