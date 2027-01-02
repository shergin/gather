//! `#[graphql(rule = ..)]`: on a struct, on its members, on methods of every form, and on an interface;
//! one rule and a list of them, written as every kind of expression, beside the other options, on generic
//! types and through a `macro_rules!`. What does not compile is in `derive_errors`.

mod rule_kit;

use manifold::*;
use rule_kit::*;

/// A service for the schema of `T`, whose queries start at `root`.
#[track_caller]
fn of<T: ObjectType>(root: T) -> Service {
    let mut b = Schema::builder();
    b.register::<T>();
    service(b, root)
}

/// The rules of the schema of `T`, without the paths of the functions.
fn rules_of<T: ObjectType>() -> String {
    let mut b = Schema::builder();
    b.register::<T>();
    short(&built(b))
}

/// The list of rules with each function by its last name.
fn short(schema: &Schema) -> String {
    let name = |rule: &str| rule.rsplit("::").next().unwrap().to_owned();
    let line = |(coordinate, rules): (&str, &[Box<str>])| format!("{coordinate}: {}\n", rules.iter().map(|rule| name(rule)).collect::<Vec<_>>().join(", "));
    schema.rules().iter().map(line).collect()
}

fn staff(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff { Ok(()) } else { Err("not staff") }
}

fn known(viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.id >= 0 { Ok(()) } else { Err("not known") }
}

const NOBODY: Viewer = Viewer { id: -1, staff: false };

// ---- Structs ----------------------------------------------------------------------------

