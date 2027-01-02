//! Fields of a schema that the types refuse: a resolver that does not answer the field it is
//! given for, and an argument of a type that no value can be given for.
//!
//! Each case is a program of its own, checked by `cargo` in a crate that this test writes
//! under the target directory. The crate has a target directory of its own too, which the
//! cases share: what they depend on is built once.

use std::path::Path;
use std::process::{Command, Output};
use std::{env, fs};

/// What every case starts with.
const BEFORE: &str = r#"
#![allow(dead_code)]
use manifold::*;

struct Query { user: User, users: Vec<User> }
struct User { id: i64 }
struct Post { id: i64 }
struct Shape { object: ObjectId }

impl Typed for Shape {
    fn object(&self) -> ObjectId { self.object }
}

impl ObjectType for User {
    const NAME: &'static str = "User";
    fn fields(_: &mut SchemaBuilder, _: Type<Object<User>>) {}
}

impl OutputType for User {
    type Kind = Object<User>;
    fn ty(schema: &mut SchemaBuilder) -> Type<Object<User>> { object_type::<User>(schema) }
}

struct Count(std::sync::Mutex<i32>);
impl Resource for Count {}

async fn later() {}

struct Names;
impl Loader for Names {
    type Key = i32;
    type Value = String;
    async fn load(&self, _: &[i32]) -> Vec<Loaded<String>> { vec![] }
}

struct Users;
impl Loader for Users {
    type Key = i32;
    type Value = Vec<User>;
    async fn load(&self, _: &[i32]) -> Vec<Loaded<Vec<User>>> { vec![] }
}

struct Posts;
impl Loader for Posts {
    type Key = i32;
    type Value = Post;
    async fn load(&self, _: &[i32]) -> Vec<Loaded<Post>> { vec![] }
}

fn one(query: &Query) -> &User { &query.user }
fn all(query: &Query) -> &[User] { &query.users }
fn each(query: &Query) -> Vec<&User> { query.users.iter().collect() }

