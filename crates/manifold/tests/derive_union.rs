//! `derive(Union)`: what an enum whose values hold rows makes in the schema, what a field
//! that returns one answers, and what the derive refuses.

mod derive_kit;
#[macro_use]
mod member_kit;

use derive_kit::*;
use futures::executor::block_on;
use manifold::*;
use member_kit::*;

/// What a search finds.
#[derive(Union)]
enum Found<'a> {
    User(&'a User),
    Post(Post),
}

forms!(Found);

lent_forms!(borrowed: Found<'_>, Found<'static> = vec![Found::User(Box::leak(Box::new(user(1, "Ada")))), Found::Post(post(2, "Notes"))]);

/// The same as an enum that owns its rows.
#[derive(Union)]
enum Own {
    User(User),
    Post(Post),
}

lent_forms!(owned: Own, Own = vec![Own::User(user(1, "Ada")), Own::Post(post(2, "Notes"))]);

/// What holds its rows as a store that shares them has them: one in an `Arc`, one in a `Box`.
mod shared {
    use super::*;

    #[derive(Union)]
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
        let selection = "__typename ... on User { id name NAP } ... on Post { id title NAP }";
        check_forms(|document| ask(root(), document), selection);
        lent::check(selection);
    }
}

/// The object types `User` and `Post`, as a schema has them.
const USER_AND_POST: &str = "type User {
  id: Int!
  name: String!
  nap: String!
}

type Post {
  id: Int!
  title: String!
  nap: String!
}";

/// `Query` with rows, and a block of its own in each test.
macro_rules! query {
    ($($block:tt)*) => {
        #[derive(Object)]
        struct Query {
            #[graphql(skip)]
            rows: Rows,
        }

        #[resolvers]
        impl Query { $($block)* }
    };
}

// ---- What a field answers ---------------------------------------------------------------

#[test]
fn a_union_in_every_form_of_a_result() {
    check_forms(|document| ask(root(), document), "__typename ... on User { id name NAP } ... on Post { id title NAP }");
}