/// Members of a struct have no code of their own, and take a rule all the same. One on the struct is the
/// type's.
#[test]
fn a_struct_and_its_members() {
    fn own(reader: &Reader, viewer: &Viewer) -> Result<(), &'static str> {
        if viewer.staff || reader.id == viewer.id { Ok(()) } else { Err("not yours") }
    }
    #[derive(Object)]
    #[graphql(rule = known)]
    struct Reader {
        id: i32,
        #[graphql(rule = own)]
        email: Option<String>,
        #[graphql(rule = [known, own, staff])]
        notes: Option<Vec<String>>,
        #[graphql(rule = staff)]
        best: Option<Box<Reader>>,
    }
    #[derive(Object)]
    struct Query {
        readers: Option<Vec<Option<Reader>>>,
    }
    let reader = |id| Reader { id, email: Some(format!("{id}@a")), notes: Some(vec![format!("note {id}")]), best: None };
    let service = of(Query { readers: Some(vec![Some(reader(1)), Some(Reader { best: Some(Box::new(reader(1))), ..reader(2) })]) });
    assert_eq!(rules_of::<Query>(), "Query.readers: \nReader: known\nReader.id: known\nReader.email: known, own\nReader.notes: known, known, own, staff\nReader.best: known, staff\n");

    denied(&service, NOBODY, "{ readers { id } }", &[("not known", 3, r#"["readers"]"#)], r#"{"readers":null}"#, &[]);
    denied(&service, ADA, "{ readers { id email } }", &[("not yours", 16, r#"["readers",1,"email"]"#)], r#"{"readers":[{"id":1,"email":"1@a"},{"id":2,"email":null}]}"#, &[]);
    denied(
        &service,
        ADA,
        "{ readers { notes } }",
        // The rules about the request are asked first, whatever the order.
        &[("not staff", 13, r#"["readers",0,"notes"]"#), ("not staff", 13, r#"["readers",1,"notes"]"#)],
        r#"{"readers":[{"notes":null},{"notes":null}]}"#,
        &[],
    );
    denied(
        &service,
        ADA,
        "{ readers { best { id } } }",
        &[("not staff", 13, r#"["readers",0,"best"]"#), ("not staff", 13, r#"["readers",1,"best"]"#)],
        r#"{"readers":[{"best":null},{"best":null}]}"#,
        &[],
    );
    allowed(
        &service,
        STAFF,
        "{ readers { email notes best { id } } }",
        r#"{"readers":[{"email":"1@a","notes":["note 1"],"best":null},{"email":"2@a","notes":["note 2"],"best":{"id":1}}]}"#,
        &[],
    );
}

/// A struct without fields has a rule of its type too, and so has the one that queries start at.
#[test]
fn a_struct_without_members() {
    #[derive(Object)]
    #[graphql(rule = staff)]
    struct Query;
    #[resolvers]
    impl Query {
        fn a(&self) -> i32 {
            1
        }
    }
    let service = of(Query);
    let response = answered(&service, &context(ADA).0, "{ a }");
    assert_eq!((response.data, &*response.errors[0].message), (b"null".to_vec(), "not staff"));
    allowed(&service, STAFF, "{ a }", r#"{"a":1}"#, &[]);
}

// ---- Methods ----------------------------------------------------------------------------

#[derive(Object)]
struct Post {
    id: i32,
}

struct PostById(Ran);

impl Loader for PostById {
    type Key = i32;
    type Value = Post;

    async fn load(&self, ids: &[i32]) -> Vec<Loaded<Post>> {
        self.0.add(format!("load {ids:?}"));
        ids.iter().map(|id| Loaded::Found(Post { id: *id })).collect()
    }
}

/// An item whose fields are methods of every form, each with a rule about the item or about the request.
#[derive(Object)]
struct Item {
    id: i32,
}

fn own(item: &Item, viewer: &Viewer) -> Result<(), &'static str> {
    if viewer.staff || item.id == viewer.id { Ok(()) } else { Err("not yours") }
}

#[resolvers]
impl Item {
    #[graphql(rule = own)]
    fn pure(&self, ran: &Ran) -> Option<i32> {
        ran.add(format!("pure {}", self.id));
        Some(self.id)
    }

    #[graphql(rule = own)]
    fn named(&self, by: i32, ran: &Ran) -> Option<i32> {
        ran.add(format!("named {}", self.id));
        Some(self.id * by)
    }

    #[graphql(rule = own)]
    async fn waits(&self, ran: &Ran) -> Result<Option<i32>, String> {
        ran.add(format!("waits {}", self.id));
        Pause(2).await;
        Ok(Some(self.id))
    }

    #[graphql(rule = own)]
    async fn batch(all: Vec<&Self>, #[graphql(default = 1)] by: i32, ran: &Ran) -> Vec<Option<i32>> {
        let ids: Vec<i32> = all.iter().map(|item| item.id).collect();
        ran.add(format!("batch {ids:?}"));
        ids.iter().map(|id| Some(id * by)).collect()
    }

    #[graphql(rule = own)]
    fn load(&self, posts: Lookup<PostById>) -> Load<PostById> {
        posts.load(self.id)
    }

    #[graphql(rule = own)]
    fn find(&self, posts: Lookup<PostById>) -> Find<PostById> {
        posts.find(self.id)
    }

    #[graphql(rule = staff)]
    fn pure_of_request(&self, ran: &Ran) -> Option<i32> {
        ran.add(format!("pure {}", self.id));
        Some(self.id)
    }

    #[graphql(rule = staff)]
    async fn batch_of_request(all: Vec<&Self>, ran: &Ran) -> Vec<Option<i32>> {
        ran.add("batch");
        all.iter().map(|item| Some(item.id)).collect()
    }

    #[graphql(rule = [staff])]
    fn load_of_request(&self, posts: Lookup<PostById>) -> Load<PostById> {
        posts.load(self.id)
    }
}

/// A method is called for the objects that its rule says yes to, and a batch and a loader are given those.
#[test]
fn a_method_of_each_form() {
    #[derive(Object)]
    struct Query {
        items: Vec<Item>,
    }
    let service = of(Query { items: [1, 2, 1].map(|id| Item { id }).into() });
    let ask = |viewer: Viewer, field: &str| {
        let (context, ran) = context(viewer);
        let response = answered(&service, &context.with(PostById(ran.clone())), &format!("{{ items {{ x: {field} }} }}"));
        assert!(response.errors.iter().all(|error| error.kind == ErrorKind::Denied));
        let errors: Vec<String> = response.errors.iter().map(|error| format!("{}: {}", error.path_json(), error.message)).collect();
        (String::from_utf8(response.data).unwrap(), errors, ran.take())
    };
    for (field, yes, ran) in [
        ("pure", "1", &["pure 1", "pure 1"][..]),
        ("named(by: 3)", "3", &["named 1", "named 1"]),
        ("waits", "1", &["waits 1", "waits 1"]),
        ("batch", "1", &["batch [1, 1]"]),
        ("batch(by: 2)", "2", &["batch [1, 1]"]),
        ("load { id }", r#"{"id":1}"#, &["load [1]"]),
    ] {
        let data = format!(r#"{{"items":[{{"x":{yes}}},{{"x":null}},{{"x":{yes}}}]}}"#);
        assert_eq!(ask(ADA, field), (data, vec![r#"["items",1,"x"]: not yours"#.to_owned()], ran.iter().map(|ran| ran.to_string()).collect()), "{field}");
        let (data, errors, _) = ask(STAFF, field);
        assert!(errors.is_empty() && !data.contains("null"), "{field}: {data}");
    }
    // One that is never null takes the object with it.
    assert_eq!(ask(ADA, "find { id }"), ("null".to_owned(), vec![r#"["items",1,"x"]: not yours"#.to_owned()], vec!["load [1]".to_owned()]));
    for field in ["pureOfRequest", "batchOfRequest", "loadOfRequest { id }"] {
        let errors: Vec<String> = (0..3).map(|at| format!(r#"["items",{at},"x"]: not staff"#)).collect();
        assert_eq!(ask(ADA, field), (r#"{"items":[{"x":null},{"x":null},{"x":null}]}"#.to_owned(), errors, vec![]), "{field}");
        assert!(ask(STAFF, field).1.is_empty(), "{field}");
    }
}

/// A method that opens a subscription is not called if its rule says no.
#[test]
fn a_method_that_opens_a_subscription() {
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        fn a(&self) -> i32 {
            1
        }
    }
    #[derive(Object)]
    struct Subscription {
        #[graphql(skip)]
        of: i32,
    }
    fn open(subscription: &Subscription, viewer: &Viewer) -> Result<(), &'static str> {
        if viewer.id == subscription.of { Ok(()) } else { Err("not open") }
    }
    #[resolvers]
    impl Subscription {
        #[graphql(rule = staff)]
        fn of_request(&self, ran: &Ran) -> EventStream<Option<i32>> {
            ran.add("opened");
            EventStream::of([Some(1), Some(2)])
        }
        #[graphql(rule = open)]
        async fn of_object(&self, first: i32, ran: &Ran) -> Result<EventStream<i32>, String> {
            ran.add(format!("opened from {first}"));
            Ok(EventStream::of([first]))
        }
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    b.register::<Subscription>();
    let service = serve(built(b).serve().query(Query).subscription(Subscription { of: 1 }));
    let hear = |viewer: Viewer, document: &str| {
        let (context, ran) = context(viewer);
        let replies: Result<Vec<String>, String> = match block_on(service.subscribe(document, None, None, Request::new(&context))) {
            Ok(mut subscription) => Ok(std::iter::from_fn(|| block_on(subscription.next())).map(|reply| String::from_utf8(reply.to_json()).unwrap()).collect()),
            Err(refusal) => Err(refusal.errors.iter().map(|error| error.message()).collect()),
        };
        (replies, ran.take())
    };
    assert_eq!(hear(ADA, "subscription { ofRequest }"), (Err("not staff".to_owned()), vec![]));
    assert_eq!(hear(STAFF, "subscription { ofRequest }").0.unwrap(), [r#"{"data":{"ofRequest":1}}"#, r#"{"data":{"ofRequest":2}}"#]);
    assert_eq!(hear(STAFF, "subscription { ofObject(first: 5) }"), (Err("not open".to_owned()), vec![]));
    assert_eq!(hear(ADA, "subscription { ofObject(first: 5) }"), (Ok(vec![r#"{"data":{"ofObject":5}}"#.to_owned()]), vec!["opened from 5".to_owned()]));
}

/// A rule stands beside the other options of a field, in any order, and changes nothing of what they say.
#[test]
fn a_rule_among_other_options() {
    fn tag(name: &str) -> Directive {
        Directive::new("tag").argument("name", name)
    }
    #[derive(Object)]
    #[graphql(directives = tag("type"), rule = known, description = "A query.")]
    struct Query {
        #[graphql(rule = staff, name = "renamed", deprecated = "old", directives = [tag("a"), tag("b")])]
        member: i32,
    }
    #[resolvers]
    impl Query {
        /// With everything.
        #[graphql(directives = tag("method"), cost = 7, rule = [known, staff], name = "all", deprecated)]
        async fn method(&self, first: i32, #[graphql(default = 2, name = "next", directives = tag("argument"))] second: i32, viewer: &Viewer) -> Option<i32> {
            Some(first * 10 + second + viewer.id)
        }
    }
    let mut b = Schema::builder();
    b.register::<Query>();
    let string = data::TypeRef::new(data::TypeId::STRING);
    let mut definition = b.data().directive("tag").repeatable();
    for location in [data::DirectiveLocation::Object, data::DirectiveLocation::FieldDefinition, data::DirectiveLocation::ArgumentDefinition] {
        definition = definition.location(location);
    }
    definition.argument("name", string);
    let schema = built(b);
    assert_eq!(
        schema.definition().to_string(),
        r#"directive @tag(name: String) repeatable on OBJECT | FIELD_DEFINITION | ARGUMENT_DEFINITION

"""A query."""
type Query @tag(name: "type") {
  renamed: Int! @tag(name: "a") @tag(name: "b") @deprecated(reason: "old")
  """With everything."""
  all(first: Int!, next: Int! = 2 @tag(name: "argument")): Int @tag(name: "method") @deprecated(reason: "No longer supported")
}"#
    );
    assert_eq!(short(&schema), "Query: known\nQuery.renamed: known, staff\nQuery.all: known, known, staff\n");
    let service = serve(schema.serve().query(Query { member: 5 }));
    let response = answered(&service, &context(STAFF).0, "{ renamed all(first: 3) }");
    assert_eq!((String::from_utf8(response.data).unwrap(), response.spent), (r#"{"renamed":5,"all":32}"#.to_owned(), 7));
    let response = answered(&service, &context(ADA).0, "{ all(first: 3) }");
    assert_eq!((String::from_utf8(response.data).unwrap(), response.spent, &*response.errors[0].message), (r#"{"all":null}"#.to_owned(), 0, "not staff"));
}

// ---- How a rule is written --------------------------------------------------------------

mod permissions {
    use super::Viewer;

    pub fn staff(viewer: &Viewer) -> bool {
        viewer.staff
    }

    pub mod deep {
        pub fn at_most<const MOST: i32, const LEAST: i32>(viewer: &super::Viewer) -> bool {
            (LEAST..=MOST).contains(&viewer.id)
        }
    }
}

fn up_to(least: i32, most: i32) -> impl Fn(&Viewer) -> bool {
    move |viewer| (least..=most).contains(&viewer.id)
}

fn owned_by<T: Numbered>(row: &T, viewer: &Viewer) -> bool {
    row.number() == viewer.id
}

trait Numbered {
    fn number(&self) -> i32;
}

/// A rule is any expression that is a function: a path, one with parameters, a call, a closure, a method of
/// the type under its name or as `Self`. A comma between the bars of a closure is the closure's.
#[test]
fn every_kind_of_expression() {
    #[derive(Object)]
    struct Query {
        #[graphql(rule = permissions::staff)]
        path: Option<i32>,
        #[graphql(rule = self::permissions::deep::at_most::<0, 0>)]
        constants: Option<i32>,
        #[graphql(rule = up_to(0, 0))]
        call: Option<i32>,
        #[graphql(rule = |viewer: &Viewer| viewer.id == 0)]
        closure: Option<i32>,
        #[graphql(rule = |query: &Query, viewer: &Viewer| query.id == viewer.id, name = "closureOfTwo")]
        closure_of_two: Option<i32>,
        #[graphql(name = "closureThatMoves", rule = move |query: &Query, viewer: &Viewer| query.id == viewer.id)]
        closure_that_moves: Option<i32>,
        #[graphql(rule = [|query: &Query, viewer: &Viewer| query.id == viewer.id, move |viewer: &Viewer| viewer.id == 0 || viewer.staff, permissions::staff,])]
        closure_in_a_list: Option<i32>,
        #[graphql(rule = Self::is_own)]
        own: Option<i32>,
        #[graphql(rule = Query::is_own)]
        own_by_name: Option<i32>,
        #[graphql(rule = <Self>::is_open)]
        open: Option<i32>,
        #[graphql(rule = owned_by::<Self>)]
        generic_of_self: Option<i32>,
        #[graphql(rule = { fn here(viewer: &Viewer) -> bool { viewer.id == 0 } here })]
        block: Option<i32>,
        #[graphql(skip)]
        id: i32,
    }
    impl Query {
        fn is_own(&self, viewer: &Viewer) -> bool {
            self.id == viewer.id
        }
        fn is_open(viewer: &Viewer) -> bool {
            viewer.id == 0
        }
    }
    impl Numbered for Query {
        fn number(&self) -> i32 {
            self.id
        }
    }
    #[resolvers]
    impl Query {
        #[graphql(rule = Self::is_own)]
        fn method(&self) -> Option<i32> {
            Some(1)
        }
        #[graphql(rule = [Self::is_open, owned_by::<Self>])]
        async fn method_with_a_list(&self, by: i32) -> Option<i32> {
            Some(by)
        }
    }
    let one = Some(1);
    let root = Query {
        path: one,
        constants: one,
        call: one,
        closure: one,
        closure_of_two: one,
        closure_that_moves: one,
        closure_in_a_list: one,
        own: one,
        own_by_name: one,
        open: one,
        generic_of_self: one,
        block: one,
        id: 0,
    };
    let service = of(root);
    let query = service.schema().query_type();
    assert_eq!(query.fields().len(), 14);
    for field in query.fields() {
        let argument = if field.arguments().is_empty() { "" } else { "(by: 1)" };
        let document = format!("{{ x: {}{argument} }}", field.name());
        allowed(&service, STAFF, &document, r#"{"x":1}"#, &[]);
        denied(&service, ADA, &document, &[("not allowed", 3, r#"["x"]"#)], r#"{"x":null}"#, &[]);
    }
}

/// A bar that is an "or" divides nothing, and hides no comma: what follows is another option.
#[test]
fn bars_that_are_of_no_closure() {
    const ONE: i32 = 1;
    const TWO: i32 = 2;
    #[derive(Object)]
    struct Query;
    #[resolvers]
    impl Query {
        #[graphql(rule = |viewer: &Viewer| viewer.staff | (viewer.id == 1), name = "sum", cost = 3)]
        async fn a(
            &self,
            #[graphql(default = ONE | TWO, name = "b")] x: i32,
            #[graphql(default = false || true, name = "c")] y: bool,
            #[graphql(default = (|| 7)(), name = "d")] z: i32,
        ) -> String {
            format!("{x} {y} {z}")
        }
    }
    let service = of(Query);
    assert_eq!(service.schema().to_string(), "type Query {\n  sum(b: Int! = 3, c: Boolean! = true, d: Int! = 7): String!\n}");
    allowed(&service, ADA, "{ sum }", r#"{"sum":"3 true 7"}"#, &[]);
}

// ---- Interfaces -------------------------------------------------------------------------

/// On the enum it is a rule of the interface, and so of each of its types.
#[test]
fn an_interface() {
    #[derive(Object, Clone)]
    struct Cat {
        id: i32,
    }
    #[derive(Object, Clone)]
    #[graphql(rule = staff)]
    struct Dog {
        id: i32,
    }
    #[derive(Interface)]
    #[graphql(fields = ["id"], rule = [known, up_to(-9, 1), Self::is_shown], description = "What is kept.")]
    enum Pet<'a> {
        Cat(Cat),
        Dog(&'a Dog),
    }
    impl Pet<'_> {
        fn is_shown(viewer: &Viewer) -> bool {
            viewer.id != -2
        }
    }
    #[derive(Object)]
    struct Query {
        cat: Option<Cat>,
        #[graphql(skip)]
        dog: Dog,
    }
    #[resolvers]
    impl Query {
        fn pets(&self) -> Vec<Option<Pet<'_>>> {
            vec![self.cat.clone().map(Pet::Cat), Some(Pet::Dog(&self.dog))]
        }
    }
    let service = of(Query { cat: Some(Cat { id: 1 }), dog: Dog { id: 2 } });
    denied(&service, ADA, "{ cat { id } pets { __typename id } }", &[("not staff", 14, r#"["pets",1]"#)], r#"{"cat":{"id":1},"pets":[{"__typename":"Cat","id":1},null]}"#, &[]);
    denied(&service, NOBODY, "{ cat { id } pets { id } }", &[("not known", 3, r#"["cat"]"#), ("not known", 14, r#"["pets"]"#)], "null", &[]);
    denied(&service, Viewer { id: 2, staff: true }, "{ cat { id } }", &[("not allowed", 3, r#"["cat"]"#)], r#"{"cat":null}"#, &[]);
    let rules = rules_of::<Query>();
    assert!(rules.contains("\nDog: known, {{closure}}, is_shown, staff\n") && rules.contains("\nCat: known, {{closure}}, is_shown\nCat.id: known, {{closure}}, is_shown\n"), "{rules}");
}

// ---- Generic types ----------------------------------------------------------------------

#[derive(Object, Clone)]
struct Book {
    id: i32,
}

#[derive(Object, Clone)]
struct Note {
    id: i32,
}

impl Numbered for Book {
    fn number(&self) -> i32 {
        self.id
    }
}

impl Numbered for Note {
    fn number(&self) -> i32 {
        self.id + 10
    }
}

/// Each type that a generic one is used with has the rule for its own rows.
#[test]
fn a_generic_type() {
    #[derive(Object)]
    #[graphql(rule = Self::starts_with)]
    struct Page<T: ObjectType + Numbered> {
        #[graphql(rule = staff)]
        next: Option<i32>,
        #[graphql(rule = has_first::<T>)]
        items: Option<Vec<T>>,
    }
    impl<T: ObjectType + Numbered> Page<T> {
        fn starts_with(&self, viewer: &Viewer) -> Result<(), String> {
            match self.items.iter().flatten().next().map(T::number) {
                Some(number) if number > viewer.id && !viewer.staff => Err(format!("{number} is above {}", viewer.id)),
                _ => Ok(()),
            }
        }
    }
    fn has_first<T: ObjectType + Numbered>(page: &Page<T>) -> bool {
        page.items.iter().flatten().next().is_some()
    }
    #[resolvers]
    impl<T: ObjectType + Numbered> Page<T> {
        #[graphql(rule = Page::<T>::starts_with)]
        fn first(&self, #[graphql(default = 0)] skip: i32) -> Option<&T> {
            self.items.iter().flatten().nth(skip as usize)
        }
        #[graphql(rule = [Self::starts_with, staff])]
        async fn sizes(all: Vec<&Self>) -> Vec<Option<i32>> {
            all.iter().map(|page| page.items.as_ref().map(|items| items.len() as i32)).collect()
        }
    }
    #[derive(Object)]
    struct Query {
        books: Option<Page<Book>>,
        notes: Option<Page<Note>>,
        none: Option<Page<Note>>,
    }
    let query = Query {
        books: Some(Page { next: Some(2), items: Some(vec![Book { id: 1 }]) }),
        notes: Some(Page { next: Some(2), items: Some(vec![Note { id: 1 }]) }),
        none: Some(Page { next: None, items: Some(vec![]) }),
    };
    let service = of(query);
    denied(
        &service,
        ADA,
        "{ books { next items { id } first { id } } notes { __typename } }",
        &[("not staff", 11, r#"["books","next"]"#), ("11 is above 1", 44, r#"["notes"]"#)],
        r#"{"books":{"next":null,"items":[{"id":1}],"first":{"id":1}},"notes":null}"#,
        &[],
    );
    denied(
        &service,
        ADA,
        "{ books { sizes } none { items { id } } }",
        &[("not staff", 11, r#"["books","sizes"]"#), ("not allowed", 26, r#"["none","items"]"#)],
        r#"{"books":{"sizes":null},"none":{"items":null}}"#,
        &[],
    );
    allowed(&service, STAFF, "{ notes { __typename sizes items { id } } }", r#"{"notes":{"__typename":"NotePage","sizes":1,"items":[{"id":1}]}}"#, &[]);
}

// ---- Macros -----------------------------------------------------------------------------

/// What a `macro_rules!` passes on is the rule that it was given, in whatever form.
#[test]
fn rules_that_a_macro_passes_on() {
    macro_rules! object {
        ($name:ident, $type_rule:path, $one:expr, $whole:expr, [$($rule:expr),*], $($tokens:tt)*) => {
            #[derive(Object)]
            #[graphql(rule = $type_rule)]
            struct $name {
                #[graphql(rule = $one)]
                one: Option<i32>,
                #[graphql(rule = [$($rule),*])]
                list: Option<i32>,
                #[graphql(rule = $($tokens)*)]
                tokens: Option<i32>,
                // A list that is given as one expression is a list all the same.
                #[graphql(rule = $whole)]
                whole: Option<i32>,
            }
            #[resolvers]
            impl $name {
                #[graphql(rule = $one)]
                fn method(&self) -> Option<i32> {
                    self.one
                }
                #[graphql(rule = [$($rule,)*])]
                fn listed(&self, by: i32) -> Option<i32> {
                    self.one.map(|one| one * by)
                }
            }
        };
    }
    object!(Query, known, |viewer: &Viewer| viewer.staff, [known, staff], [staff, |_: &Query, viewer: &Viewer| viewer.staff], [known, staff]);
    let query = || Query { one: Some(1), list: Some(1), tokens: Some(1), whole: Some(1) };
    assert_eq!(
        rules_of::<Query>(),
        "Query: known\nQuery.one: known, {{closure}}\nQuery.list: known, staff, {{closure}}\nQuery.tokens: known, known, staff\nQuery.whole: known, known, staff\nQuery.method: known, {{closure}}\nQuery.listed: known, staff, {{closure}}\n"
    );
    let service = of(query());
    for field in ["one", "list", "tokens", "whole", "method", "listed(by: 1)"] {
        allowed(&service, STAFF, &format!("{{ x: {field} }}"), r#"{"x":1}"#, &[]);
        let response = answered(&service, &context(ADA).0, &format!("{{ x: {field} }}"));
        assert_eq!((response.data, response.errors[0].kind), (br#"{"x":null}"#.to_vec(), ErrorKind::Denied), "{field}");
    }
}

/// A block that a macro writes as an item it was given.
#[test]
fn a_rule_in_an_item_that_a_macro_passes_on() {
    macro_rules! items {
        ($($item:item)*) => { $($item)* };
    }
    items! {
        #[derive(Object)]
        #[graphql(rule = known)]
        struct Query {
            #[graphql(rule = [staff, known])]
            a: Option<i32>,
        }
        #[resolvers]
        impl Query {
            #[graphql(rule = staff)]
            fn b(&self) -> Option<i32> { self.a }
        }
    }
    let service = of(Query { a: Some(1) });
    denied(&service, ADA, "{ a b }", &[("not staff", 3, r#"["a"]"#), ("not staff", 5, r#"["b"]"#)], r#"{"a":null,"b":null}"#, &[]);
    allowed(&service, STAFF, "{ a b }", r#"{"a":1,"b":1}"#, &[]);
}

// ---- Two roles of one type ----------------------------------------------------------------

/// A type may be both the row and a context value: a user who asks about users. Whether its first parameter
/// is the object cannot be seen then, so a rule says its form. The easier way is a type of its own for the
/// one who asks, which is no row.
#[test]
fn a_type_that_is_a_row_and_a_context_value() {
    struct User {
        id: i32,
    }
    impl Resource for User {}
    fn same(user: &User, me: &User) -> bool {
        user.id == me.id
    }
    fn first(me: &User) -> bool {
        me.id == 1
    }
    let users = |say: fn(FieldBuilder<'_, User>)| {
        let mut b = Schema::builder();
        let (query, user) = (b.object::<Vec<User>>("Query"), b.object::<User>("User"));
        b.field(query, "users", user.list(), by_ref(|users: &Vec<User>| users));
        say(b.field(user, "id", INT, |user: &User| user.id));
        let service = service(b, vec![User { id: 1 }, User { id: 2 }]);
        [1, 2].map(|id| String::from_utf8(answered(&service, &Context::new().with(User { id }), "{ users { id } }").data).unwrap())
    };
    let (one, two, both, none) = (r#"{"users":[{"id":1},{"id":null}]}"#, r#"{"users":[{"id":null},{"id":2}]}"#, r#"{"users":[{"id":1},{"id":2}]}"#, r#"{"users":[{"id":null},{"id":null}]}"#);
    assert_eq!(users(|field| _ = field.rule::<rule::form::OfObject<(&User,)>>(same)), [one, two]);
    assert_eq!(users(|field| _ = field.rule::<rule::form::OfRequest<(&User, &User)>>(same)), [both, both]);
    assert_eq!(users(|field| _ = field.rule::<rule::form::OfObject<()>>(first)), [one, one]);
    assert_eq!(users(|field| _ = field.rule::<rule::form::OfRequest<(&User,)>>(first)), [both, none]);
}