fn main() {
    let mut b = Schema::builder();
    let (query, user, post) = (b.object::<Query>("Query"), b.object::<User>("User"), b.object::<Post>("Post"));
    let (node, shape, found) = (b.interface("Node"), b.interface_of::<Shape>("Shape"), b.union("Found"));
    let _ = (query, user, post, node, shape, found);
"#;

/// Lines that do compile, so that a case fails for what is wrong with it alone.
const RIGHT: &str = r#"
    b.field(user, "id", ID, |user: &User| user.id);
    b.field(query, "one", user, one);
    b.field(query, "all", user.list(), all).argument("n", INT.list());
    b.field(query, "each", user.non_null().list().non_null(), each);
    b.field(query, "nested", user.list().list(), |_: &Query| Vec::<Vec<&User>>::new());
    b.field(query, "node", node, one);
    b.field(query, "nodes", node.list(), each);
    b.field(query, "pointer", node, |_: &Query| None::<std::sync::Arc<User>>);
    b.field(query, "other", node, |_: &Query| None::<engine::Object<'_>>);
    b.field(query, "others", node.list(), |_: &Query| Vec::<engine::Object<'_>>::new());
    b.declare(node, "id", ID);
    b.member(found, user).member(found, post).implement(user, node).implement(node, node);
    b.field(query, "boxed", user, |_: &Query| None::<Box<User>>);
    b.field(query, "shared", user.list(), |_: &Query| Vec::<std::sync::Arc<User>>::new());
    b.field(query, "name", STRING, |_: &Query, names: Lookup<Names>| names.load(1));
    b.field(query, "users", user.list(), |_: &Query, users: Lookup<Users>| users.load(1));
    b.field(query, "post", post, |_: &Query, posts: Lookup<Posts>| posts.load(1));
    b.field(query, "nameOfOne", STRING.non_null(), |_: &Query, names: Lookup<Names>| names.find(1));
    b.field(query, "usersOfOne", user.list(), |query: &Query, users: Lookup<Users>| if query.users.is_empty() { users.none().into() } else { users.find(1) });
    #[derive(Object)] struct Page { id: i32 }
    #[resolvers] impl Page {
        async fn name(&self, n: i32, count: &Count) -> i32 { let now = { *count.0.lock().unwrap() }; later().await; now + n }
        async fn names(pages: Vec<&Self>, count: &Count) -> Vec<i32> { later().await; vec![*count.0.lock().unwrap(); pages.len()] }
    }
    b.subscribe(query, "events", user, |_: &Query| EventStream::of([User { id: 1 }]));
    b.subscribe(query, "eventsOfLists", user.list(), async |_: &Query| Ok::<_, String>(EventStream::of([vec![User { id: 1 }]])));
    b.subscribe(query, "eventsOfNodes", node, |_: &Query| EventStream::of([Some(User { id: 1 })]));
"#;

/// What is said of a future that holds a lock while it waits.
const HELD: [&str; 4] = [
    "future cannot be sent between threads safely",
    "future returned by `name` is not `Send`",
    "MutexGuard<'_, i32>` which is not `Send`",
    "await occurs here, with `held` maybe used later",
];

/// What a load is, as every error of a field of `Query` says it.
const A_LOAD: &str = "a load, `fn(&Query, ..) -> Load<L>` or `-> Find<L>`, resolves a field that a function which returns `&L::Value` does";

/// A name, the lines that are wrong, and what the error has to say.
const WRONG: [(&str, &str, &[&str]); 51] = [
    ("rows_of_another_type", r#"b.field(post, "id", ID, |user: &User| user.id);"#, &["this does not resolve a field of `Post` declared as `Leaf`"]),
    ("a_leaf_for_an_object", r#"b.field(query, "user", user, |query: &Query| query.user.id);"#, &["this does not resolve a field of `Query` declared as `Object<User>`"]),
    ("an_object_for_a_leaf", r#"b.field(query, "user", INT, one);"#, &["this does not resolve a field of `Query` declared as `Leaf`"]),
    ("a_list_for_an_object", r#"b.field(query, "user", user, all);"#, &["this does not resolve a field of `Query` declared as `Object<User>`"]),
    ("an_object_for_a_list", r#"b.field(query, "users", user.list(), one);"#, &["this does not resolve a field of `Query` declared as `List<Object<User>>`"]),
    ("a_list_for_a_list_of_lists", r#"b.field(query, "users", user.list().list(), each);"#, &["this does not resolve a field of `Query` declared as `List<List<Object<User>>>`"]),
    ("objects_of_another_type", r#"b.field(query, "post", post, one);"#, &["this does not resolve a field of `Query` declared as `Object<Post>`"]),
    ("a_row_that_an_interface_does_not_have", r#"b.field(query, "shape", shape, one);"#, &["this does not resolve a field of `Query` declared as `OneOf<Shape>`"]),
    ("a_list_for_a_member", r#"b.field(query, "node", node, each);"#, &["this does not resolve a field of `Query` declared as `Member`"]),
    ("an_argument_of_an_object_type", r#"b.field(query, "one", user, one).argument("x", user);"#, &["Object<User>", "InputKind"]),
    ("a_resolver_on_an_interface", r#"b.field(node, "id", ID, |user: &User| user.id);"#, &["mismatched types", "Member"]),
    ("a_union_in_a_union", r#"b.member(found, found);"#, &["mismatched types", "Object<_>", "Member"]),
    ("a_list_in_a_union", r#"b.member(found, user.list());"#, &["mismatched types", "List<Object<User>>"]),
    ("a_member_of_an_object_type", r#"b.member(user, post);"#, &["Object<User>", "Declares"]),
    ("an_object_type_implemented", r#"b.implement(user, post);"#, &["Object<Post>", "Declares"]),
    ("a_pointer_to_another_type", r#"b.field(query, "user", user, |_: &Query| None::<Box<Post>>);"#, &["this does not resolve a field of `Query` declared as `Object<User>`"]),
    ("pointers_for_an_object", r#"b.field(query, "user", user, |_: &Query| Vec::<Box<User>>::new());"#, &["this does not resolve a field of `Query` declared as `Object<User>`"]),
    (
        "a_pointer_to_a_row_that_does_not_say_what_it_is",
        r#"b.field(query, "node", node, |_: &Query| None::<std::sync::Arc<Post>>);"#,
        &["this does not resolve a field of `Query` declared as `Member`"],
    ),
    (
        "a_load_of_no_type",
        r#"struct Opaque; struct Opaques; impl Loader for Opaques { type Key = i32; type Value = Opaque; async fn load(&self, _: &[i32]) -> Vec<Loaded<Opaque>> { vec![] } }
#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Opaques>) -> Load<Opaques> { all.load(self.id) } }"#,
        &["`Opaque` has no GraphQL type as the result of a field", "Opaques>` to implement `OutputType`"],
    ),
    (
        "a_load_of_leaves_for_an_object",
        r#"b.field(query, "user", user, |_: &Query, names: Lookup<Names>| names.load(1));"#,
        &["this does not resolve a field of `Query` declared as `Object<User>`", A_LOAD],
    ),
    ("a_load_of_objects_for_a_leaf", r#"b.field(query, "user", STRING, |_: &Query, users: Lookup<Users>| users.load(1));"#, &["this does not resolve a field of `Query` declared as `Leaf`"]),
    (
        "a_load_of_a_list_for_an_object",
        r#"b.field(query, "user", user, |_: &Query, users: Lookup<Users>| users.load(1));"#,
        &["this does not resolve a field of `Query` declared as `Object<User>`"],
    ),
    (
        "a_load_of_rows_that_do_not_say_what_they_are",
        r#"b.field(query, "node", node, |_: &Query, posts: Lookup<Posts>| posts.load(1));"#,
        &["this does not resolve a field of `Query` declared as `Member`", "`Object::from(&row)`"],
    ),
    (
        "a_find_of_leaves_for_an_object",
        r#"b.field(query, "user", user, |_: &Query, names: Lookup<Names>| names.find(1));"#,
        &["this does not resolve a field of `Query` declared as `Object<User>`", A_LOAD],
    ),
    (
        "a_find_of_objects_for_a_leaf",
        r#"b.field(query, "user", STRING, |_: &Query, users: Lookup<Users>| users.find(1));"#,
        &["this does not resolve a field of `Query` declared as `Leaf`", A_LOAD],
    ),
    (
        "a_find_of_no_type",
        r#"struct Opaque; struct Opaques; impl Loader for Opaques { type Key = i32; type Value = Opaque; async fn load(&self, _: &[i32]) -> Vec<Loaded<Opaque>> { vec![] } }
#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Opaques>) -> Find<Opaques> { all.find(self.id) } }"#,
        &["`Opaque` has no GraphQL type as the result of a field", "Find<Opaques>` to implement `OutputType`"],
    ),
    // One is made the other where it says less, and the compiler knows how.
    (
        "a_load_where_a_find_is_promised",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Names>) -> Find<Names> { all.load(self.id) } }"#,
        &["expected `Find<Names>`, found `Load<Names>`", "all.load(self.id).into()"],
    ),
    (
        "a_find_where_a_load_is_returned",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Names>) -> Load<Names> { all.find(self.id) } }"#,
        &["expected `Load<Names>`, found `Find<Names>`"],
    ),
    // What returns neither is no resolver. What a load would have to be is not said.
    (
        "a_lookup_that_is_returned",
        r#"b.field(query, "name", STRING, |_: &Query, names: Lookup<Names>| names);"#,
        &["this does not resolve a field of `Query` declared as `Leaf`", "not a resolver for this field", A_LOAD],
    ),
    (
        "an_option_of_a_load",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Names>) -> Option<Load<Names>> { Some(all.load(self.id)) } }"#,
        &["this does not resolve a field of `Page` declared as `Leaf`", "not a resolver for this field", "a load, `fn(&Page, ..) -> Load<L>` or `-> Find<L>`, resolves a field"],
    ),
    (
        "an_option_of_a_find",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { fn name(&self, all: Lookup<Names>) -> Option<Find<Names>> { Some(all.find(self.id)) } }"#,
        &["this does not resolve a field of `Page` declared as `Leaf`", "not a resolver for this field", "a load, `fn(&Page, ..) -> Load<L>` or `-> Find<L>`, resolves a field"],
    ),
    // The compiler names what a future holds over an `.await`, where it is held and where it waits.
    (
        "a_lock_held_over_an_await",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { async fn name(&self, count: &Count) -> i32 { let held = count.0.lock().unwrap(); later().await; *held } }"#,
        &HELD,
    ),
    (
        "a_lock_held_by_a_batch",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { async fn name(pages: Vec<&Self>, count: &Count) -> Vec<i32> { let held = count.0.lock().unwrap(); later().await; vec![*held; pages.len()] } }"#,
        &HELD,
    ),
    (
        "a_lock_held_by_a_method_with_an_argument",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { async fn name(&self, n: i32, count: &Count) -> i32 { let held = count.0.lock().unwrap(); later().await; *held + n } }"#,
        &HELD,
    ),
    (
        "a_lock_held_by_a_batch_with_an_argument",
        r#"#[derive(Object)] struct Page { id: i32 }
#[resolvers] impl Page { async fn name(pages: Vec<&Self>, count: &Count, n: i32) -> Vec<i32> { let held = count.0.lock().unwrap(); later().await; vec![*held + n; pages.len()] } }"#,
        &HELD,
    ),
    (
        "a_lock_held_by_a_method_of_a_type_with_a_parameter",
        r#"#[derive(Object)] struct Page<T: ObjectType> { items: Vec<T> }
#[resolvers] impl<T: ObjectType> Page<T> { async fn name(&self, n: i32, count: &Count) -> i32 { let held = count.0.lock().unwrap(); later().await; *held + n } }"#,
        &HELD,
    ),
    (
        "a_lock_held_by_a_batch_of_a_type_with_a_parameter",
        r#"#[derive(Object)] struct Page<T: ObjectType> { items: Vec<T> }
#[resolvers] impl<T: ObjectType> Page<T> { async fn name(pages: Vec<&Self>, count: &Count) -> Vec<i32> { let held = count.0.lock().unwrap(); later().await; vec![*held; pages.len()] } }"#,
        &HELD,
    ),
    (
        "an_input_object_by_reference",
        r#"#[derive(Object)] struct Page { id: i32 }
#[derive(InputObject, Clone)] struct Wanted { x: i32 }
#[resolvers] impl Page { fn name(&self, filter: &Wanted) -> i32 { filter.x } }"#,
        &["`Wanted` is not a context value", "if it is an argument, an input object say, take it by value: `Wanted` and not `&Wanted`"],
    ),
    (
        "a_pointer_in_a_value_of_a_union",
        r#"#[derive(Object)] struct Page { id: i32 }
#[derive(Union)] enum Found<'a> { Page(&'a Box<Page>) }"#,
        &[
            "`&'a Box<Page>` is not a row of an object type",
            "a value of a union or an interface holds a row by reference or by value: `User(&'a User)`, `Post(Post)`",
            "a row that is shared or boxed is held as it is: `User(Arc<User>)`, `Post(Box<Post>)`",
        ],
    ),
    (
        "an_rc_in_a_value_of_a_union",
        r#"#[derive(Object)] struct Page { id: i32 }
#[derive(Union)] enum Found { Page(std::rc::Rc<Page>) }"#,
        &["`Rc<Page>` is not a row of an object type", "a row that is shared or boxed is held as it is: `User(Arc<User>)`, `Post(Box<Post>)`"],
    ),
    // `Post` is declared by hand here, and does not say what it is the rows of.
    (
        "a_row_that_does_not_say_what_it_is",
        r#"b.field(query, "node", node, |_: &Query| None::<&Post>);"#,
        &["this does not resolve a field of `Query` declared as `Member`", "not a resolver for this field", "`Object::from(&row)`"],
    ),
    (
        "rows_that_do_not_say_what_they_are",
        r#"b.field(query, "nodes", node.list(), |_: &Query| Vec::<&Post>::new());"#,
        &["this does not resolve a field of `Query` declared as `List<Member>`"],
    ),
    ("a_row_by_value_that_does_not_say_what_it_is", r#"b.field(query, "node", node, |_: &Query| Post { id: 1 });"#, &["this does not resolve a field of `Query` declared as `Member`"]),
    (
        "events_of_another_type",
        r#"b.subscribe(query, "x", post, |_: &Query| EventStream::of([User { id: 1 }]));"#,
        &["&'e User: Yielded<Object<Post>, _>` is not satisfied", "SchemaBuilder::subscribe"],
    ),
    ("a_leaf_as_an_event_of_an_object", r#"b.subscribe(query, "x", user, |_: &Query| EventStream::of([1]));"#, &["Yielded<Object<User>, _>` is not satisfied"]),
    ("an_object_as_an_event_of_a_leaf", r#"b.subscribe(query, "x", INT, |_: &Query| EventStream::of([User { id: 1 }]));"#, &["the trait bound `User: OutputRef` is not satisfied"]),
    (
        "one_object_as_an_event_of_a_list",
        r#"b.subscribe(query, "x", user.list(), |_: &Query| EventStream::of([User { id: 1 }]));"#,
        &["&'e User: Yielded<List<Object<User>>, _>` is not satisfied"],
    ),
    (
        "an_opener_of_another_type",
        r#"b.subscribe(query, "x", INT, |_: &Post| EventStream::of([1]));"#,
        &[
            "this does not open a subscription to a field of `Query` declared as `Leaf`",
            "not a resolver of a subscription's field",
            "or a `Result` of the stream, where a `&T` is what resolves the field",
        ],
    ),
    ("an_opener_that_returns_no_stream", r#"b.subscribe(query, "x", INT, |_: &Query| 1);"#, &["this does not open a subscription to a field of `Query` declared as `Leaf`"]),
    ("a_stream_that_resolves_a_field", r#"b.field(query, "x", INT, |_: &Query| EventStream::of([1]));"#, &["this does not resolve a field of `Query` declared as `Leaf`"]),
    ("an_object_type_declared_on", r#"b.declare(user, "id", ID);"#, &["Object<User>", "Declares"]),
];

/// Has `cargo` `check` or `build` the program `name` of the crate at `root`.
fn compile(cargo: &str, how: &str, root: &Path, name: &str) -> Output {
    let mut command = Command::new(cargo);
    command.args([how, "--quiet", "--offline", "--color", "never", "--bin", name]);
    command.current_dir(root).env("CARGO_TARGET_DIR", root.join("target"));
    command.output().expect("`cargo` ran before")
}

/// Checks programs that start with `before`, in a crate `name` of their own for which the
/// library has `features`: the one that goes on with `right` compiles, and each of `wrong` does
/// not, and says what it is to say. `how` is `check`, or `build` for what is wrong only where code
/// is made of it.
fn refuses(how: &str, name: &str, features: &[&str], before: &str, right: &str, wrong: &[(&str, &str, &[&str])]) {
    refuses_with(how, name, features, "", before, right, wrong);
}

/// The same for programs that depend on other crates too: the lines of `dependencies`.
fn refuses_with(how: &str, name: &str, features: &[&str], dependencies: &str, before: &str, right: &str, wrong: &[(&str, &str, &[&str])]) {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    if !Command::new(&cargo).arg("--version").output().is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: `{cargo}` does not run here, and this test has it check programs");
        return;
    }
    let library = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let programs = root.join("src/bin");
    // Programs of an earlier version of this test are not to be found by `cargo`.
    let _ = fs::remove_dir_all(&programs);
    fs::create_dir_all(&programs).unwrap();
    let manifest = format!(
        "[package]\nname = \"cases\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nmanifold = {{ path = {library:?}, features = {features:?} }}\n{dependencies}\n[workspace]\n"
    );
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    // The versions this test itself was built with, which are there without a network.
    if let Ok(lock) = fs::read(library.join("../../Cargo.lock")) {
        fs::write(root.join("Cargo.lock"), lock).unwrap();
    }
    let write = |name: &str, lines: &str| fs::write(programs.join(format!("{name}.rs")), format!("{before}{lines}\n}}\n")).unwrap();
    write("right", right);
    for (name, lines, _) in wrong {
        write(name, lines);
    }

    let output = compile(&cargo, how, &root, "right");
    assert!(output.status.success(), "what is right does not compile:\n{}", String::from_utf8_lossy(&output.stderr));
    let mut problems = Vec::new();
    for (name, lines, said) in wrong {
        let output = compile(&cargo, how, &root, name);
        // Whether the compiler writes the path of a type depends on what else has its name.
        let errors = String::from_utf8_lossy(&output.stderr).replace("manifold::", "");
        if output.status.success() {
            problems.push(format!("`{name}` compiles: {lines}"));
        } else if let Some(missing) = said.iter().find(|said| !errors.contains(**said)) {
            problems.push(format!("the error of `{name}` does not say `{missing}`:\n{errors}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn what_does_not_fit_does_not_compile() {
    refuses("check", "does_not_compile", &[], BEFORE, RIGHT, &WRONG);
}

/// A loader that takes no key at all could load nothing, and a request would ask it for ever. The
/// compiler looks at that when it makes the code that calls it.
#[test]
fn a_loader_that_takes_no_keys_does_not_compile() {
    const BEFORE: &str = r#"
use manifold::*;

#[derive(Object)] struct Query { id: i32 }

struct Few<const MOST: usize>;
impl<const MOST: usize> Loader for Few<MOST> {
    type Key = i32;
    type Value = i32;
    const MOST: usize = MOST;
    async fn load(&self, keys: &[i32]) -> Vec<Loaded<i32>> { keys.iter().map(|key| Loaded::Found(*key)).collect() }
}

fn main() {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
"#;
    const RIGHT: &str = r#"
    b.field(query, "one", INT, |query: &Query, few: Lookup<Few<1>>| few.load(query.id));
    b.field(query, "all", INT, |query: &Query, few: Lookup<Few<{ usize::MAX }>>| few.find(query.id));
    b.field(query, "awaited", BOOLEAN, async |query: &Query, few: Lookup<'_, Few<1>>| few.get(query.id).await.is_ok());"#;
    const SAID: &[&str] = &["a loader takes at least one key in a call: `MOST` is 0", "Queue<Few<0>>"];
    const WRONG: [(&str, &str, &[&str]); 3] = [
        ("a_load_of_no_keys", r#"b.field(query, "none", INT, |query: &Query, few: Lookup<Few<0>>| few.load(query.id));"#, SAID),
        ("a_find_of_no_keys", r#"b.field(query, "none", INT, |query: &Query, few: Lookup<Few<0>>| few.find(query.id));"#, SAID),
        ("a_get_of_no_keys", r#"b.field(query, "none", BOOLEAN, async |query: &Query, few: Lookup<'_, Few<0>>| few.get(query.id).await.is_ok());"#, SAID),
    ];
    refuses("build", "takes_no_keys", &[], BEFORE, RIGHT, &WRONG);
}

/// What a type of another crate is asked for, if it is no scalar: because the feature is not on, as that of
/// `uuid` is not here, or because its values do not say which moment they are.
#[test]
fn types_that_are_no_scalars_do_not_compile() {
    const DEPENDENCIES: &str = "chrono = { version = \"0.4\", default-features = false }\nuuid = { version = \"1\", default-features = false }\n";
    const BEFORE: &str = r#"
#![allow(dead_code, unused_imports)]
use chrono::{DateTime, NaiveDateTime, Utc};
use manifold::*;
use std::time::{Duration, SystemTime};
use uuid::Uuid;

fn main() {
    let mut b = Schema::builder();
"#;
    const RIGHT: &str = r#"
    #[derive(Object)] struct Query { at: DateTime<Utc>, #[graphql(skip)] local: NaiveDateTime, #[graphql(skip)] id: Uuid }
    #[resolvers] impl Query {
        fn wait(&self, #[graphql(default = "PT1S")] long: Duration) -> Duration { long }
        fn local(&self) -> DateTime<Utc> { self.local.and_utc() }
        fn id(&self) -> String { self.id.to_string() }
    }
    b.register_scalar_as::<DateTime<Utc>>("DateTime");
    b.register::<Query>();"#;
    const FEATURE: &str = "a type of `chrono`, `jiff`, `rust_decimal`, `time`, `url` or `uuid` is a scalar with the feature of `manifold` that has the crate's name";
    const WRONG: [(&str, &str, &[&str]); 7] = [
        ("a_field_of_a_crate_without_its_feature", "#[derive(Object)] struct Query { id: Uuid }", &["`Uuid` has no GraphQL type as the result of a field", FEATURE]),
        (
            "an_argument_of_a_crate_without_its_feature",
            "#[derive(Object)] struct Query; #[resolvers] impl Query { fn find(&self, id: Uuid) -> bool { id.is_nil() } }",
            &["`Uuid` has no GraphQL type as an argument", FEATURE],
        ),
        (
            "a_field_that_is_a_local_time",
            "#[derive(Object)] struct Query { at: NaiveDateTime }",
            &["`NaiveDateTime` has no GraphQL type as the result of a field", "a local time is given its offset first"],
        ),
        ("an_argument_that_is_a_local_time", "#[derive(InputObject, Clone)] struct Since { at: Option<NaiveDateTime> }", &["`NaiveDateTime` has no GraphQL type as an argument"]),
        ("a_time_of_the_system", "#[derive(Object)] struct Query { at: SystemTime }", &["`SystemTime` has no GraphQL type as the result of a field"]),
        (
            "a_default_that_is_no_text",
            "#[derive(Object)] struct Query; #[resolvers] impl Query { fn wait(&self, #[graphql(default = Duration::ZERO)] long: Duration) -> Duration { long } }",
            &["`Value: From<Duration>` is not satisfied"],
        ),
        ("a_name_for_what_is_no_scalar", r#"b.register_scalar_as::<String>("Text");"#, &["String: ScalarType` is not satisfied"]),
    ];
    refuses_with("check", "is_no_scalar", &["chrono"], DEPENDENCIES, BEFORE, RIGHT, &WRONG);
}

/// What an entity of a subgraph is found or made as.
#[cfg(feature = "federation")]
mod federation {
    /// A subgraph, which every case adds an entity to.
    const BEFORE: &str = r#"
#![allow(dead_code)]
use std::sync::Arc;
use manifold::federation::*;
use manifold::*;

#[derive(Object)] struct Query { ok: i32 }
#[derive(Object)] struct User { id: Id }
#[derive(Object)] struct Post { id: Id }
#[derive(Interface)] #[graphql(fields = ["id"])] enum Node { User(User), Post(Arc<Post>) }
#[derive(Union)] enum Found { User(User), Post(Arc<Post>) }
struct Unknown { id: Id }

struct By<T>(T);
impl<T: Send + Sync + 'static> Loader for By<T> {
    type Key = Id;
    type Value = T;
    async fn load(&self, ids: &[Id]) -> Vec<Loaded<T>> { ids.iter().map(|_| Loaded::Missing).collect() }
}

fn user(id: Id) -> User { User { id } }

fn main() {
    let mut b = Schema::builder();
    let query = b.register::<Query>();
    let subgraph = Subgraph::builder();
"#;

    const RIGHT: &str = r#"
    let outside = 1;
    let subgraph = subgraph.entity::<By<User>>("id", |user| user.read("id"));
    let subgraph = subgraph.entity::<By<Arc<Post>>>("id", |post| { let id: Id = post.read("id")?; Ok(id) });
    let subgraph = subgraph.entity::<By<Box<Post>>>("id", move |post| if outside == 1 { post.read("id") } else { Err("no".into()) });
    let subgraph = subgraph.entity::<By<Node>>("id", |node| node.within("id")?.read("id"));
    let subgraph = subgraph.extension("id", |given| Ok(user(given.read("id")?)));
    let subgraph = subgraph.extension("id", |given| Ok(Arc::new(user(given.read("id")?))));
    let subgraph = subgraph.extension("id", |given| Ok(Box::new(user(given.read("id")?))));
    let subgraph = subgraph.extension("id", |given| Ok(Node::User(user(given.read("id")?))));
    let _ = subgraph.build(b, query);"#;

    /// What is said of anything else than one object.
    const KINDS: &str = "one object is a row of an object type, `User` or `Arc<User>`, or a value of an enum that derives `Interface`";
    const MISSING: &str = "no `Option` is needed: what a loader does not find is `Loaded::Missing`, and an `extension` makes an object of whatever the router sends";

    const WRONG: [(&str, &str, &[&str]); 13] = [
        ("a_list", r#"subgraph.entity::<By<Vec<User>>>("id", |user| user.read("id"));"#, &["`Vec<User>` is not one object of an entity", KINDS]),
        ("an_option", r#"subgraph.entity::<By<Option<User>>>("id", |user| user.read("id"));"#, &["`Option<User>` is not one object of an entity", KINDS, MISSING]),
        ("a_union", r#"subgraph.entity::<By<Found>>("id", |found| found.read("id"));"#, &["the trait bound `Found: InterfaceType` is not satisfied"]),
        ("a_scalar", r#"subgraph.entity::<By<bool>>("id", |flag| flag.read("id"));"#, &["`bool` is not one object of an entity", KINDS]),
        ("a_row_of_no_type", r#"subgraph.entity::<By<Unknown>>("id", |unknown| unknown.read("id"));"#, &["`Unknown` has no GraphQL type as the result of a field"]),
        ("no_loader", r#"subgraph.entity::<User>("id", |user| user.read("id"));"#, &["the trait bound `User: Loader` is not satisfied"]),
        (
            "a_key_of_another_type",
            r#"subgraph.entity::<By<User>>("id", |user| user.read::<i32>("id"));"#,
            &["mismatched types", "expected `Result<Id, Failure>`, found `Result<i32, Failure>`"],
        ),
        ("a_list_made", r#"subgraph.extension("id", |given| Ok(vec![user(given.read("id")?)]));"#, &["`Vec<User>` is not one object of an entity", KINDS]),
        ("an_option_made", r#"subgraph.extension("id", |given| Ok(Some(user(given.read("id")?))));"#, &["`Option<User>` is not one object of an entity", KINDS]),
        ("a_union_made", r#"subgraph.extension("id", |given| Ok(Found::User(user(given.read("id")?))));"#, &["the trait bound `Found: InterfaceType` is not satisfied"]),
        ("no_result_made", r#"subgraph.extension("id", |given| user(given.read("id").unwrap()));"#, &["mismatched types", "found `User`"]),
        (
            "a_representation_that_is_kept",
            r#"let kept = std::cell::RefCell::new(Vec::new()); subgraph.extension("id", move |given| { kept.borrow_mut().push(given); Ok(user(given.read("id")?)) });"#,
            &["cannot be shared between threads safely"],
        ),
        (
            "a_query_type_that_is_no_object",
            r#"let node = b.register_interface::<Node>(); let _ = subgraph.build(b, node);"#,
            &["mismatched types", "expected `Type<Object<_>>`, found `Type<Member>`"],
        ),
    ];

    #[test]
    fn what_is_no_entity_does_not_compile() {
        super::refuses("check", "is_no_entity", &["federation"], BEFORE, RIGHT, &WRONG);
    }
}
