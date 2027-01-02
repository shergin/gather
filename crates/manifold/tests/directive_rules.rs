//! Directives that are rules: `SchemaBuilder::directive` and `directive_on`, in a schema of files and in one
//! that Rust types make; what files apply and nobody has a rule for, which is `ignored`, `missing` or an
//! error; and the list of who may read what (`Schema::rules`).

mod files_kit;
mod rule_kit;

use files_kit::from;
use manifold::*;
use rule_kit::*;

#[derive(Enum, Clone, Copy, PartialEq, PartialOrd, Debug)]
enum Role {
    Reader,
    Librarian,
    Admin,
}

/// What the directive `@hasRole` asks for.
#[derive(Arguments)]
struct HasRole {
    role: Role,
}

fn role_of(viewer: &Viewer) -> Role {
    match viewer {
        Viewer { staff: true, .. } => Role::Admin,
        Viewer { id: 1, .. } => Role::Librarian,
        _ => Role::Reader,
    }
}

fn has_role(Args(asked): Args<HasRole>, viewer: &Viewer, ran: &Ran) -> Result<(), String> {
    ran.add(format!("{:?}?", asked.role));
    if role_of(viewer) >= asked.role { Ok(()) } else { Err(format!("for a {:?}", asked.role)) }
}

/// Only reads.
const BO: Viewer = Viewer { id: 2, staff: false };

fn staff(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff { Ok(()) } else { Err("not staff") }
}

#[track_caller]
fn service_of(b: SchemaBuilder, query: impl AnyRow) -> Service {
    service(b, query)
}

/// The errors of a schema in the order in which they are told.
#[track_caller]
fn errors_in_order(b: SchemaBuilder) -> Vec<String> {
    match b.build() {
        Err(SchemaError::Schema(errors)) => errors.iter().map(|error| error.to_string()).collect(),
        Err(SchemaError::Code(errors)) => panic!("the code is wrong, and not the schema:\n{errors}"),
        Ok(schema) => panic!("the schema is built:\n{}", schema.definition()),
    }
}

// ---- A server whose schema was written first ------------------------------------------------