/// By reference, from methods, `async` methods and batches, of an enum that borrows its rows
/// and of one that owns them.
#[test]
fn a_union_that_is_lent_in_every_form() {
    let selection = "__typename ... on User { id name NAP } ... on Post { id title NAP }";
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

    #[derive(Union)]
    enum Found<'a> {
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
        kept: Vec<Found<'static>>,
    }

    #[resolvers]
    impl Query {
        fn made(&self) -> Vec<Found<'_>> {
            let page = Found::Page(Box::new(Page { id: 4, number: 7 }));
            vec![Found::Tag(self.tag.clone()), Found::User(&self.rows.users[0]), page, Found::Post(self.rows.posts[0].clone())]
        }

        async fn later(&self) -> Vec<Option<Found<'_>>> {
            Pause(1).await;
            vec![Some(Found::Tag(self.tag.clone())), None, Some(Found::User(&self.rows.users[0]))]
        }

        fn lent(&self) -> &[Found<'_>] {
            &self.kept
        }
    }

    let tag = Arc::new(Tag { id: 3, text: "New".to_owned() });
    let query = || Query { rows: rows(), tag: tag.clone(), kept: vec![Found::Page(Box::new(Page { id: 5, number: 8 })), Found::Tag(tag.clone())] };
    for nap in [false, true] {
        let object = |ty: &str, id: i32, member: &str, naps: &str| {
            let nap = if nap { format!(r#","nap":"{naps}""#) } else { String::new() };
            format!(r#"{{"__typename":"{ty}","id":{id},{member}{nap}}}"#)
        };
        let [user, post] = [object("User", 1, r#""name":"Ada""#, "Ada naps"), object("Post", 2, r#""title":"Notes""#, "Notes does not nap")];
        let new = object("Tag", 3, r#""text":"New""#, "New naps");
        let [seven, eight] = [(4, 7), (5, 8)].map(|(id, number)| object("Page", id, &format!(r#""number":{number}"#), &format!("page {number} naps")));
        let nap = if nap { "nap" } else { "" };
        let selected = format!("__typename ... on User {{ id name {nap} }} ... on Post {{ id title {nap} }} ... on Tag {{ id text {nap} }} ... on Page {{ id number {nap} }}");
        check(
            query(),
            &format!("{{ made {{ {selected} }} later {{ {selected} }} lent {{ {selected} }} }}"),
            &format!(r#"{{"made":[{new},{user},{seven},{post}],"later":[{new},null,{user}],"lent":[{eight},{new}]}}"#),
        );
    }
    // What the requests held of the tag they let go.
    assert_eq!(Arc::strong_count(&tag), 1);

    let ty = schema::<Query>().definition().to_string();
    assert!(ty.contains("union Found = User | Post | Tag | Page"), "{ty}");
}

/// The types of the fields, which are the same whichever kind of resolver answers them.
#[test]
fn the_types_of_every_form() {
    let schema = schema::<Root>();
    let expected = "one: Found! owned: Found! some: Found none: Found ok: Found! err: Found! found: Found missing: Found lost: Found \
        list: [Found!]! empty: [Found!]! listed: [Found!] unlisted: [Found!] tried: [Found!]! failed: [Found!] holes: [Found]! sound: [Found!]! \
        broken: [Found!]! gaps: [Found]! lists: [[Found!]!]! layers: [[Found!]]! \
        boxed: Found! boxable: Found unboxed: Found boxes: [Found!]!";
    for name in ["Pure", "Later", "Batch"] {
        let fields = schema.definition().type_named(name).unwrap().fields();
        let found: Vec<String> = fields.iter().map(|field| format!("{}: {}", field.name(), schema.definition().written(field.ty()))).collect();
        assert_eq!(found.join(" "), expected, "{name}");
    }
}

/// An error around the `Vec` of a batch fails the field of every parent.
#[test]
fn a_batch_that_fails_as_a_whole() {
    async fn found(of: Vec<&Batch>) -> Result<Vec<Option<Found<'_>>>, String> {
        if of.len() > 1 { Err(format!("{} are too many", of.len())) } else { Ok(of.into_iter().map(|one| Some(Found::User(&one.rows.users[0]))).collect()) }
    }
    let answer = |batches: usize| {
        let mut b = Schema::builder();
        let (query, batch, union) = (b.object::<Vec<Batch>>("Query"), b.object::<Batch>("Batch"), b.register_union::<Found>());
        b.field(query, "batches", batch.non_null().list().non_null(), by_ref(|of: &Vec<Batch>| of));
        b.field(batch, "found", union, found);
        let root: Vec<Batch> = (0..batches).map(|_| Batch { rows: rows() }).collect();
        let service = b.build().unwrap().serve().query(root).build().unwrap();
        String::from_utf8(block_on(service.execute("{ batches { found { ... on User { name } } } }", None, None, Request::default())).to_json()).unwrap()
    };
    assert_eq!(answer(1), r#"{"data":{"batches":[{"found":{"name":"Ada"}}]}}"#);
    assert_eq!(
        answer(2),
        r#"{"errors":[{"message":"2 are too many","locations":[{"line":1,"column":13}],"path":["batches",0,"found"]},{"message":"2 are too many","locations":[{"line":1,"column":13}],"path":["batches",1,"found"]}],"data":{"batches":[{"found":null},{"found":null}]}}"#
    );
}

/// What is selected applies to the object that a value holds, and to no other.
#[test]
fn fragments_on_each_object_type() {
    query! {
        fn found(&self) -> Vec<Found<'_>> {
            vec![Found::Post(self.rows.posts[0].clone()), Found::User(&self.rows.users[0])]
        }
    }
    let query = || Query { rows: rows() };
    check(query(), "{ found { __typename } }", r#"{"found":[{"__typename":"Post"},{"__typename":"User"}]}"#);
    // A field that only one object type has.
    check(query(), "{ found { ... on Post { title } } }", r#"{"found":[{"title":"Notes"},{}]}"#);
    check(
        query(),
        "{ found { ...user kind: __typename ... on Post { label: title } ... on Found { ... on User { id } } } } fragment user on User { name }",
        r#"{"found":[{"kind":"Post","label":"Notes"},{"name":"Ada","kind":"User","id":1}]}"#,
    );
    // The union has no fields of its own, also where all its object types have the field.
    let reply = ask(query(), "{ found { id } }");
    assert!(reply.contains("`id`") && reply.contains("`Found`") && !reply.contains("data"), "{reply}");
}

/// The object types refer to the union that they are of, whichever of them the schema comes
/// to first.
#[test]
fn a_union_field_of_an_object_type_of_the_union() {
    #[derive(Object)]
    struct Person {
        name: String,
        #[graphql(skip)]
        people: Vec<Person>,
    }

    #[derive(Object, Clone)]
    struct Note {
        text: String,
    }

    #[derive(Union)]
    enum Friend<'a> {
        Person(&'a Person),
        Note(Note),
    }

    #[resolvers]
    impl Person {
        fn friends(&self) -> Vec<Friend<'_>> {
            self.people.iter().map(Friend::Person).chain([Friend::Note(Note { text: format!("of {}", self.name) })]).collect()
        }

        async fn first(&self) -> Option<Friend<'_>> {
            Pause(2).await;
            self.people.first().map(Friend::Person)
        }
    }

    #[derive(Object)]
    struct Query {
        me: Person,
    }

    check_schema::<Query>(
        "
type Query {
  me: Person!
}

type Person {
  name: String!
  friends: [Friend!]!
  first: Friend
}

union Friend = Person | Note

type Note {
  text: String!
}",
    );
    let mut b = Schema::builder();
    b.register_union::<Friend>();
    b.register::<Query>();
    let text = b.build().unwrap().definition().to_string();
    assert!(text.starts_with("union Friend = Person | Note\n\ntype Person {"), "{text}");

    let person = |name: &str, people| Person { name: name.to_owned(), people };
    let root = Query { me: person("a", vec![person("b", vec![person("c", vec![])]), person("d", vec![])]) };
    check(
        root,
        "{ me { friends { ...f ... on Person { friends { ...f } first { ...f ... on Person { first { ...f } } } } } } } fragment f on Friend { ... on Person { name } ... on Note { text } }",
        r#"{"me":{"friends":[{"name":"b","friends":[{"name":"c"},{"text":"of b"}],"first":{"name":"c","first":null}},{"name":"d","friends":[{"text":"of d"}],"first":null},{"text":"of a"}]}}"#,
    );
}

// ---- The schema -------------------------------------------------------------------------

/// A union is in the schema once, however many fields are of it, with its object types in
/// the order of the enum's values.
#[test]
fn a_union_in_a_schema() {
    query! {
        fn first(&self) -> Option<Found<'_>> { None }
        fn all(&self) -> Vec<Found<'static>> { vec![] }
        async fn last(&self) -> Result<Found<'_>, String> { Ok(Found::User(&self.rows.users[0])) }
    }
    check_schema::<Query>(&format!(
        r#"
type Query {{
  first: Found
  all: [Found!]!
  last: Found!
}}

"""What a search finds."""
union Found = User | Post

{USER_AND_POST}"#
    ));
    check(Query { rows: rows() }, "{ first { __typename } all { __typename } last { __typename } }", r#"{"first":null,"all":[],"last":{"__typename":"User"}}"#);
}

#[test]
fn a_union_is_registered_once() {
    let mut b = Schema::builder();
    let found = b.register_union::<Found<'static>>();
    assert_eq!(found.id(), b.register_union::<Found>().id());
    // The type of a field is the same union, non-null.
    let field = <Found as OutputType>::ty(&mut b);
    assert_eq!((field.id(), field.written()), (found.id(), found.non_null().written()));
    assert_eq!(b.data().name(found.id()), "Found");
}

/// Two unions share their object types, one has a single object type, and one is named and
/// described in every way there is.
#[test]
fn several_unions_of_the_same_object_types() {
    #[derive(Union)]
    enum Alone<'a> {
        Any(&'a User),
    }

    /// The first line,
    /// and "another".
    #[derive(Union)]
    #[graphql(name = "Turned")]
    #[doc = " And a third."]
    enum Unlike {
        A(Post),
        B(&'static User),
    }

    #[allow(non_camel_case_types)]
    #[derive(Union)]
    enum r#type {
        r#fn(Post),
    }

    query! {
        fn found(&self) -> Found<'_> { Found::User(&self.rows.users[0]) }
        fn alone(&self) -> Alone<'_> { Alone::Any(&self.rows.users[0]) }
        fn turned(&self) -> Vec<Unlike> { vec![Unlike::A(post(3, "Own")), Unlike::B(Box::leak(Box::new(user(4, "Eve"))))] }
        fn raw(&self) -> r#type { r#type::r#fn(post(5, "Raw")) }
    }
    check_schema::<Query>(&format!(
        r#"
type Query {{
  found: Found!
  alone: Alone!
  turned: [Turned!]!
  raw: type!
}}

"""What a search finds."""
union Found = User | Post

{USER_AND_POST}

union Alone = User

"""
The first line,
and "another".
And a third.
"""
union Turned = Post | User

union type = Post"#
    ));
    check(
        Query { rows: rows() },
        "{ found { ...f } alone { ...f } turned { ...f } raw { ...f } } fragment f on Found { __typename ... on User { name } ... on Post { title } }",
        r#"{"found":{"__typename":"User","name":"Ada"},"alone":{"__typename":"User","name":"Ada"},"turned":[{"__typename":"Post","title":"Own"},{"__typename":"User","name":"Eve"}],"raw":{"__typename":"Post","title":"Raw"}}"#,
    );
}

/// A `description` stands in place of the documentation.
#[test]
fn descriptions_that_are_not_the_documentation() {
    /// For who reads the code.
    #[derive(Union)]
    #[graphql(description = "For who reads the schema.")]
    enum Said {
        /// For who reads the code: a value has no description.
        _User(User),
    }
    /// For who reads the code.
    #[derive(Union)]
    #[graphql(name = "Quiet", description = "")]
    enum Silent {
        _User(User),
    }
    query! {
        fn said(&self) -> Option<Said> { None }
        fn silent(&self) -> Option<Silent> { None }
    }
    let _ = Query { rows: rows() }.rows;
    let text = schema::<Query>().definition().to_string();
    assert!(text.contains("\n}\n\n\"\"\"For who reads the schema.\"\"\"\nunion Said = User\n") && text.contains("\n}\n\nunion Quiet = User"), "{text}");
    assert!(!text.contains("the code"), "{text}");
}

/// A value under a condition is an object type of the union under the same.
#[test]
fn values_under_conditions() {
    #[derive(Union)]
    enum Some<'a> {
        #[cfg(any())]
        Gone(&'a NoSuchType),
        #[cfg(test)]
        User(&'a User),
        #[cfg_attr(all(), cfg(any()))]
        GoneToo(Post),
    }
    query! {
        fn some(&self) -> Some<'_> { Some::User(&self.rows.users[0]) }
    }
    let schema = schema::<Query>();
    let text = schema.definition().to_string();
    assert!(text.contains("union Some = User\n") && !text.contains("Post"), "{text}");
    check(Query { rows: rows() }, "{ some { ... on User { name } } }", r#"{"some":{"name":"Ada"}}"#);
}

#[test]
fn an_object_type_in_two_values() {
    #[derive(Union)]
    enum Twice<'a> {
        _Lent(&'a User),
        _Own(User),
    }
    query! {
        fn twice(&self) -> Option<Twice<'_>> { None }
    }
    assert_eq!(mistake::<Query>(), "type `Twice` has the member `User` twice");
    let _ = Query { rows: rows() }.rows;
}

/// A union that was declared by hand is not the one of a Rust type of the same name.
#[test]
fn a_name_that_a_union_by_hand_has() {
    let mut b = Schema::builder();
    b.union("Found");
    b.register_union::<Found>();
    let error = b.build().unwrap_err().to_string();
    assert!(error.contains("type `Found` is defined twice"), "{error}");
}

/// Two enums of one name are two unions, and a schema has one of a name: as with two
/// structs that are object types.
#[test]
fn two_enums_of_one_name() {
    mod other {
        use super::*;

        #[derive(Union)]
        pub(crate) enum Found<'a> {
            _Post(&'a Post),
        }
    }
    query! {
        fn a(&self) -> Option<Found<'_>> { None }
        fn b(&self) -> Option<other::Found<'_>> { None }
    }
    let _ = Query { rows: rows() }.rows;
    let mistake = mistake::<Query>();
    assert!(mistake.contains("type `Found` is defined twice"), "{mistake}");
}

// ---- Enums that a macro writes ----------------------------------------------------------

/// What a `macro_rules!` was given as a type, a visibility, a name, a literal or an
/// attribute, in the places an enum has for them.
#[test]
fn an_enum_of_a_macro() {
    macro_rules! union {
        ($(#[$meta:meta])* $v:vis $name:ident $as:literal { $($(#[$of_value:meta])* $value:ident($ty:ty)),* } $last:ty) => {
            #[derive(Union)]
            #[graphql(name = $as)]
            $(#[$meta])*
            $v enum $name<'a> {
                $($(#[$of_value])* $value($ty),)*
                Last(&'a $last)
            }
        };
    }
    #[derive(Object)]
    struct Third {
        x: i32,
    }
    union! {
        /// Said.
        pub(crate) Any "Renamed" { #[allow(dead_code)] User(&'a User), /** Not said. */ Post(Post) } Third
    }
    query! {
        fn any(&self) -> Vec<Any<'_>> {
            vec![Any::Last(&Third { x: 7 }), Any::User(&self.rows.users[0]), Any::Post(self.rows.posts[0].clone())]
        }
    }
    let text = schema::<Query>().definition().to_string();
    assert!(text.contains("\"\"\"Said.\"\"\"\nunion Renamed = User | Post | Third\n"), "{text}");
    check(Query { rows: rows() }, "{ any { ... on Third { x } ... on User { name } ... on Post { title } } }", r#"{"any":[{"x":7},{"name":"Ada"},{"title":"Notes"}]}"#);
}

/// An enum that is passed on as one thing, once and through another macro.
#[test]
fn an_enum_as_an_item() {
    macro_rules! as_it_is {
        ($union:item) => {
            #[derive(Union)]
            $union
        };
    }
    macro_rules! again {
        ($union:item) => {
            as_it_is!($union);
        };
    }
    as_it_is! {
        /// Said.
        #[graphql(name = "Once")]
        pub(crate) enum A<'a> { User(&'a User) }
    }
    again! {
        #[graphql(name = "Twice")]
        enum B { Post(Post) }
    }
    query! {
        fn a(&self) -> A<'_> { A::User(&self.rows.users[0]) }
        fn b(&self) -> B { B::Post(self.rows.posts[0].clone()) }
    }
    let text = schema::<Query>().definition().to_string();
    assert!(text.contains("\"\"\"Said.\"\"\"\nunion Once = User\n") && text.contains("union Twice = Post\n"), "{text}");
    check(Query { rows: rows() }, "{ a { ... on User { name } } b { ... on Post { title } } }", r#"{"a":{"name":"Ada"},"b":{"title":"Notes"}}"#);
}

// ---- What compiles, and what does not ---------------------------------------------------

#[test]
fn what_is_refused_says_why_and_where() {
    let mut cases = no_such_enum("Union", "a union", "");
    cases.extend(no_such_use("#[derive(Union)] enum Found<'a> { User(&'a User) }"));
    cases.extend([
        by_the_macro(
            "an_unknown_option",
            "#[derive(Union)] #[graphql(/*^*/names = \"A\")] enum Found { User(User) }",
            "`names` is not an option here: there is `name`, `description`, `directives`",
        ),
        by_the_macro(
            "the_fields_of_an_interface",
            "#[derive(Union)] #[graphql(/*^*/fields = [\"id\"])] enum Found { User(User) }",
            "`fields` is not an option here: there is `name`, `description`, `directives`",
        ),
        // Rows and values of a union at once, by hand: a type is of one kind, and says which.
        by_the_compiler(
            "an_object_type_that_is_a_union",
            "struct Both;
impl OutputType for Both { type Kind = manifold::Object<Both>; fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> { object_type::<Both>(schema) } }
impl ObjectType for Both { const NAME: &'static str = \"Both\"; fn fields(_: &mut SchemaBuilder, _: Type<manifold::Object<Both>>) {} }
impl UnionType for /*^*/Both {
    const NAME: &'static str = \"Both\";
    fn members(_: &mut SchemaBuilder, _: Type<Member>) {}
    fn yield_object<'a>(self, _: Yield<'_, 'a>) -> Flow where Self: 'a { todo!() }
    fn lend_object<'a>(&'a self, _: Yield<'_, 'a>) -> Flow { todo!() }
}",
            "type mismatch resolving `<Both as OutputType>::Kind == Member`",
        ),
    ]);
    check_refused("union_refused", cases);
}

#[test]
fn what_is_rust_compiles() {
    check_accepted(
        "union_accepted",
        &[
            ("a_public_enum", "mod inner { #[derive(manifold::Union)] pub(in crate) enum Found<'a> { User(&'a super::User), Post(super::Post), } }"),
            ("two_lifetimes", "#[derive(Union)] enum Found<'a, 'b> { User(&'a User), Post(&'b Post) }\n#[resolvers] impl Query { fn a(&self) -> Found<'_, '_> { todo!() } }"),
            ("a_comma_after_the_lifetimes", "#[derive(Union)] enum Found<'a, 'b,> { User(&'a User,), Post(&'b Post,), }"),
            ("empty_brackets", "#[derive(Union)] enum Found<> { User(User) }"),
            ("static_rows", "#[derive(Union)] enum Found { User(&'static User), Post(&'static Post) }"),
            ("attributes_of_values", "#[derive(Union)] enum Found<'a> { /// Someone.\n #[allow(unused)] User(&'a User), #[doc(hidden)] #[graphql()] Post(Post) }"),
            ("a_deprecated_value", "#[derive(Union)] enum Found<'a> { #[deprecated] User(&'a User), Post(Post) }"),
            ("other_derives", "#[derive(Clone, Union, Copy)] enum Found<'a> { User(&'a User), Post(&'a Post) }"),
            ("paths", "#[derive(manifold::Union)] enum Found<'a> { User(&'a crate::User), Post(self::Post) }"),
            ("an_alias_of_a_reference", "type Lent<'a> = &'a User;\n#[derive(Union)] enum Found<'a> { User(Lent<'a>) }"),
            ("a_where_clause", "#[derive(Union)] enum Found<'a> where i32: Copy { User(&'a User) }"),
            ("a_where_clause_of_lifetimes", "#[derive(Union)] enum Found<'a, 'b> where 'a: 'b { User(&'a User), Post(&'b Post) }"),
            // What is derived says it too, or it would be for more lifetimes than the enum is.
            ("a_where_clause_that_is_needed", "trait Of<'a> {}\nimpl Of<'static> for Post {}\n#[derive(Union)] enum Found<'a> where Post: Of<'a> { User(&'a User) }"),
            ("names_of_the_prelude", "mod own { pub struct Option; pub struct Result; }\nuse own::{Option, Result};\n#[derive(Union)] enum Found<'a> { Some(&'a User), None(Post) }"),
            ("a_given_type_behind_a_reference", "macro_rules! union { ($t:ty) => { #[derive(Union)] enum Found<'a> { User(&'a $t) } } }\nunion!(User);"),
        ],
    );
}

/// A lifetime that a `macro_rules!` was given comes in a group as a type does.
#[test]
fn a_lifetime_that_a_macro_was_given() {
    check_accepted("union_given", &[("a_given_lifetime", "macro_rules! union { ($life:lifetime) => { #[derive(Union)] enum Found<$life> { User(&$life User) } } }\nunion!('x);")]);
}
