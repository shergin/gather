//! `derive(Interface)`: what an enum whose values hold rows makes in the schema, with fields
//! that are fields of its object types, what a field that returns one answers, and what the
//! derive and the builder refuse.

mod derive_kit;
#[macro_use]
mod member_kit;

use derive_kit::*;
use manifold::*;
use member_kit::*;

/// What has an id.
#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Node<'a> {
    User(&'a User),
    Post(Post),
}

forms!(Node);

lent_forms!(borrowed: Node<'_>, Node<'static> = vec![Node::User(Box::leak(Box::new(user(1, "Ada")))), Node::Post(post(2, "Notes"))]);

/// The same as an enum that owns its rows.
#[derive(Interface)]
#[graphql(fields = ["id"])]
enum Own {
    User(User),
    Post(Post),
}

lent_forms!(owned: Own, Own = vec![Own::User(user(1, "Ada")), Own::Post(post(2, "Notes"))]);

/// What holds its rows as a store that shares them has them: one in an `Arc`, one in a `Box`.
mod shared {
    use super::*;

    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Shared {
        User(Arc<User>),
        Post(Box<Post>),
    }

    fn ada(rows: &Rows) -> Shared {
        Shared::User(Arc::new(rows.users[0].clone()))
    }

    fn notes(rows: &Rows) -> Shared {
        Shared::Post(Box::new(rows.posts[0].clone()))
    }

    forms!(Shared: ada, notes);

    lent_forms!(lent: Shared, Shared = vec![Shared::User(Arc::new(user(1, "Ada"))), Shared::Post(Box::new(post(2, "Notes")))]);

    #[test]
    fn rows_in_an_arc_and_in_a_box_in_every_form() {
        let selection = "__typename id ... on User { name NAP } ... on Post { title NAP }";
        check_forms(|document| ask(root(), document), selection);
        lent::check(selection);
    }
}

/// A type that has one field of the type `$of`, to ask what is wrong with its schema.
macro_rules! mistake_of {
    ($of:ty) => {{
        #[derive(Object)]
        struct Query {
            x: i32,
        }
        #[resolvers]
        impl Query {
            fn node(&self) -> Option<$of> {
                None
            }
        }
        let _ = Query { x: 1 }.x;
        mistake::<Query>()
    }};
}

/// The interface or the object type named `name`, as the schema of `T` has it.
#[track_caller]
fn definition<T: ObjectType>(name: &str) -> String {
    let text = schema::<T>().definition().to_string();
    let part = text.split("\n\n").find(|part| part.lines().any(|line| line.starts_with(&format!("interface {name} ")) || line.starts_with(&format!("type {name} "))));
    part.unwrap_or_else(|| panic!("`{name}` is not in:\n{text}")).trim().to_owned()
}

// ---- What a field answers ---------------------------------------------------------------

#[test]
fn an_interface_in_every_form_of_a_result() {
    check_forms(|document| ask(root(), document), "__typename id ... on User { name NAP } ... on Post { title NAP }");
}

/// By reference, from methods, `async` methods and batches, of an enum that borrows its rows
/// and of one that owns them.
#[test]
fn an_interface_that_is_lent_in_every_form() {
    let selection = "__typename id ... on User { name NAP } ... on Post { title NAP }";
    borrowed::check(selection);
    owned::check(selection);
}