/// The files of a library, as a server had it whose code a tool wrote from them: types that are extended in
/// other files, a directive that says who may read something, and some that are for the tool.
const LIBRARY: [(&str, &str); 4] = [
    (
        "schema.graphqls",
        "directive @hasRole(role: Role!) on FIELD_DEFINITION | OBJECT | INTERFACE
directive @owned on FIELD_DEFINITION | OBJECT
directive @goField(forceResolver: Boolean, name: String) on FIELD_DEFINITION | INPUT_FIELD_DEFINITION
directive @goModel(model: String) on OBJECT | INPUT_OBJECT | SCALAR | ENUM
enum Role @goModel(model: \"auth.Role\") { READER LIBRARIAN ADMIN }
type Query
type Mutation",
    ),
    (
        "book.graphqls",
        "extend type Query { books: [Book!]! }
type Book @goModel(model: \"model.Book\") { title: String! @goField(name: \"Name\") price: Int @hasRole(role: LIBRARIAN) }
extend type Mutation { addBook(title: String!): Book @hasRole(role: ADMIN) }",
    ),
    (
        "reader.graphqls",
        "extend type Query { readers: [Reader] @hasRole(role: READER) reader(id: ID!): Reader }
type Reader { id: ID! email: String @owned loans: [Loan!] }",
    ),
    (
        "loan.graphqls",
        "extend type Query { loans: [Loan] find(id: ID!): Found }
type Loan @hasRole(role: LIBRARIAN) { id: ID! by: Reader fine: Int @hasRole(role: ADMIN) }
union Found = Loan | Reader",
    ),
];

#[derive(Object)]
struct Query;

#[derive(Object)]
struct Mutation;

#[derive(Object)]
struct Book {
    title: String,
    price: Option<i32>,
}

#[derive(Object, Clone)]
struct Reader {
    id: Id,
    email: Option<String>,
}

#[derive(Object, Clone)]
struct Loan {
    id: Id,
    fine: Option<i32>,
}

#[derive(Union)]
enum Found {
    Reader(Reader),
    Loan(Loan),
}

fn reader(id: i32) -> Reader {
    Reader { id: id.to_string().into(), email: Some(format!("{id}@a")) }
}

#[resolvers]
impl Query {
    fn books(&self) -> Vec<Book> {
        vec![Book { title: "Notes".into(), price: Some(5) }]
    }

    fn readers(&self, ran: &Ran) -> Option<Vec<Option<Reader>>> {
        ran.add("readers");
        Some(vec![Some(reader(1)), Some(reader(2))])
    }

    fn reader(&self, id: Id) -> Option<Reader> {
        Some(Reader { email: Some("x".into()), id })
    }

    fn loans(&self, ran: &Ran) -> Vec<Option<Loan>> {
        ran.add("loans");
        vec![Some(Loan { id: "l1".into(), fine: Some(3) })]
    }

    fn find(&self, id: Id, ran: &Ran) -> Option<Found> {
        ran.add("find");
        Some(if id.0.starts_with('l') { Found::Loan(Loan { id, fine: None }) } else { Found::Reader(Reader { id, email: None }) })
    }
}

#[resolvers]
impl Mutation {
    fn add_book(&self, title: String, ran: &Ran) -> Option<Book> {
        ran.add(format!("added {title}"));
        Some(Book { title, price: None })
    }
}

#[resolvers]
impl Reader {
    fn loans(&self, ran: &Ran) -> Option<Vec<Loan>> {
        ran.add(format!("loans of {}", self.id));
        Some(vec![])
    }
}

#[resolvers]
impl Loan {
    fn by(&self) -> Option<Reader> {
        Some(reader(1))
    }
}

fn owned(reader: &Reader, viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff || reader.id.0 == viewer.id.to_string() { Ok(()) } else { Err("not yours") }
}

/// The library with its code, and what `say` says of the directives.
fn library(say: impl FnOnce(&mut SchemaBuilder, Type<Object<Reader>>)) -> SchemaBuilder {
    let mut b = Schema::builder();
    b.files(LIBRARY);
    b.register::<Query>();
    b.register::<Mutation>();
    let reader = b.register::<Reader>();
    say(&mut b, reader);
    b
}

fn whole() -> SchemaBuilder {
    library(|b, reader| {
        b.directive("hasRole", has_role).directive_on(reader, "owned", owned).ignored(["goField", "goModel"]);
    })
}

fn serve_library(b: SchemaBuilder) -> Service {
    serve(built(b).serve().query(Query).mutation(Mutation))
}

/// Each directive holds where the files apply it, in whichever file that is, on a field, on a type, and on
/// what an extension adds.
#[test]
fn a_library_of_files() {
    let service = serve_library(whole());
    denied(&service, BO, "{ books { title price } }", &[("for a Librarian", 17, r#"["books",0,"price"]"#)], r#"{"books":[{"title":"Notes","price":null}]}"#, &["Librarian?"]);
    allowed(&service, ADA, "{ books { title price } }", r#"{"books":[{"title":"Notes","price":5}]}"#, &["Librarian?"]);
    denied(
        &service,
        BO,
        "{ readers { id email } }",
        &[("not yours", 16, r#"["readers",0,"email"]"#)],
        r#"{"readers":[{"id":"1","email":null},{"id":"2","email":"2@a"}]}"#,
        &["Reader?", "readers"],
    );

    // A type: nothing is looked up for who may see none, and a field of it asks for more.
    denied(&service, BO, "{ loans { id } }", &[("for a Librarian", 3, r#"["loans"]"#)], r#"{"loans":null}"#, &["Librarian?"]);
    denied(
        &service,
        ADA,
        "{ loans { id fine } }",
        &[("for a Admin", 14, r#"["loans",0,"fine"]"#)],
        r#"{"loans":[{"id":"l1","fine":null}]}"#,
        &["Librarian?", "loans", "Librarian?", "Admin?"],
    );
    denied(&service, BO, "{ reader(id: 2) { email loans { id } } }", &[("for a Librarian", 25, r#"["reader","loans"]"#)], r#"{"reader":{"email":"x","loans":null}}"#, &["Librarian?"]);
    denied(&service, BO, r#"{ find(id: "l1") { __typename ... on Loan { id } } }"#, &[("for a Librarian", 3, r#"["find"]"#)], r#"{"find":null}"#, &["find", "Librarian?"]);
    allowed(&service, BO, r#"{ find(id: "r1") { __typename } }"#, r#"{"find":{"__typename":"Reader"}}"#, &["find"]);

    // A mutation that is not for somebody does not happen.
    let add = r#"mutation { addBook(title: "x") { title } }"#;
    denied(&service, ADA, add, &[("for a Admin", 12, r#"["addBook"]"#)], r#"{"addBook":null}"#, &["Admin?"]);
    allowed(&service, STAFF, add, r#"{"addBook":{"title":"x"}}"#, &["Admin?", "added x"]);
}

/// What is served is the text of the files, with all that they apply.
#[test]
fn the_schema_is_still_the_one_of_the_files() {
    assert_eq!(built(whole()).definition().to_string(), files_kit::printed(&LIBRARY));
}

/// Without a word about them, each directive is told of once, with its place and with how often it is there,
/// and all in one list with what else does not fit.
#[test]
fn directives_that_nothing_is_said_of() {
    let needed = "and the code has no rule for it: it needs one, or is to be `missing` or `ignored`";
    let go_field = format!("directive `@goField` is applied to field `Book.title`, {needed}, in book.graphqls at line 2, column 58");
    let has_role = format!("directive `@hasRole` is applied to field `Query.readers` and in 4 more places, {needed}, in reader.graphqls at line 1, column 39");
    let go_model = format!("directive `@goModel` is applied to type `Role` and in 1 more place, {needed}, in schema.graphqls at line 5, column 11");
    let owned = format!("directive `@owned` is applied to field `Reader.email`, {needed}, in reader.graphqls at line 2, column 37");
    let sorted = |mut errors: Vec<String>| {
        errors.sort();
        errors
    };
    assert_eq!(sorted(errors_in_order(library(|_, _| {}))), sorted(vec![go_field.clone(), has_role.clone(), go_model.clone(), owned.clone()]));
    assert_eq!(errors_in_order(library(|b, _| _ = b.directive("hasRole", self::has_role).ignored(["@goField", "@goModel"]))), [owned]);
}

/// Everything that is wrong comes in one list.
#[test]
fn everything_that_is_wrong_at_once() {
    let text = "directive @hasRole(role: Role!) on FIELD_DEFINITION | ENUM
directive @own on OBJECT | INTERFACE
directive @goTag on FIELD_DEFINITION
directive @logged on FIELD
enum Role { READER LIBRARIAN ADMIN }
enum Unused @hasRole(role: ADMIN) { A }
type Query { a: Int @goTag b: Role c: Node d: Cat }
interface Node @own { a: Int }
type Cat implements Node { a: Int }";
    #[derive(Object, Clone)]
    struct Cat {
        a: i32,
    }
    #[derive(Interface)]
    #[graphql(fields = ["a"])]
    enum Node {
        Cat(Cat),
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        a: i32,
        b: Role,
        d: Option<Cat>,
    }
    #[resolvers]
    impl Root {
        fn c(&self) -> Option<Node> {
            self.d.clone().map(Node::Cat)
        }
    }
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct Wrong {
        role: Role,
        also: i32,
    }
    let mut b = from(text);
    let root = b.register::<Root>();
    b.directive("hasRole", |_: Args<Wrong>| true).directive_on(root, "own", |_: &Root| true).directive("gone", staff).ignored(["nope", "own"]).missing(["@never", "Query.e"]);
    assert_eq!(
        errors_in_order(b),
        [
            "`Query.e` cannot be missing: `Query` has no field `e` in the schema",
            "directive `@gone` has a rule in the code, and is not in the schema",
            "argument `@hasRole(also:)` is in the code, and not in the schema",
            "`@never` cannot be missing: the schema does not define it",
            "`@nope` cannot be ignored: the schema does not define it",
            "`@own` cannot be ignored: the code has a rule for it",
            "directive `@hasRole` is applied to type `Unused`, which no rule can stand before: it can be ignored, and then does nothing anywhere, in schema.graphql at line 6, column 13",
            "directive `@own` is applied to type `Node`, and the code has a rule for it about other types, and none about `Cat`, in schema.graphql at line 8, column 16",
            "directive `@goTag` is applied to field `Query.a`, and the code has no rule for it: it needs one, or is to be `missing` or `ignored`, in schema.graphql at line 7, column 21",
            "directive `@logged` is for documents to apply, and nothing is done for one that does: it is to be `ignored`, in schema.graphql at line 4, column 12",
        ]
    );
}

// ---- What is missing, and what is ignored -----------------------------------------------------

/// Until a directive has its rule, what it stands before is closed for everybody, the staff too, on every
/// way, and nothing behind it runs.
#[test]
fn a_directive_whose_rule_is_missing() {
    let service = serve_library(library(|b, reader| {
        b.missing(["@hasRole"]).directive_on(reader, "owned", owned).ignored(["goField", "goModel"]);
    }));
    let no = "nothing enforces `@hasRole` yet";
    for viewer in [STAFF, ADA] {
        let id = viewer.id;
        let viewer = || Viewer { id, staff: id == 0 };
        denied(&service, viewer(), "{ books { title price } }", &[(no, 17, r#"["books",0,"price"]"#)], r#"{"books":[{"title":"Notes","price":null}]}"#, &[]);
        denied(&service, viewer(), "{ readers { id } }", &[(no, 3, r#"["readers"]"#)], r#"{"readers":null}"#, &[]);
        // A type, as itself, as one of a union, and below another.
        denied(&service, viewer(), "{ loans { __typename } }", &[(no, 3, r#"["loans"]"#)], r#"{"loans":null}"#, &[]);
        denied(&service, viewer(), r#"{ find(id: "l1") { __typename } }"#, &[(no, 3, r#"["find"]"#)], r#"{"find":null}"#, &["find"]);
        denied(&service, viewer(), r#"mutation { addBook(title: "x") { title } }"#, &[(no, 12, r#"["addBook"]"#)], r#"{"addBook":null}"#, &[]);
        // The rest is there.
        allowed(&service, viewer(), r#"{ reader(id: "3") { id } books { title } }"#, r#"{"reader":{"id":"3"},"books":[{"title":"Notes"}]}"#, &[]);
    }
}

/// On an interface it closes each object type, and on a field of one that field of each.
#[test]
fn a_missing_rule_of_an_interface() {
    #[derive(Object, Clone)]
    struct Cat {
        id: i32,
        name: String,
    }
    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Node {
        Cat(Cat),
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        cat: Option<Cat>,
    }
    #[resolvers]
    impl Root {
        fn node(&self) -> Option<Node> {
            self.cat.clone().map(Node::Cat)
        }
    }
    let run = |text: &str, document: &str| {
        let mut b = from(text);
        b.register::<Root>();
        b.missing(["@d"]);
        let service = service_of(b, Root { cat: Some(Cat { id: 1, name: "Tom".into() }) });
        let response = answered(&service, &context(STAFF).0, document);
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied && error.message == "nothing enforces `@d` yet"));
        String::from_utf8(response.data).unwrap()
    };
    let with = |interface: &str, field: &str| {
        format!(
            "directive @d on INTERFACE | FIELD_DEFINITION type Query {{ node: Node cat: Cat }} interface Node {interface} {{ id: Int {field} }} type Cat implements Node {{ id: Int name: String }}"
        )
    };
    assert_eq!(run(&with("@d", ""), "{ node { id } cat { name } }"), r#"{"node":null,"cat":null}"#);
    assert_eq!(run(&with("", "@d"), "{ node { id } cat { id name } }"), r#"{"node":{"id":null},"cat":{"id":null,"name":"Tom"}}"#);
}

/// What is ignored does nothing, also where it looks as if it should.
#[test]
fn a_directive_that_is_ignored() {
    let service = serve_library(library(|b, _| _ = b.ignored(["hasRole", "@owned", "goField", "goModel"])));
    allowed(
        &service,
        BO,
        "{ books { price } readers { email } loans { fine } }",
        r#"{"books":[{"price":5}],"readers":[{"email":"1@a"},{"email":"2@a"}],"loans":[{"fine":3}]}"#,
        &["readers", "loans"],
    );
}

/// Names come from anywhere, with their `@` or without, in one call or several.
#[test]
fn names_of_what_is_ignored() {
    let built = |say: fn(&mut SchemaBuilder)| {
        let mut b = from("directive @a on OBJECT directive @b on OBJECT type Query @a @b { ok: Boolean }");
        say(&mut b);
        let query = b.object::<()>("Query");
        b.field(query, "ok", BOOLEAN, |_: &()| true);
        b.build().map(|schema| schema.rules().to_string()).map_err(|error| error.to_string().lines().count())
    };
    let open = Ok("Query.ok: open\n".to_owned());
    assert_eq!(built(|b| _ = b.ignored(["a", "b"])), open);
    assert_eq!(built(|b| _ = b.ignored(vec!["@a".to_owned()]).ignored(Some("b"))), open);
    assert_eq!(built(|b| _ = b.ignored(["a", "@a", "b"])), open);
    assert_eq!(built(|b| _ = b.ignored(["a"]).missing(["@b"])), Ok("Query: @b\nQuery.ok: @b\n".to_owned()));
    assert_eq!(built(|b| _ = b.ignored(["a"])), Err(1));
    assert_eq!(built(|b| _ = b.ignored(["a", "b"]).missing(["@b"])), Err(1));
}

// ---- Interfaces -----------------------------------------------------------------------------

/// A directive on an interface holds for each of its object types, however one is reached, and one that is
/// written on both is asked once.
#[test]
fn directives_of_an_interface() {
    #[derive(Object, Clone)]
    struct Cat {
        id: i32,
        name: String,
    }
    #[derive(Object, Clone)]
    struct Dog {
        id: i32,
        name: String,
    }
    #[derive(Interface)]
    #[graphql(fields = ["id", "name"])]
    enum Pet {
        Cat(Cat),
        Dog(Dog),
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        cat: Option<Cat>,
        dog: Option<Dog>,
    }
    #[resolvers]
    impl Root {
        fn pets(&self) -> Vec<Option<Pet>> {
            vec![self.cat.clone().map(Pet::Cat), self.dog.clone().map(Pet::Dog)]
        }
    }
    let service = |interface: &str, of_interface: &str, cat: &str, of_cat: &str| {
        let mut b = from(&format!(
            "directive @hasRole(role: Role!) repeatable on FIELD_DEFINITION | OBJECT | INTERFACE enum Role {{ READER LIBRARIAN ADMIN }}
            type Query {{ pets: [Pet] cat: Cat dog: Dog }} interface Pet {interface} {{ id: Int! name: String {of_interface} }}
            type Cat implements Pet {cat} {{ id: Int! name: String {of_cat} }} type Dog implements Pet {{ id: Int! name: String }}"
        ));
        b.register::<Root>();
        b.directive("hasRole", has_role);
        service_of(b, Root { cat: Some(Cat { id: 1, name: "Tom".into() }), dog: Some(Dog { id: 2, name: "Rex".into() }) })
    };
    let (librarian, no) = ("@hasRole(role: LIBRARIAN)", "for a Librarian");

    let of_type = service(librarian, "", "", "");
    denied(&of_type, BO, "{ cat { id } dog { id } }", &[(no, 3, r#"["cat"]"#), (no, 14, r#"["dog"]"#)], r#"{"cat":null,"dog":null}"#, &["Librarian?", "Librarian?"]);
    denied(&of_type, BO, "{ pets { id } }", &[(no, 3, r#"["pets"]"#)], r#"{"pets":null}"#, &["Librarian?"]);
    allowed(&of_type, ADA, "{ pets { id } }", r#"{"pets":[{"id":1},{"id":2}]}"#, &["Librarian?", "Librarian?", "Librarian?"]);

    let of_field = service("", librarian, "", "");
    denied(
        &of_field,
        BO,
        "{ cat { id name } dog { name } }",
        &[(no, 12, r#"["cat","name"]"#), (no, 25, r#"["dog","name"]"#)],
        r#"{"cat":{"id":1,"name":null},"dog":{"name":null}}"#,
        &["Librarian?", "Librarian?"],
    );
    denied(
        &of_field,
        BO,
        "{ pets { name } }",
        &[(no, 10, r#"["pets",0,"name"]"#), (no, 10, r#"["pets",1,"name"]"#)],
        r#"{"pets":[{"name":null},{"name":null}]}"#,
        &["Librarian?", "Librarian?"],
    );

    // Written on both it is one rule: before the field that returns the cat, and about the cat.
    let of_both = service(librarian, librarian, librarian, librarian);
    allowed(&of_both, ADA, "{ cat { id } }", r#"{"cat":{"id":1}}"#, &["Librarian?", "Librarian?"]);
    allowed(&of_both, ADA, "{ cat { name } }", r#"{"cat":{"name":"Tom"}}"#, &["Librarian?", "Librarian?", "Librarian?"]);
    // With other arguments it is another, and both have to say yes, in the order in which they come.
    let of_each = service(librarian, librarian, "@hasRole(role: ADMIN)", "@hasRole(role: READER) @hasRole(role: LIBRARIAN) @hasRole(role: READER)");
    denied(&of_each, ADA, "{ cat { id } dog { id } }", &[("for a Admin", 3, r#"["cat"]"#)], r#"{"cat":null,"dog":{"id":2}}"#, &["Librarian?", "Admin?", "Librarian?", "Librarian?"]);
    let schema = {
        let mut b = Schema::builder();
        b.files([("a", of_each.schema().to_string())]);
        b.register::<Root>();
        b.directive("hasRole", has_role);
        built(b)
    };
    assert_eq!(
        schema.rules().to_string(),
        "Query.pets: open
Query.cat: open
Query.dog: open
Cat: @hasRole(role: LIBRARIAN), @hasRole(role: ADMIN)
Cat.id: @hasRole(role: LIBRARIAN), @hasRole(role: ADMIN)
Cat.name: @hasRole(role: LIBRARIAN), @hasRole(role: ADMIN), @hasRole(role: LIBRARIAN), @hasRole(role: READER)
Dog: @hasRole(role: LIBRARIAN)
Dog.id: @hasRole(role: LIBRARIAN)
Dog.name: @hasRole(role: LIBRARIAN), @hasRole(role: LIBRARIAN)
"
    );
}

/// One that asks about the object has a rule for each type that the interface stands for, and each is asked
/// about its own.
#[test]
fn a_directive_about_the_object_of_an_interface() {
    #[derive(Object, Clone)]
    struct Cat {
        id: i32,
    }
    #[derive(Object, Clone)]
    struct Dog {
        id: i32,
    }
    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Pet {
        Cat(Cat),
        Dog(Dog),
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        cats: Vec<Option<Cat>>,
    }
    #[resolvers]
    impl Root {
        fn pets(&self) -> Vec<Option<Pet>> {
            vec![Some(Pet::Dog(Dog { id: 1 })), Some(Pet::Dog(Dog { id: 2 })), Some(Pet::Cat(Cat { id: 1 })), Some(Pet::Cat(Cat { id: 2 }))]
        }
    }
    let text = "directive @own(by: Int! = 0) on INTERFACE type Query { pets: [Pet] cats: [Cat] } interface Pet @own { id: Int } type Cat implements Pet { id: Int } type Dog implements Pet { id: Int }";
    #[derive(Arguments)]
    struct By {
        by: i32,
    }
    let build = |dogs: bool| {
        let mut b = from(text);
        b.register::<Root>();
        let (cat, dog) = (b.register::<Cat>(), b.register::<Dog>());
        b.directive_on(cat, "own", |cat: &Cat, Args(by): Args<By>, viewer: &Viewer| cat.id + by.by == viewer.id);
        if dogs {
            b.directive_on(dog, "@own", |_: &Dog, viewer: &Viewer, _: Args<By>| if viewer.staff { Ok(()) } else { Err("no dogs") });
        }
        b
    };
    let service = service_of(build(true), Root { cats: vec![Some(Cat { id: 1 }), Some(Cat { id: 2 })] });
    denied(
        &service,
        ADA,
        "{ pets { id } cats { id } }",
        &[("no dogs", 3, r#"["pets",0]"#), ("no dogs", 3, r#"["pets",1]"#), ("not allowed", 3, r#"["pets",3]"#), ("not allowed", 15, r#"["cats",1]"#)],
        r#"{"pets":[null,null,{"id":1},null],"cats":[{"id":1},null]}"#,
        &[],
    );
    assert_eq!(
        errors_in_order(build(false)),
        ["directive `@own` is applied to type `Pet`, and the code has a rule for it about other types, and none about `Dog`, in schema.graphql at line 1, column 96"]
    );
}

/// One directive with the same arguments on every type that a field can return is asked before the field, and
/// nothing is looked up. If one of them has none, or has it with other arguments, that one may be read, so
/// that the field is resolved and the others are kept back. What is missing does not count: there is none.
#[test]
fn a_directive_on_every_member_of_a_union() {
    #[derive(Object, Clone)]
    struct Cat {
        id: i32,
    }
    #[derive(Object, Clone)]
    struct Dog {
        id: i32,
    }
    #[derive(Union, Clone)]
    enum Pet {
        Cat(Cat),
        Dog(Dog),
    }
    struct PetById(Ran);
    impl Loader for PetById {
        type Key = i32;
        type Value = Pet;
        async fn load(&self, ids: &[i32]) -> Vec<Loaded<Pet>> {
            self.0.add(format!("load {ids:?}"));
            ids.iter().map(|id| Loaded::Found(if id % 2 == 0 { Pet::Dog(Dog { id: *id }) } else { Pet::Cat(Cat { id: *id }) })).collect()
        }
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root;
    #[resolvers]
    impl Root {
        fn pet(&self, id: i32, pets: Lookup<PetById>) -> Load<PetById> {
            pets.load(id)
        }
        fn pets(&self, ran: &Ran) -> Vec<Option<Pet>> {
            ran.add("pets");
            vec![Some(Pet::Cat(Cat { id: 1 })), Some(Pet::Dog(Dog { id: 2 }))]
        }
    }
    #[derive(Object)]
    #[graphql(name = "Subscription")]
    struct Events;
    #[resolvers]
    impl Events {
        fn came(&self, ran: &Ran) -> EventStream<Option<Pet>> {
            ran.add("opened");
            EventStream::of([Some(Pet::Dog(Dog { id: 2 })), Some(Pet::Cat(Cat { id: 1 }))])
        }
    }
    let service = |cat: &str, dog: &str, fox: &str| {
        let mut b = from(&format!(
            "directive @hasRole(role: Role!, n: Int) on OBJECT enum Role {{ READER LIBRARIAN ADMIN }} type Query {{ pet(id: Int!): Pet pets: [Pet] }} type Subscription {{ came: Pet }}
            union Pet = Cat | Dog {fox} type Cat {cat} {{ id: Int }} type Dog {dog} {{ id: Int }}"
        ));
        b.register::<Root>();
        b.register::<Events>();
        #[derive(Arguments)]
        #[allow(dead_code)]
        struct Asked {
            role: Role,
            n: Option<i32>,
        }
        b.directive("hasRole", |Args(asked): Args<Asked>, viewer: &Viewer| if role_of(viewer) >= asked.role { Ok(()) } else { Err(format!("for a {:?}", asked.role)) });
        if fox.contains("Fox") {
            b.missing(["Fox"]);
        }
        serve(built(b).serve().query(Root).subscription(Events))
    };
    let ask = |service: &Service, viewer: Viewer, document: &str| {
        let (context, ran) = context(viewer);
        let response = answered(service, &context.with(PetById(ran.clone())), document);
        let errors: Vec<String> = response.errors.iter().map(|error| format!("{}: {}", error.path_json(), error.message)).collect();
        (String::from_utf8(response.data).unwrap(), errors.join(", "), ran.take().join(", "))
    };
    let said = |data: &str, errors: &str, ran: &str| (data.to_owned(), errors.to_owned(), ran.to_owned());
    let (librarian, pet, pets) = ("@hasRole(role: LIBRARIAN)", "{ pet(id: 1) { __typename } }", "{ pets { __typename } }");
    let opened = |service: &Service| {
        let (context, ran) = context(BO);
        let replies = block_on(service.subscribe("subscription { came { __typename } }", None, None, Request::new(&context)));
        (replies.map(|mut replies| std::iter::from_fn(|| block_on(replies.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect::<Vec<_>>()).map_err(drop), ran.take())
    };

    for (fox, types) in [("", ""), ("| Fox", "type Fox { id: Int }")] {
        let every = service(librarian, librarian, &format!("{fox} {types}"));
        assert_eq!(ask(&every, BO, pet), said(r#"{"pet":null}"#, r#"["pet"]: for a Librarian"#, ""));
        assert_eq!(ask(&every, BO, pets), said(r#"{"pets":null}"#, r#"["pets"]: for a Librarian"#, ""));
        assert_eq!(ask(&every, ADA, pet), said(r#"{"pet":{"__typename":"Cat"}}"#, "", "load [1]"));
        assert_eq!(opened(&every), (Err(()), vec![]));
    }
    // One of them lacks it.
    for (cat, dog) in [(librarian, ""), (librarian, "@hasRole(role: READER)")] {
        let one = service(cat, dog, "");
        assert_eq!(ask(&one, BO, pet), said(r#"{"pet":null}"#, r#"["pet"]: for a Librarian"#, "load [1]"));
        assert_eq!(ask(&one, BO, pets), said(r#"{"pets":[null,{"__typename":"Dog"}]}"#, r#"["pets",0]: for a Librarian"#, "pets"));
        let (replies, ran) = opened(&one);
        assert_eq!((replies.unwrap()[0].as_str(), ran), (r#"{"data":{"came":{"__typename":"Dog"}}}"#, vec!["opened".to_owned()]));
    }
    let other = service("", librarian, "");
    assert_eq!(ask(&other, BO, pets), said(r#"{"pets":[{"__typename":"Cat"},null]}"#, r#"["pets",1]: for a Librarian"#, "pets"));
    // Two that say the same in other words are two rules: nothing is let through for that.
    let in_words = service("@hasRole(role: LIBRARIAN, n: 1)", "@hasRole(n: 1, role: LIBRARIAN)", "");
    assert_eq!(ask(&in_words, BO, pets), said(r#"{"pets":[null,null]}"#, r#"["pets",0]: for a Librarian, ["pets",1]: for a Librarian"#, "pets"));
}

// ---- What Rust types apply --------------------------------------------------------------------

/// Where there are files, what they apply is what holds. A directive with a rule that only a Rust type applies
/// would stand before nothing, and is an error with the place of what it is on.
#[test]
fn directives_that_only_rust_types_apply() {
    #[derive(Object, Clone)]
    #[graphql(directives = of_role(Role::Admin))]
    struct Cat {
        id: i32,
    }
    #[derive(Interface)]
    #[graphql(directives = [of_role(Role::Librarian), Directive::new("remark")], fields = ["id"])]
    enum Node {
        Cat(Cat),
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        #[graphql(directives = [Directive::new("remark"), of_role(Role::Admin), Directive::new("nowhere")])]
        secret: Option<i32>,
        #[graphql(skip)]
        cat: Cat,
    }
    #[resolvers]
    impl Root {
        #[graphql(directives = of_role(Role::Reader))]
        fn node(&self) -> Option<Node> {
            Some(Node::Cat(self.cat.clone()))
        }
    }
    let build = |cat: &str, node: &str, secret: &str, of_node: &str, missing: bool| {
        let mut b = from(&format!(
            "directive @hasRole(role: Role! = READER) on OBJECT | INTERFACE | FIELD_DEFINITION directive @remark on FIELD_DEFINITION enum Role {{ READER LIBRARIAN ADMIN }}
type Query {{ secret: Int {secret}
  node: Node {of_node} }}
interface Node {node} {{ id: Int }}
type Cat implements Node {cat} {{ id: Int }}"
        ));
        b.register::<Root>();
        b.ignored(["remark"]);
        if missing {
            b.missing(["@hasRole"])
        } else {
            b.directive("hasRole", has_role)
        };
        b
    };
    let (admin, librarian) = ("@hasRole(role: ADMIN)", "@hasRole(role: LIBRARIAN)");
    for missing in [false, true] {
        assert_eq!(
            errors_in_order(build("", "", "", "", missing)),
            [
                "field `Query.secret` has `@hasRole(role: ADMIN)` in the code, and not in the schema, in schema.graphql at line 2, column 14",
                "field `Query.node` has `@hasRole(role: READER)` in the code, and not in the schema, in schema.graphql at line 3, column 3",
                "type `Node` has `@hasRole(role: LIBRARIAN)` in the code, and not in the schema, in schema.graphql at line 4, column 11",
                "type `Cat` has `@hasRole(role: ADMIN)` in the code, and not in the schema, in schema.graphql at line 5, column 6",
            ]
        );
        // The same in the files, where the default need not be said.
        built(build(admin, librarian, admin, "@hasRole", missing));
        assert_eq!(
            errors_in_order(build(librarian, librarian, admin, "@hasRole", missing)),
            ["type `Cat` has `@hasRole(role: ADMIN)` in the code, and not in the schema, in schema.graphql at line 5, column 6"]
        );
    }
    let mut b = from(
        "directive @hasRole(role: Role!) on OBJECT enum Role { READER LIBRARIAN ADMIN } type Query { secret: Int node: Node } interface Node { id: Int } type Cat implements Node { id: Int }",
    );
    b.register::<Root>();
    assert_eq!(built(b).rules().open().count(), 3, "nobody has said that it is a rule");
}

/// A rule in code is no directive, and need not be in the files. It holds there as anywhere: on a type, on an
/// interface, and on a field of either.
#[test]
fn rules_of_code_behind_files() {
    let build = |of_interface: &str, say: fn(&mut SchemaBuilder, Type<Member>, Type<Object<i32>>)| {
        let mut b = from(&format!("type Query {{ cat: Cat }} interface Node {{ id: Int {of_interface} }} type Cat implements Node {{ id: Int secret: Int }}"));
        let (query, node, cat) = (b.object::<()>("Query"), b.interface("Node"), b.object::<i32>("Cat"));
        b.implement(cat, node).field(query, "cat", cat, |_: &()| Some(1));
        b.field(cat, "id", INT, |_: &i32| 1);
        say(&mut b, node, cat);
        b
    };
    let rules = |b: SchemaBuilder| b.build().map(|schema| schema.rules().iter().filter(|(_, rules)| !rules.is_empty()).map(|(what, _)| what.to_owned()).collect::<Vec<_>>().join(" "));
    assert_eq!(rules(build("", |b, _, cat| _ = b.field(cat, "secret", INT, |_: &i32| 1).rule(staff))).unwrap(), "Cat.secret");
    assert_eq!(rules(build("", |b, _, cat| _ = b.rule(cat, staff).field(cat, "secret", INT, |_: &i32| 1))).unwrap(), "Cat Cat.id Cat.secret");
    assert_eq!(rules(build("", |b, node, cat| _ = b.rule(node, staff).field(cat, "secret", INT, |_: &i32| 1))).unwrap(), "Cat Cat.id Cat.secret");
    let of_field = |b: &mut SchemaBuilder, node, cat| {
        b.field(cat, "secret", INT, |_: &i32| 1);
        b.declare(node, "secret", INT).rule(staff);
    };
    assert_eq!(rules(build("secret: Int", of_field)).unwrap(), "Cat.secret");
}

/// The fields that code gives an interface need not be those of the files. A rule of one that the files do not
/// have would stand before nothing, and that is told.
#[test]
fn a_rule_of_a_field_that_the_interface_has_not() {
    let mut b = from("type Query { cat: Cat } interface Node { id: Int } type Cat implements Node { id: Int secret: Int }");
    let (query, node, cat) = (b.object::<()>("Query"), b.interface("Node"), b.object::<i32>("Cat"));
    b.implement(cat, node).field(query, "cat", cat, |_: &()| Some(1));
    b.field(cat, "id", INT, |_: &i32| 1);
    b.field(cat, "secret", INT, |_: &i32| 1);
    b.declare(node, "secret", INT).rule(staff);
    assert!(b.build().is_err());
}

// ---- Without files ----------------------------------------------------------------------------

fn of_role(role: Role) -> Directive {
    Directive::new("hasRole").argument("role", role)
}

/// What a derive applies, and `directive` says what it means: the schema has its definition from there, with
/// the arguments of the rule.
#[test]
fn a_directive_of_rust_types() {
    #[derive(Object, Clone)]
    #[graphql(directives = of_role(Role::Librarian))]
    struct Loan {
        #[graphql(directives = [of_role(Role::Admin)])]
        fine: Option<i32>,
        id: i32,
    }
    #[derive(Object)]
    struct Query {
        loan: Option<Loan>,
    }
    #[resolvers]
    impl Query {
        #[graphql(directives = of_role(Role::Admin))]
        fn all(&self, ran: &Ran) -> Option<Vec<Loan>> {
            ran.add("all");
            self.loan.clone().map(|loan| vec![loan])
        }
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    b.directive("hasRole", has_role);
    let schema = built(b);
    assert_eq!(
        schema.definition().to_string(),
        "directive @hasRole(role: Role!) on OBJECT | FIELD_DEFINITION | INTERFACE

type Query {
  loan: Loan
  all: [Loan!] @hasRole(role: ADMIN)
}

type Loan @hasRole(role: LIBRARIAN) {
  fine: Int @hasRole(role: ADMIN)
  id: Int!
}

enum Role {
  READER
  LIBRARIAN
  ADMIN
}"
    );
    let service = serve(schema.serve().query(Query { loan: Some(Loan { fine: Some(3), id: 1 }) }));
    denied(&service, BO, "{ loan { id } }", &[("for a Librarian", 3, r#"["loan"]"#)], r#"{"loan":null}"#, &["Librarian?"]);
    denied(
        &service,
        ADA,
        "{ loan { id fine } all { id } }",
        &[("for a Admin", 13, r#"["loan","fine"]"#), ("for a Admin", 20, r#"["all"]"#)],
        r#"{"loan":{"id":1,"fine":null},"all":null}"#,
        &["Librarian?", "Librarian?", "Admin?", "Admin?"],
    );
    allowed(&service, STAFF, "{ all { fine } }", r#"{"all":[{"fine":3}]}"#, &["Admin?", "Librarian?", "all", "Librarian?", "Admin?"]);
}

/// The arguments of the rule are those of the directive, with what is said of them, and one that is not given
/// where it is applied has its default.
#[test]
fn the_arguments_of_a_directive_of_rust_types() {
    /// How much somebody may see.
    #[derive(Arguments)]
    struct Limit {
        /// At most this number.
        #[graphql(default = 1, name = "atMost")]
        most: i32,
        except: Option<Vec<i32>>,
        #[graphql(skip)]
        seen: bool,
    }
    fn limit(Args(limit): Args<Limit>, viewer: &Viewer) -> bool {
        !limit.seen && viewer.id <= limit.most && !limit.except.iter().flatten().any(|id| *id == viewer.id)
    }
    #[derive(Object)]
    struct Query {
        #[graphql(directives = Directive::new("limit"))]
        default: Option<i32>,
        #[graphql(directives = Directive::new("limit").argument("atMost", 5).argument("except", vec![3]))]
        given: Option<i32>,
        #[graphql(directives = Directive::new("limit").argument("except", Value::Null))]
        null: Option<i32>,
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    // The name may come with its `@`, and a directive may be given before or after what it is applied to.
    b.directive("@limit", limit);
    let schema = built(b);
    let text = schema.definition().to_string();
    assert!(text.starts_with("directive @limit(\n  \"\"\"At most this number.\"\"\"\n  atMost: Int! = 1\n  except: [Int!]\n) on OBJECT | FIELD_DEFINITION | INTERFACE\n"), "{text}");
    assert!(text.contains("given: Int @limit(atMost: 5, except: [3])\n") && text.contains("null: Int @limit(except: null)\n"), "{text}");
    let service = serve(schema.serve().query(Query { default: Some(1), given: Some(1), null: Some(1) }));
    let sees = |id: i32| String::from_utf8(answered(&service, &context(Viewer { id, staff: false }).0, "{ default given null }").data).unwrap();
    assert_eq!(sees(1), r#"{"default":1,"given":1,"null":1}"#);
    assert_eq!(sees(2), r#"{"default":null,"given":1,"null":null}"#);
    assert_eq!(sees(3), r#"{"default":null,"given":null,"null":null}"#);
    assert_eq!(sees(6), r#"{"default":null,"given":null,"null":null}"#);
}

/// A rule about the object is given for a type, also where the schema is made of Rust types.
#[test]
fn a_directive_about_the_object_without_files() {
    fn own() -> Directive {
        Directive::new("own")
    }
    #[derive(Object)]
    struct Reader {
        id: i32,
        #[graphql(directives = own())]
        email: Option<String>,
    }
    #[derive(Object)]
    struct Query {
        readers: Vec<Reader>,
    }
    let build = |say: fn(&mut SchemaBuilder)| {
        let mut b = Schema::builder();
        say(&mut b);
        b.register::<Query>();
        b
    };
    let service = service_of(
        build(|b| {
            let reader = b.register::<Reader>();
            b.directive_on(reader, "own", |reader: &Reader, viewer: &Viewer| reader.id == viewer.id);
        }),
        Query { readers: [1, 2].map(|id| Reader { id, email: Some(format!("{id}@a")) }).into() },
    );
    denied(&service, ADA, "{ readers { email } }", &[("not allowed", 13, r#"["readers",1,"email"]"#)], r#"{"readers":[{"email":"1@a"},{"email":null}]}"#, &[]);
    assert_eq!(
        schema_errors(build(|b| {
            let query = b.register::<Query>();
            b.directive_on(query, "own", |_: &Query| true);
        })),
        ["directive `@own` is applied to field `Reader.email`, and the code has a rule for it about other types, and none about `Reader`"]
    );
    // Nobody has said anything of it, and nobody defines it.
    assert_eq!(schema_errors(build(|_| {})), ["directive `@own` is applied to field `Reader.email`, and is not defined"]);
}

/// What a schema of Rust types applies and defines through `data` is a remark, and does nothing. It can be
/// one or the other, and not both.
#[test]
fn a_directive_that_is_a_remark() {
    #[derive(Object)]
    struct Query {
        #[graphql(directives = Directive::new("owner"))]
        a: i32,
    }
    let build = |rule: bool| {
        let mut b = Schema::builder();
        b.register::<Query>();
        b.data().directive("owner").location(data::DirectiveLocation::FieldDefinition);
        if rule {
            b.directive("owner", staff);
        }
        b
    };
    let schema = built(build(false));
    assert_eq!(schema.rules().to_string(), "Query.a: open\n");
    allowed(&serve(schema.serve().query(Query { a: 1 })), BO, "{ a }", r#"{"a":1}"#, &[]);
    assert_eq!(schema_errors(build(true)), ["directive `@owner` is defined twice"]);
}

/// Without files there is nothing that could be ignored or missing.
#[test]
fn ignored_and_missing_without_files() {
    let build = |say: fn(&mut SchemaBuilder)| {
        let mut b = Schema::builder();
        let query = b.object::<()>("Query");
        b.field(query, "a", INT, |_: &()| 1);
        say(&mut b);
        schema_errors(b)
    };
    let said = |name: &str, what: &str| format!("`{name}` is said to be {what}, and there are no files that have it");
    let (field, tag, role) = (said("goField", "ignored"), said("goTag", "ignored"), said("@hasRole", "missing"));
    assert_eq!(build(|b| _ = b.ignored(["goField"])), [&*field]);
    assert_eq!(build(|b| _ = b.missing(["@hasRole"])), [&*role]);
    assert_eq!(build(|b| _ = b.missing(["@hasRole"]).ignored(["goField", "goTag"])), [role, field, tag]);
}

// ---- Rules that do not go together --------------------------------------------------------------

/// What is said of a schema that has these two types.
type Say = fn(&mut SchemaBuilder, Type<Object<Reader>>, Type<Object<Loan>>);

/// A directive has one rule for every type, or one for each.
#[test]
fn two_rules_for_one_directive() {
    let build = |say: Say| {
        let mut b = from("directive @d on OBJECT type Query { reader: Reader } type Reader @d { id: ID! } type Loan @d { id: ID! }");
        b.missing(["Query.reader", "Reader.id", "Loan.id"]);
        let (reader, loan) = (b.object::<Reader>("Reader"), b.object::<Loan>("Loan"));
        b.object::<()>("Query");
        say(&mut b, reader, loan);
        b.build().map(drop).map_err(|error| error.to_string())
    };
    let twice = |what: &str| Err(format!("directive `@d` is given a rule for {what}, and has one already: it has one for every type, or one for each"));
    assert_eq!(build(|b, _, _| _ = b.directive("d", staff)), Ok(()));
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", |_: &Reader| true).directive_on(loan, "d", |_: &Loan| true)), Ok(()));
    // One about the request may be given for a type too.
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", staff).directive_on(loan, "d", |_: &Loan| true)), Ok(()));
    assert_eq!(build(|b, _, _| _ = b.directive("d", staff).directive("@d", staff)), twice("every type"));
    assert_eq!(build(|b, reader, _| _ = b.directive("d", staff).directive_on(reader, "d", |_: &Reader| true)), twice("`Reader`"));
    // The first stands, and is held to where the directive is applied.
    let first = |found: Result<(), String>| found.map_err(|errors| errors.lines().next().unwrap().to_owned());
    assert_eq!(first(build(|b, reader, _| _ = b.directive_on(reader, "d", |_: &Reader| true).directive("d", staff))), twice("every type"));
    assert_eq!(first(build(|b, _, loan| _ = b.directive_on(loan, "d", |_: &Loan| true).directive_on(loan, "d", |_: &Loan| true))), twice("`Loan`"));
}

/// The rules of one directive take its arguments, each all of them, and each once.
#[test]
fn rules_that_take_other_arguments() {
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct One {
        n: i32,
    }
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct OneWithADefault {
        #[graphql(default = 1)]
        n: i32,
    }
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct OneThatMayBeNull {
        n: Option<i32>,
    }
    let build = |say: Say| {
        let mut b = Schema::builder();
        let (query, reader, loan) = (b.object::<()>("Query"), b.object::<Reader>("Reader"), b.object::<Loan>("Loan"));
        b.field(query, "a", INT, |_: &()| 1);
        b.field(reader, "a", INT, |_: &Reader| 1);
        b.field(loan, "a", INT, |_: &Loan| 1);
        say(&mut b, reader, loan);
        b.build().map(drop).map_err(|error| error.to_string())
    };
    let other = Err("the rules of directive `@d` take different arguments".to_owned());
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", |_: &Reader, _: Args<One>| true).directive_on(loan, "d", |_: &Loan, _: Args<One>, _: &Viewer| true)), Ok(()));
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", |_: &Reader, _: Args<One>| true).directive_on(loan, "d", |_: &Loan| true)), other);
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", |_: &Reader, _: Args<One>| true).directive_on(loan, "d", |_: &Loan, _: Args<OneWithADefault>| true)), other);
    assert_eq!(build(|b, reader, loan| _ = b.directive_on(reader, "d", |_: &Reader, _: Args<One>| true).directive_on(loan, "d", |_: &Loan, _: Args<OneThatMayBeNull>| true)), other);

    fn twice(_: Args<One>, _: &Viewer, _: Args<One>) -> bool {
        true
    }
    let name = std::any::type_name_of_val(&twice);
    fn twice_of(b: &mut SchemaBuilder) {
        b.directive("d", |_: Args<One>, _: Args<One>| true);
    }
    let found = build(|b, _, _| _ = b.directive("d", |a: Args<One>, viewer: &Viewer, c: Args<One>| twice(a, viewer, c))).unwrap_err();
    assert!(found.starts_with("rule `") && found.ends_with("` of `@d` takes the arguments of its directive more than once"), "{found}");
    assert!(build(|b, _, _| twice_of(b)).is_err() && name.ends_with("twice"));
}

/// The type of the arguments may refuse what the schema lets through. What it says is told when the schema is
/// built, with each place that the directive is applied in with such a value.
#[test]
fn an_argument_that_its_type_refuses() {
    /// A number that is never negative, and one that says itself what is wrong.
    struct AtMost;
    impl Arguments for AtMost {
        fn declare(_: &mut SchemaBuilder, arguments: &mut ArgumentList) {
            arguments.argument("most", INT.non_null());
        }
        fn read(arguments: &ArgumentSet) -> Result<AtMost, String> {
            match arguments.get("most").and_then(Value::as_i32) {
                Some(0..=255) => Ok(AtMost),
                most => Err(format!("{most:?} is too much")),
            }
        }
    }
    #[derive(Arguments)]
    #[allow(dead_code)]
    struct Unsigned {
        most: u32,
    }
    fn at_most(_: Args<AtMost>) -> bool {
        true
    }
    fn unsigned(_: Args<Unsigned>) -> bool {
        true
    }
    #[derive(Object, Clone)]
    struct Loan {
        id: i32,
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        loan: Option<Loan>,
        b: i32,
    }
    let build = |text: &str| {
        let mut b = from(&format!("directive @atMost(most: Int! = 1) on FIELD_DEFINITION | OBJECT directive @over(most: Int!) on FIELD_DEFINITION {text}"));
        b.register::<Root>();
        b.directive("atMost", at_most).directive("over", unsigned);
        b
    };
    built(build("type Query { loan: Loan @atMost b: Int @atMost(most: 255) } type Loan @atMost(most: 0) { id: Int @over(most: 0) }"));
    let errors = code_errors(build("type Query { loan: Loan @atMost(most: 256) b: Int @atMost(most: 2) } type Loan @atMost(most: -1) { id: Int @over(most: -1) }"));
    assert_eq!(
        errors,
        [
            "`@atMost(most: -1)` on `Loan`: Some(-1) is too much",
            "`@atMost(most: 256)` on `Query.loan`: Some(256) is too much",
            "`@over(most: -1)` on `Loan.id`: argument `most`: it is not an integer of 32 bits that is not negative"
        ]
    );
}

/// The arguments come as those of a field do: by their names, as the schema makes them of what is written, with
/// the defaults of the files.
#[test]
fn arguments_of_every_kind() {
    #[derive(InputObject, Clone, Debug)]
    #[allow(dead_code)]
    struct By {
        most: i32,
        names: Option<Vec<String>>,
    }
    #[derive(Arguments, Debug)]
    #[allow(dead_code)]
    struct Everything {
        by: Option<By>,
        roles: Vec<Role>,
        id: Id,
        ratio: f64,
        left: Maybe<i32>,
    }
    fn everything(Args(given): Args<Everything>) -> Result<(), String> {
        Err(format!("{given:?}"))
    }
    #[derive(Object)]
    #[graphql(name = "Query")]
    struct Root {
        a: i32,
        b: i32,
        c: i32,
    }
    let mut b = from(
        "directive @d(by: By = { names: \"x\" }, roles: [Role!]!, id: ID! = 7, ratio: Float! = 2, left: Int) on FIELD_DEFINITION
        input By { most: Int! = 9 names: [String!] } enum Role { READER LIBRARIAN ADMIN }
        type Query { a: Int @d(roles: ADMIN) b: Int @d(roles: [READER, ADMIN], by: { most: 1 }, id: \"i\", ratio: 1.5, left: 3) c: Int @d(roles: [], by: null, left: null) }",
    );
    b.register::<Root>();
    b.directive("d", everything);
    let response = answered(&service_of(b, Root { a: 1, b: 1, c: 1 }), &context(ADA).0, "{ a b c }");
    assert_eq!(
        response.errors.iter().map(|error| error.message.as_str()).collect::<Vec<_>>(),
        [
            r#"Everything { by: Some(By { most: 9, names: Some(["x"]) }), roles: [Admin], id: Id("7"), ratio: 2.0, left: Omitted }"#,
            r#"Everything { by: Some(By { most: 1, names: None }), roles: [Reader, Admin], id: Id("i"), ratio: 1.5, left: Given(3) }"#,
            r#"Everything { by: None, roles: [], id: Id("7"), ratio: 2.0, left: Null }"#,
        ]
    );
}

// ---- Who may read what ------------------------------------------------------------------------

/// Each type that rules stand before and each field, with what is asked, in the order in which it is: what
/// the files apply, and then what code gives.
#[test]
fn the_list_of_rules() {
    let mut b = whole();
    let loan = b.register::<Loan>();
    b.rule(loan, staff);
    let schema = built(b);
    let staff = std::any::type_name_of_val(&staff);
    let rules = schema.rules();
    assert_eq!(
        rules.to_string(),
        format!(
            "Query.books: open
Query.readers: @hasRole(role: READER)
Query.reader: open
Query.loans: open
Query.find: open
Mutation.addBook: @hasRole(role: ADMIN)
Book.title: open
Book.price: @hasRole(role: LIBRARIAN)
Reader.id: open
Reader.email: @owned
Reader.loans: open
Loan: @hasRole(role: LIBRARIAN), {staff}
Loan.id: @hasRole(role: LIBRARIAN), {staff}
Loan.by: @hasRole(role: LIBRARIAN), {staff}
Loan.fine: @hasRole(role: LIBRARIAN), {staff}, @hasRole(role: ADMIN)
"
        )
    );
    // The same to go through: a type only if it has rules, and a field always.
    let entries: Vec<(&str, Vec<&str>)> = rules.iter().map(|(coordinate, rules)| (coordinate, rules.iter().map(|rule| &**rule).collect())).collect();
    assert_eq!((entries.len(), &entries[0], &entries[1]), (15, &("Query.books", vec![]), &("Query.readers", vec!["@hasRole(role: READER)"])));
    assert_eq!(entries[14], ("Loan.fine", vec!["@hasRole(role: LIBRARIAN)", staff, "@hasRole(role: ADMIN)"]));
    assert!(entries.iter().all(|(coordinate, rules)| coordinate.contains('.') || !rules.is_empty()));
    assert_eq!(rules.open().collect::<Vec<_>>(), ["Query.books", "Query.reader", "Query.loans", "Query.find", "Book.title", "Reader.id", "Reader.loans"]);
    // It can be kept when the schema is served.
    assert_eq!(rules.clone().to_string(), rules.to_string());
}

/// A field that somebody adds and gives no rule is told as open, which is what a test that holds the list to a
/// text finds.
#[test]
fn a_field_that_is_added_is_open() {
    #[derive(Object)]
    struct Before {
        #[graphql(rule = staff)]
        email: Option<String>,
    }
    #[derive(Object)]
    #[graphql(name = "Before")]
    struct After {
        #[graphql(rule = staff)]
        email: Option<String>,
        phone: Option<String>,
    }
    fn open<T: ObjectType>() -> Vec<String> {
        let mut b = Schema::builder();
        let query = b.register::<T>();
        b.query(query);
        built(b).rules().open().map(str::to_owned).collect()
    }
    assert_eq!(open::<Before>(), [""; 0]);
    assert_eq!(open::<After>(), ["Before.phone"]);
}

/// A field that is missing has no rule and is told as any: it will have to have one.
#[test]
fn a_field_that_is_missing_in_the_list() {
    let mut b = from("directive @d on OBJECT | FIELD_DEFINITION type Query { a: Int b: Int @d c: User } type User @d { id: ID }");
    let query = b.object::<()>("Query");
    b.field(query, "a", INT, |_: &()| 1);
    b.missing(["Query.b", "Query.c", "User"]).directive("d", staff);
    assert_eq!(built(b).rules().to_string(), "Query.a: open\nQuery.b: @d\nQuery.c: open\nUser: @d\nUser.id: @d\n");
}