/// Every way to hold a row in one enum. Nothing is copied: `Tag` and `Page` have no `Clone`,
/// and the `Arc` is the one that the object keeps.
#[test]
fn rows_held_in_every_way_at_once() {
    #[derive(Object)]
    struct Tag {
        id: i32,
        text: String,
    }

    #[derive(Object)]
    struct Page {
        id: i32,
        number: i32,
    }

    #[resolvers]
    impl Tag {
        async fn nap(&self) -> String {
            Pause(1).await;
            format!("{} naps", self.text)
        }
    }

    #[resolvers]
    impl Page {
        async fn nap(&self) -> String {
            format!("page {} naps", self.number)
        }
    }

    #[derive(Interface)]
    #[graphql(fields = ["id"])]
    enum Thing<'a> {
        User(&'a User),
        Post(Post),
        Tag(Arc<Tag>),
        Page(Box<Page>),
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        rows: Rows,
        #[graphql(skip)]
        tag: Arc<Tag>,
        #[graphql(skip)]
        kept: Vec<Thing<'static>>,
    }

    #[resolvers]
    impl Query {
        fn made(&self) -> Vec<Thing<'_>> {
            let page = Thing::Page(Box::new(Page { id: 4, number: 7 }));
            vec![Thing::Tag(self.tag.clone()), Thing::User(&self.rows.users[0]), page, Thing::Post(self.rows.posts[0].clone())]
        }

        async fn later(&self) -> Vec<Option<Thing<'_>>> {
            Pause(1).await;
            vec![Some(Thing::Tag(self.tag.clone())), None, Some(Thing::User(&self.rows.users[0]))]
        }

        fn lent(&self) -> &[Thing<'_>] {
            &self.kept
        }
    }

    let tag = Arc::new(Tag { id: 3, text: "New".to_owned() });
    let query = || Query { rows: rows(), tag: tag.clone(), kept: vec![Thing::Page(Box::new(Page { id: 5, number: 8 })), Thing::Tag(tag.clone())] };
    for nap in [false, true] {
        let object = |ty: &str, id: i32, member: &str, naps: &str| {
            let nap = if nap { format!(r#","nap":"{naps}""#) } else { String::new() };
            format!(r#"{{"__typename":"{ty}","id":{id},{member}{nap}}}"#)
        };
        let [user, post] = [object("User", 1, r#""name":"Ada""#, "Ada naps"), object("Post", 2, r#""title":"Notes""#, "Notes does not nap")];
        let new = object("Tag", 3, r#""text":"New""#, "New naps");
        let [seven, eight] = [(4, 7), (5, 8)].map(|(id, number)| object("Page", id, &format!(r#""number":{number}"#), &format!("page {number} naps")));
        let nap = if nap { "nap" } else { "" };
        let selected = format!("__typename id ... on User {{ name {nap} }} ... on Post {{ title {nap} }} ... on Tag {{ text {nap} }} ... on Page {{ number {nap} }}");
        check(
            query(),
            &format!("{{ made {{ {selected} }} later {{ {selected} }} lent {{ {selected} }} }}"),
            &format!(r#"{{"made":[{new},{user},{seven},{post}],"later":[{new},null,{user}],"lent":[{eight},{new}]}}"#),
        );
    }
    // What the requests held of the tag they let go.
    assert_eq!(Arc::strong_count(&tag), 1);

    let ty = schema::<Query>().definition().to_string();
    assert!(ty.contains("interface Thing {\n  id: Int!\n}"), "{ty}");
}

/// A `description` stands in place of the documentation, of the interface and of the fields
/// that it has from its first object type.
#[test]
fn descriptions_that_are_not_the_documentation() {
    #[derive(Object)]
    struct Coin {
        /// For who reads the code.
        #[graphql(description = "The number of the coin.")]
        id: i32,
    }
    /// For who reads the code.
    #[derive(Interface)]
    #[graphql(fields = ["id"], description = "For who reads the schema.")]
    enum Said {
        _Coin(Coin),
    }
    /// For who reads the code.
    #[derive(Interface)]
    #[graphql(description = "", fields = ["id"])]
    enum Silent {
        _Coin(Coin),
    }
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn said(&self) -> Option<Said> {
            None
        }
        fn silent(&self) -> Option<Silent> {
            None
        }
    }
    let _ = Coin { id: 1 }.id;
    let field = "  \"\"\"The number of the coin.\"\"\"\n  id: Int!\n}";
    assert_eq!(definition::<Query>("Said"), format!("\"\"\"For who reads the schema.\"\"\"\ninterface Said {{\n{field}"));
    assert_eq!(definition::<Query>("Silent"), format!("interface Silent {{\n{field}"));
}

/// An interface whose fields are of every kind: a leaf that is lent, one that a method
/// answers with an argument, one that is `async`, and one that is of the interface itself.
mod library {
    use super::*;

    #[derive(Object)]
    pub struct Book {
        pub title: String,
        #[graphql(skip)]
        pub parts: Vec<Page>,
    }

    #[derive(Object, Clone)]
    pub struct Page {
        /// What is written on top.
        pub title: String,
        pub number: i32,
    }

    #[derive(Interface)]
    #[graphql(fields = ["title", "short", "late", "first"])]
    pub enum Text<'a> {
        Book(&'a Book),
        Page(&'a Page),
    }

    #[resolvers]
    impl Book {
        /// The title, cut.
        fn short(
            &self,
            /// How many letters are left.
            #[graphql(default = 2)]
            letters: i32,
            end: Option<&str>,
        ) -> String {
            format!("{}{}", &self.title[..letters as usize], end.unwrap_or("."))
        }

        #[graphql(cost = 1)]
        async fn late(&self) -> i32 {
            Pause(2).await;
            self.parts.len() as i32
        }

        fn first(&self) -> Option<Text<'_>> {
            self.parts.first().map(Text::Page)
        }
    }

    #[resolvers]
    impl Page {
        fn short(&self, #[graphql(default = 2)] letters: i32, end: Option<&str>, more: Option<i32>) -> String {
            format!("p{letters}{}{}", end.unwrap_or(""), more.unwrap_or(0))
        }

        async fn late(&self) -> i32 {
            self.number
        }

        fn first(&self) -> Option<Text<'_>> {
            None
        }
    }

    #[derive(Object)]
    pub struct Query {
        #[graphql(skip)]
        pub book: Book,
    }

    #[resolvers]
    impl Query {
        fn texts(&self) -> Vec<Text<'_>> {
            vec![Text::Book(&self.book), Text::Page(&self.book.parts[0])]
        }
    }

    pub fn query() -> Query {
        Query { book: Book { title: "Notes".to_owned(), parts: vec![Page { title: "One".to_owned(), number: 7 }] } }
    }
}

/// The interface has each field as the first of its object types has it.
#[test]
fn fields_as_the_first_object_type_has_them() {
    check_schema::<library::Query>(
        r#"
type Query {
  texts: [Text!]!
}

interface Text {
  title: String!
  """The title, cut."""
  short(
    """How many letters are left."""
    letters: Int! = 2
    end: String
  ): String!
  late: Int!
  first: Text
}

type Book implements Text {
  title: String!
  """The title, cut."""
  short(
    """How many letters are left."""
    letters: Int! = 2
    end: String
  ): String!
  late: Int!
  first: Text
}

type Page implements Text {
  """What is written on top."""
  title: String!
  number: Int!
  short(letters: Int! = 2, end: String, more: Int): String!
  late: Int!
  first: Text
}"#,
    );
}

#[test]
fn fields_through_the_interface_and_through_fragments() {
    check(library::query(), "{ texts { title short late } }", r#"{"texts":[{"title":"Notes","short":"No.","late":1},{"title":"One","short":"p20","late":7}]}"#);
    check(
        library::query(),
        r#"{ texts { short(letters: 3, end: "!") ... on Page { number long: short(more: 5) } first { __typename title first { title } } ...t } } fragment t on Text { late }"#,
        r#"{"texts":[{"short":"Not!","first":{"__typename":"Page","title":"One","first":null},"late":1},{"short":"p3!0","number":7,"long":"p25","first":null,"late":7}]}"#,
    );
    // A field that is not one of the interface's is asked for on the object type.
    let reply = ask(library::query(), "{ texts { number } }");
    assert!(reply.contains("`number`") && reply.contains("`Text`") && !reply.contains("data"), "{reply}");
}

// ---- The schema -------------------------------------------------------------------------

#[test]
fn an_interface_is_registered_once() {
    let mut b = Schema::builder();
    let node = b.register_interface::<Node<'static>>();
    assert_eq!(node.id(), b.register_interface::<Node>().id());
    let field = <Node as OutputType>::ty(&mut b);
    assert_eq!((field.id(), field.written()), (node.id(), node.non_null().written()));
    assert_eq!(b.data().name(node.id()), "Node");
}

/// Which object type is the first is for the order of the values to say, and for the
/// conditions they are under.
#[test]
fn the_order_of_the_values() {
    #[derive(Object)]
    struct Loud {
        /// Said by the loud.
        name: String,
    }

    #[derive(Object)]
    struct Quiet {
        name: String,
    }

    /// Of the first.
    #[derive(Interface)]
    #[graphql(name = "A", fields = ["name"])]
    enum LoudFirst<'a> {
        _Loud(&'a Loud),
        _Quiet(&'a Quiet),
    }

    #[derive(Interface)]
    #[graphql(fields = ["name"])]
    #[graphql(name = "B")]
    enum QuietFirst<'a> {
        _Quiet(&'a Quiet),
        _Loud(&'a Loud),
    }

    #[derive(Interface)]
    #[graphql(fields = ["name"], name = "C")]
    enum QuietGone<'a> {
        #[cfg(any())]
        Quiet(&'a Quiet),
        #[cfg(test)]
        _Loud(&'a Loud),
        #[cfg(any())]
        Gone(NoSuchType),
        _Quiet(&'a Quiet),
    }

    #[derive(Object)]
    struct Query {
        x: i32,
    }
    #[resolvers]
    impl Query {
        fn a(&self) -> Option<LoudFirst<'_>> {
            None
        }
        fn b(&self) -> Option<QuietFirst<'_>> {
            None
        }
        fn c(&self) -> Option<QuietGone<'_>> {
            None
        }
    }

    assert_eq!(definition::<Query>("A"), "\"\"\"Of the first.\"\"\"\ninterface A {\n  \"\"\"Said by the loud.\"\"\"\n  name: String!\n}");
    assert_eq!(definition::<Query>("B"), "interface B {\n  name: String!\n}");
    assert_eq!(definition::<Query>("C"), "interface C {\n  \"\"\"Said by the loud.\"\"\"\n  name: String!\n}");
    assert_eq!(definition::<Query>("Quiet"), "type Quiet implements A & B & C {\n  name: String!\n}");
    check(Query { x: 1 }, "{ x a { name } b { name } c { name } }", r#"{"x":1,"a":null,"b":null,"c":null}"#);
}

/// Object types of two derived interfaces, of a union, and of an interface that is declared
/// by hand; and what introspection says of them.
#[test]
fn several_abstract_types_of_the_same_object_types() {
    #[derive(Interface)]
    #[graphql(fields = ["nap", "id"])]
    enum Napper<'a> {
        Post(&'a Post),
        User(&'a User),
    }

    #[derive(Union)]
    enum Found<'a> {
        User(&'a User),
        Post(&'a Post),
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        rows: Rows,
    }
    #[resolvers]
    impl Query {
        fn node(&self) -> Node<'_> {
            Node::User(&self.rows.users[0])
        }
        fn nappers(&self) -> Vec<Napper<'_>> {
            vec![Napper::Post(&self.rows.posts[0]), Napper::User(&self.rows.users[0])]
        }
        fn found(&self) -> Found<'_> {
            Found::Post(&self.rows.posts[0])
        }
        fn other(&self) -> Found<'_> {
            Found::User(&self.rows.users[0])
        }
    }

    let mut b = Schema::builder();
    b.register::<Query>();
    let (user, named) = (b.register::<User>(), b.interface("Named"));
    b.declare_like(named, "name", user).implement(user, named);
    let schema = b.build().unwrap();
    let text = schema.definition().to_string();
    for line in [
        "type User implements Node & Napper & Named {",
        "type Post implements Node & Napper {",
        "union Found = User | Post",
        "interface Named {\n  name: String!\n}",
        "interface Napper {\n  nap: String!\n  id: Int!\n}",
    ] {
        assert!(text.contains(line), "`{line}` is not in:\n{text}");
    }

    let service = schema.serve().query(Query { rows: rows() }).build().unwrap();
    let ask = |document: &str| String::from_utf8(futures::executor::block_on(service.execute(document, None, None, Request::default())).to_json()).unwrap();
    assert_eq!(
        ask(
            "{ node { id ... on Named { name } } nappers { nap id ... on Found { __typename } } found { ... on Node { id } ... on Named { name } } other { ... on Node { id } ... on Named { name } } }"
        ),
        r#"{"data":{"node":{"id":1,"name":"Ada"},"nappers":[{"nap":"Notes does not nap","id":2,"__typename":"Post"},{"nap":"Ada naps","id":1,"__typename":"User"}],"found":{"id":2},"other":{"id":1,"name":"Ada"}}}"#
    );
    assert_eq!(
        ask(
            r#"{ node: __type(name: "Node") { kind description possibleTypes { name } fields { name } } user: __type(name: "User") { interfaces { name } } found: __type(name: "Found") { kind possibleTypes { name } interfaces { name } } }"#
        ),
        r#"{"data":{"node":{"kind":"INTERFACE","description":"What has an id.","possibleTypes":[{"name":"User"},{"name":"Post"}],"fields":[{"name":"id"}]},"user":{"interfaces":[{"name":"Node"},{"name":"Napper"},{"name":"Named"}]},"found":{"kind":"UNION","possibleTypes":[{"name":"User"},{"name":"Post"}],"interfaces":null}}}"#
    );
}

/// The second object type may have a field in another way where the specification lets it:
/// non-null where the interface says it may be null, and with an argument that need not be
/// given. The other way around it may not, so the order of the values decides.
#[test]
fn a_field_that_object_types_have_in_two_ways() {
    #[derive(Object)]
    struct Loose {
        size: Option<i32>,
    }

    #[derive(Object)]
    struct Strict {
        size: i32,
    }

    #[derive(Interface)]
    #[graphql(name = "Sized", fields = ["size"])]
    enum LooseFirst<'a> {
        Loose(&'a Loose),
        Strict(&'a Strict),
    }

    #[derive(Interface)]
    #[graphql(name = "Sized", fields = ["size"])]
    enum StrictFirst<'a> {
        _Strict(&'a Strict),
        _Loose(&'a Loose),
    }

    #[derive(Object)]
    struct Query {
        loose: Loose,
        strict: Strict,
    }
    #[resolvers]
    impl Query {
        fn all(&self) -> Vec<LooseFirst<'_>> {
            vec![LooseFirst::Loose(&self.loose), LooseFirst::Strict(&self.strict)]
        }
    }

    assert_eq!(definition::<Query>("Sized"), "interface Sized {\n  size: Int\n}");
    check(Query { loose: Loose { size: None }, strict: Strict { size: 1 } }, "{ all { size } }", r#"{"all":[{"size":null},{"size":1}]}"#);
    assert_eq!(mistake_of!(StrictFirst<'_>), "field `Loose.size` is of type `Int`, which cannot stand for `Int!`, its type in `Sized`");
}

// ---- What is wrong with a schema --------------------------------------------------------

#[test]
fn an_object_type_that_has_a_field_otherwise() {
    #[derive(Object)]
    struct Other {
        id: String,
    }
    #[resolvers]
    impl Other {
        fn page(&self, first: i32) -> i32 {
            first
        }
        fn list(&self, #[graphql(default = 1)] first: i32) -> i32 {
            first
        }
    }

    #[derive(Object)]
    struct Another {
        x: i32,
    }
    #[resolvers]
    impl Another {
        fn page(&self) -> i32 {
            self.x
        }
        fn list(&self, first: Option<i32>) -> i32 {
            first.unwrap_or(self.x)
        }
    }

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["id"])]
    enum OtherType<'a> {
        _User(&'a User),
        _Other(&'a Other),
    }
    assert_eq!(mistake_of!(OtherType<'_>), "field `Other.id` is of type `String!`, which cannot stand for `Int!`, its type in `Node`");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["name"])]
    enum NoField<'a> {
        _User(&'a User),
        _Post(&'a Post),
    }
    assert_eq!(mistake_of!(NoField<'_>), "type `Post` implements `Node`, and has no field `name`");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["page"])]
    enum NoArgument<'a> {
        _Other(&'a Other),
        _Another(&'a Another),
    }
    assert_eq!(mistake_of!(NoArgument<'_>), "field `Another.page` has no argument `first`, which `Node.page` has");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["page"])]
    enum OneMoreArgument<'a> {
        _Another(&'a Another),
        _Other(&'a Other),
    }
    assert_eq!(mistake_of!(OneMoreArgument<'_>), "argument `Other.page(first:)` is required, and `Node.page` has no such argument");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["list"])]
    enum OtherArgument<'a> {
        _Other(&'a Other),
        _Another(&'a Another),
    }
    assert_eq!(mistake_of!(OtherArgument<'_>), "argument `Another.list(first:)` is of type `Int`, and of type `Int!` in `Node`: they have to be the same");
}

/// A field that an object type marks as deprecated has to be deprecated on the interface too.
#[test]
fn a_field_that_a_later_object_type_deprecates() {
    #[derive(Object)]
    struct Old {
        #[graphql(deprecated = "use another")]
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["id"])]
    enum Later<'a> {
        _User(&'a User),
        _Old(&'a Old),
    }
    assert_eq!(mistake_of!(Later<'_>), "field `Old.id` is deprecated, and `Node.id` is not");
    let _ = Old { id: 1 }.id;
}

/// The field as the first object type has it is deprecated there: so it is on the interface,
/// or the specification has no such schema.
#[test]
fn a_field_that_the_first_object_type_deprecates() {
    #[derive(Object)]
    struct Old {
        #[graphql(deprecated = "use another")]
        id: i32,
    }

    #[derive(Interface)]
    #[graphql(name = "Sole", fields = ["id"])]
    enum First<'a> {
        Old(&'a Old),
        _User(&'a User),
    }

    #[derive(Object)]
    struct Query {
        old: Old,
    }
    #[resolvers]
    impl Query {
        fn node(&self) -> First<'_> {
            First::Old(&self.old)
        }
    }
    assert_eq!(definition::<Query>("Sole"), "interface Sole {\n  id: Int! @deprecated(reason: \"use another\")\n}");
    check(Query { old: Old { id: 1 } }, "{ node { id } }", r#"{"node":{"id":1}}"#);
}

/// The first object type does not have the field: every such field is said, whatever else is
/// wrong. The name is one of the schema, and not of Rust.
#[test]
fn a_field_that_the_first_object_type_does_not_have() {
    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["title"])]
    enum One<'a> {
        _User(&'a User),
        _Post(&'a Post),
    }
    assert_eq!(mistake_of!(One<'_>), "interface `Node` has field `title` as `User` has it, and `User` has no such field\ntype `Node` has no fields");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["1x", "id", "", "__typename", "title"])]
    enum Several<'a> {
        _User(&'a User),
        _Post(&'a Post),
    }
    let expected = ["1x", "", "__typename", "title"].map(|name| format!("interface `Node` has field `{name}` as `User` has it, and `User` has no such field"));
    assert_eq!(mistake_of!(Several<'_>), expected.join("\n"));

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["id", "id"])]
    enum Twice<'a> {
        _User(&'a User),
    }
    assert_eq!(mistake_of!(Twice<'_>), "field `Node.id` is defined twice");

    #[derive(Interface)]
    #[graphql(name = "Node", fields = ["id"])]
    enum TwoOfOne<'a> {
        _Lent(&'a User),
        _Own(User),
    }
    assert_eq!(mistake_of!(TwoOfOne<'_>), "type `User` implements `Node` twice");
}

/// Two enums of one name, as the test of the same name in `derive_union.rs`; also where one
/// is a union and the other an interface.
#[test]
fn two_enums_of_one_name() {
    #[derive(Union)]
    #[graphql(name = "Node")]
    enum Other<'a> {
        _Post(&'a Post),
    }
    let mut b = Schema::builder();
    b.register_interface::<Node>();
    b.register_union::<Other>();
    let error = b.build().unwrap_err().to_string();
    assert!(error.contains("type `Node` is defined twice"), "{error}");

    mod other {
        use super::*;

        #[derive(Interface)]
        #[graphql(fields = ["title"])]
        pub(crate) enum Node<'a> {
            _Post(&'a Post),
        }
    }
    let mut b = Schema::builder();
    b.register_interface::<Node>();
    b.register_interface::<other::Node>();
    let error = b.build().unwrap_err().to_string();
    assert!(error.contains("type `Node` is defined twice"), "{error}");
}

// ---- The builder ------------------------------------------------------------------------

/// A field is declared as an object type has it before the object type has it, and the
/// object type is known by its Rust type or by its number.
#[test]
fn a_field_that_is_declared_before_it_is_there() {
    let mut b = Schema::builder();
    let (query, user) = (b.object::<User>("Query"), b.object::<User>("User"));
    let (named, node) = (b.interface("Named"), b.interface("Node"));
    b.declare_like(named, "name", user).declare_as(node, "id", user.id()).implement(user, named).implement(user, node);
    b.field(query, "me", user.non_null(), |user: &User| user.clone());
    b.field(user, "name", STRING.non_null(), by_ref(|user: &User| &user.name)).argument_or("upper", BOOLEAN, false).describe_argument("upper", "Whether in capitals.").description("Theirs.");
    b.field(user, "id", INT, |user: &User| user.id);
    let text = b.build().unwrap().definition().to_string();
    let named = "interface Named {
  \"\"\"Theirs.\"\"\"
  name(
    \"\"\"Whether in capitals.\"\"\"
    upper: Boolean = false
  ): String!
}";
    assert!(text.contains(named) && text.contains("interface Node {\n  id: Int\n}"), "{text}");
}

#[test]
fn a_field_that_never_is_there() {
    let mut b = Schema::builder();
    let (query, user, node) = (b.object::<User>("Query"), b.object::<User>("User"), b.interface("Node"));
    b.declare_like(node, "id", user);
    b.field(query, "id", INT, |user: &User| user.id);
    b.field(user, "name", STRING, by_ref(|user: &User| &user.name));
    b.declare(node, "x", INT);
    assert_eq!(b.build().unwrap_err().to_string(), "interface `Node` has field `id` as `User` has it, and `User` has no such field");
}

#[test]
#[should_panic(expected = "this type belongs to another builder")]
fn a_field_as_an_object_type_of_another_builder_has_it() {
    let (mut b, mut other) = (Schema::builder(), Schema::builder());
    let (node, user) = (b.interface("Node"), other.object::<User>("User"));
    b.declare_like(node, "id", user);
}

#[test]
#[should_panic(expected = "this type belongs to another builder")]
fn a_field_of_an_interface_of_another_builder() {
    let (mut b, mut other) = (Schema::builder(), Schema::builder());
    let (node, user) = (other.interface("Node"), b.object::<User>("User"));
    b.declare_as(node, "id", user.id());
}

// ---- Enums that a macro writes ----------------------------------------------------------

#[test]
fn an_enum_of_a_macro() {
    macro_rules! interface {
        ($v:vis $name:ident $fields:tt { $($value:ident($ty:ty)),* }) => {
            #[derive(Interface)]
            #[graphql(fields = $fields)]
            $v enum $name<'a> { $($value(&'a $ty)),* }
        };
    }
    macro_rules! as_it_is {
        ($interface:item) => {
            #[derive(Interface)]
            $interface
        };
    }
    interface!(pub(crate) Listed ["id", r"nap",] { User(User), Post(Post) });
    as_it_is! {
        /// Said.
        #[graphql(fields = ["\x69d"], name = "Whole")]
        enum Item<'a> { Post(&'a Post), }
    }

    #[derive(Object)]
    struct Query {
        #[graphql(skip)]
        rows: Rows,
    }
    #[resolvers]
    impl Query {
        fn listed(&self) -> Vec<Listed<'_>> {
            vec![Listed::User(&self.rows.users[0]), Listed::Post(&self.rows.posts[0])]
        }
        fn item(&self) -> Item<'_> {
            Item::Post(&self.rows.posts[0])
        }
    }
    assert_eq!(definition::<Query>("Listed"), "interface Listed {\n  id: Int!\n  nap: String!\n}");
    assert_eq!(definition::<Query>("Whole"), "\"\"\"Said.\"\"\"\ninterface Whole {\n  id: Int!\n}");
    check(Query { rows: rows() }, "{ listed { id nap } item { id } }", r#"{"listed":[{"id":1,"nap":"Ada naps"},{"id":2,"nap":"Notes does not nap"}],"item":{"id":2}}"#);
}

// ---- What compiles, and what does not ---------------------------------------------------

#[test]
fn what_is_refused_says_why_and_where() {
    const FIELDS: &str = "`fields` is given the names of the interface's fields: `fields = [\"id\", \"title\"]`";
    const NO_FIELDS: &str = "an interface has fields, which are fields of its object types by name: `#[graphql(fields = [\"id\"])]`";
    let fields = |name, given: &str| by_the_macro(name, format!("#[derive(Interface)] #[graphql(/*^*/fields{given})] enum Node {{ User(User) }}"), FIELDS);
    let mut cases = no_such_enum("Interface", "an interface", "#[graphql(fields = [\"id\"])]");
    cases.extend(no_such_use("#[derive(Interface)] #[graphql(fields = [\"id\"])] enum Found<'a> { User(&'a User) }"));
    cases.extend([
        by_the_macro(
            "an_unknown_option",
            "#[derive(Interface)] #[graphql(/*^*/field = \"id\")] enum Node { User(User) }",
            "`field` is not an option here: there is `name`, `description`, `directives`, `fields`",
        ),
        by_the_macro("no_fields", "#[derive(Interface)] enum /*^*/Node { User(User) }", NO_FIELDS),
        by_the_macro("a_name_and_no_fields", "#[derive(Interface)] #[graphql(name = \"N\")] enum /*^*/Node { User(User) }", NO_FIELDS),
        by_the_macro("an_empty_list_of_fields", "#[derive(Interface)] #[graphql(fields = [])] enum /*^*/Node { User(User) }", NO_FIELDS),
        fields("fields_that_are_not_given", ""),
        fields("fields_that_are_one_string", " = \"id\""),
        fields("fields_that_are_names", " = [id]"),
        fields("fields_that_are_numbers", " = [1]"),
        fields("fields_that_are_byte_strings", " = [b\"id\"]"),
        fields("fields_in_parentheses", " = (\"id\", \"name\")"),
        fields("fields_without_a_comma", " = [\"id\" \"name\"]"),
        fields("a_comma_and_no_field", " = [\"id\",, \"name\"]"),
        fields("more_than_a_list_of_fields", " = [\"id\"].iter()"),
        by_the_macro("fields_said_twice", "#[derive(Interface)] #[graphql(fields = [\"id\"])] #[graphql(/*^*/fields = [\"name\"])] enum Node { User(User) }", "`fields` is said twice"),
    ]);
    check_refused("interface_refused", cases);
}

#[test]
fn what_is_rust_compiles() {
    check_accepted(
        "interface_accepted",
        &[
            ("two_lifetimes", "#[derive(Interface)] #[graphql(fields = [\"id\",])] pub(crate) enum Node<'a, 'b,> { User(&'a User,), Post(&'b Post), }"),
            ("static_rows", "#[derive(Interface)] #[graphql(fields = [\"id\"])] enum Node { User(&'static User) }"),
            ("a_deprecated_value", "#[derive(Interface)] #[graphql(fields = [\"id\"])] enum Node<'a> { #[deprecated] User(&'a User), /// Said.\n #[allow(unused)] Post(Post) }"),
            ("names_of_the_prelude", "mod own { pub struct Option; }\nuse own::Option;\n#[derive(Interface)] #[graphql(fields = [\"id\"])] enum Node<'a> { Some(&'a User), None(Post) }"),
        ],
    );
}

/// The names of the fields as `macro_rules!` was given them: a literal is one, whatever it
/// comes in.
#[test]
fn names_of_fields_that_a_macro_was_given() {
    check_accepted(
        "interface_given",
        &[("given_names", "macro_rules! node { ($($name:literal)*) => { #[derive(Interface)] #[graphql(fields = [$($name),*])] enum Node { User(User) } } }\nnode!(\"id\" \"name\");")],
    );
}
