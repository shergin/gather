//! What the tests of `derive(Union)` and `derive(Interface)` share: two object types, every
//! form in which a resolver returns a value of such an enum, what both derives refuse, and
//! small programs that are checked by `cargo`.

// Each test file is a crate of its own and uses a part of this.
#![allow(dead_code)]

#[path = "../common/mod.rs"]
mod common;

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
pub use std::sync::Arc;

pub use common::Pause;
use manifold::*;

// ---- Two object types -------------------------------------------------------------------

#[derive(Object, Clone)]
pub struct User {
    pub id: i32,
    pub name: String,
}

#[resolvers]
impl User {
    async fn nap(&self) -> String {
        Pause(1).await;
        format!("{} naps", self.name)
    }
}

#[derive(Object, Clone)]
pub struct Post {
    pub id: i32,
    pub title: String,
}

#[resolvers]
impl Post {
    async fn nap(&self) -> String {
        format!("{} does not nap", self.title)
    }
}

pub fn user(id: i32, name: &str) -> User {
    User { id, name: name.to_owned() }
}

pub fn post(id: i32, title: &str) -> Post {
    Post { id, title: title.to_owned() }
}

#[derive(Clone)]
pub struct Rows {
    pub users: Vec<User>,
    pub posts: Vec<Post>,
}

pub fn rows() -> Rows {
    Rows { users: vec![user(1, "Ada")], posts: vec![post(2, "Notes")] }
}

// ---- Every form of a result -------------------------------------------------------------

/// A field, the value of the object it is asked of, and its errors, each as its message and
/// its path below the field. `<ada>` and `<notes>` stand for the objects.
pub type Case = (&'static str, &'static str, &'static [(&'static str, &'static str)]);

/// What the fields that `forms!` makes answer.
pub const FORMS: &[Case] = &[
    ("one", r#"{"one":<ada>}"#, &[]),
    ("owned", r#"{"owned":<notes>}"#, &[]),
    ("some", r#"{"some":<notes>}"#, &[]),
    ("none", r#"{"none":null}"#, &[]),
    ("ok", r#"{"ok":<ada>}"#, &[]),
    // The field is not null, so the object that has it is.
    ("err", "null", &[("no one", "")]),
    ("found", r#"{"found":<notes>}"#, &[]),
    ("missing", r#"{"missing":null}"#, &[]),
    ("lost", r#"{"lost":null}"#, &[("lost it", "")]),
    ("list", r#"{"list":[<ada>,<notes>,<ada>]}"#, &[]),
    ("empty", r#"{"empty":[]}"#, &[]),
    ("listed", r#"{"listed":[<notes>]}"#, &[]),
    ("unlisted", r#"{"unlisted":null}"#, &[]),
    ("tried", r#"{"tried":[<ada>]}"#, &[]),
    ("failed", r#"{"failed":null}"#, &[("no list", "")]),
    ("holes", r#"{"holes":[null,<ada>,null,<notes>]}"#, &[]),
    ("sound", r#"{"sound":[<notes>,<ada>]}"#, &[]),
    // The items are not null, so the list is, and then the object.
    ("broken", "null", &[("gone", ",1")]),
    ("gaps", r#"{"gaps":[<ada>,null,null,<notes>]}"#, &[("gone", ",2")]),
    ("lists", r#"{"lists":[[<ada>,<notes>],[],[<notes>]]}"#, &[]),
    ("layers", r#"{"layers":[null,[<ada>]]}"#, &[]),
    ("boxed", r#"{"boxed":<ada>}"#, &[]),
    ("boxable", r#"{"boxable":<notes>}"#, &[]),
    ("unboxed", r#"{"unboxed":null}"#, &[]),
    ("boxes", r#"{"boxes":[<notes>,<ada>]}"#, &[]),
];

/// `Root`, whose fields are of object types with every form in which a resolver returns a
/// value of the enum `$of`: from pure methods, from `async` ones, and from functions that
/// are called once for all parents. The enum has the values `User(&User)` and `Post(Post)`,
/// or it is given as a type, with a function that makes the value that holds Ada and one that
/// makes the value that holds the notes.
macro_rules! forms {
    ($of:ident) => {
        mod given {
            use super::*;
            pub fn ada(rows: &Rows) -> $of<'_> {
                $of::User(&rows.users[0])
            }
            pub fn notes(rows: &Rows) -> $of<'_> {
                $of::Post(rows.posts[0].clone())
            }
        }
        forms! { $of<'_>: given::ada, given::notes }
    };
    ($of:ty: $ada:path, $notes:path) => {
        forms! { Of
            one: $of = |rows| $ada(rows);
            owned: $of = |rows| $notes(rows);
            some: Option<$of> = |rows| Some($notes(rows));
            none: Option<$of> = |_rows| None;
            ok: Result<$of, String> = |rows| Ok($ada(rows));
            err: Result<$of, String> = |_rows| Err("no one".to_owned());
            found: Result<Option<$of>, String> = |rows| Ok(Some($notes(rows)));
            missing: Result<Option<$of>, String> = |_rows| Ok(None);
            lost: Result<Option<$of>, String> = |_rows| Err("lost it".to_owned());
            list: Vec<$of> = |rows| vec![$ada(rows), $notes(rows), $ada(rows)];
            empty: Vec<$of> = |_rows| vec![];
            listed: Option<Vec<$of>> = |rows| Some(vec![$notes(rows)]);
            unlisted: Option<Vec<$of>> = |_rows| None;
            tried: Result<Vec<$of>, String> = |rows| Ok(vec![$ada(rows)]);
            failed: Result<Option<Vec<$of>>, String> = |_rows| Err("no list".to_owned());
            holes: Vec<Option<$of>> = |rows| vec![None, Some($ada(rows)), None, Some($notes(rows))];
            sound: Vec<Result<$of, String>> = |rows| vec![Ok($notes(rows)), Ok($ada(rows))];
            broken: Vec<Result<$of, String>> = |rows| vec![Ok($ada(rows)), Err("gone".to_owned())];
            gaps: Vec<Result<Option<$of>, String>> =
                |rows| vec![Ok(Some($ada(rows))), Ok(None), Err("gone".to_owned()), Ok(Some($notes(rows)))];
            lists: Vec<Vec<$of>> = |rows| vec![vec![$ada(rows), $notes(rows)], vec![], vec![$notes(rows)]];
            layers: Vec<Option<Vec<$of>>> = |rows| vec![None, Some(vec![$ada(rows)])];
            boxed: Box<$of> = |rows| Box::new($ada(rows));
            boxable: Option<Box<$of>> = |rows| Some(Box::new($notes(rows)));
            unboxed: Option<Box<$of>> = |_rows| None;
            boxes: Vec<Box<$of>> = |rows| vec![Box::new($notes(rows)), Box::new($ada(rows))];
        }
    };
    ($of:ident $($name:ident: $ty:ty = |$rows:ident| $body:expr;)*) => {
        mod form {
            use super::*;
            $(pub fn $name($rows: &Rows) -> $ty { $body })*
        }

        #[derive(Object)]
        struct Pure {
            #[graphql(skip)]
            rows: Rows,
        }

        #[resolvers]
        impl Pure {
            $(fn $name(&self) -> $ty { form::$name(&self.rows) })*
        }

        #[derive(Object)]
        struct Later {
            #[graphql(skip)]
            rows: Rows,
        }

        #[resolvers]
        impl Later {
            $(async fn $name(&self) -> $ty {
                Pause(2).await;
                form::$name(&self.rows)
            })*
        }

        /// Its fields are functions that are given to the builder by hand.
        struct Batch {
            rows: Rows,
        }

        mod batch {
            use super::*;
            $(pub async fn $name(of: Vec<&Batch>) -> Vec<$ty> {
                Pause(1).await;
                of.into_iter().map(|one| form::$name(&one.rows)).collect()
            })*
        }

        impl ObjectType for Batch {
            const NAME: &'static str = "Batch";

            fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Self>>) {
                $({
                    let ty = <$ty as OutputType>::ty(schema);
                    schema.field(this, stringify!($name), ty, batch::$name);
                })*
            }
        }

        impl OutputType for Batch {
            type Kind = manifold::Object<Self>;

            fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> {
                object_type::<Self>(schema)
            }
        }

        #[derive(Object)]
        #[graphql(name = "Query")]
        struct Root {
            pure: Option<Pure>,
            later: Option<Later>,
            batches: Vec<Option<Batch>>,
        }

        fn root() -> Root {
            Root { pure: Some(Pure { rows: rows() }), later: Some(Later { rows: rows() }), batches: vec![Some(Batch { rows: rows() }), Some(Batch { rows: rows() })] }
        }
    };
}

/// What the fields that `lent_forms!` makes answer: `kept` is `<ada>` and `<notes>`.
pub const LENT: &[Case] = &[
    ("one", r#"{"one":<ada>}"#, &[]),
    ("some", r#"{"some":<notes>}"#, &[]),
    ("none", r#"{"none":null}"#, &[]),
    ("ok", r#"{"ok":<notes>}"#, &[]),
    ("err", "null", &[("no one", "")]),
    ("slice", r#"{"slice":[<ada>,<notes>]}"#, &[]),
    ("vec", r#"{"vec":[<ada>,<notes>]}"#, &[]),
    ("each", r#"{"each":[<notes>,<ada>]}"#, &[]),
    ("empty", r#"{"empty":[]}"#, &[]),
    ("listed", r#"{"listed":[<notes>]}"#, &[]),
    ("unlisted", r#"{"unlisted":null}"#, &[]),
    ("holes", r#"{"holes":[null,<ada>,null]}"#, &[]),
    ("gaps", r#"{"gaps":[<ada>,null,null]}"#, &[("gone", ",2")]),
    ("lists", r#"{"lists":[[<ada>],[],[<ada>,<notes>]]}"#, &[]),
    ("arc", r#"{"arc":<ada>}"#, &[]),
    ("shared", r#"{"shared":<notes>}"#, &[]),
    ("arcs", r#"{"arcs":[<notes>,<ada>]}"#, &[]),
    ("pool", r#"{"pool":[<ada>,<notes>]}"#, &[]),
    ("pack", r#"{"pack":[<ada>,<notes>]}"#, &[]),
];

/// The module `$module` with the `Root` that `forms!` makes, whose fields lend values of an
/// enum in every form there is: `$lent` is the enum as a resolver returns it, `$kept` as an
/// object keeps it, and `$make` a list of a value that holds Ada and one that holds the
/// notes.
macro_rules! lent_forms {
    ($module:ident: $lent:ty, $kept:ty = $make:expr) => {
        mod $module {
            use super::*;

            /// In place of the rows of `member_kit`, which `forms!` finds by these names.
            pub struct Rows {
                kept: Vec<$kept>,
            }

            fn rows() -> Rows {
                Rows { kept: $make }
            }

            forms! { Lent
                one: &$lent = |rows| &rows.kept[0];
                some: Option<&$lent> = |rows| rows.kept.last();
                none: Option<&$lent> = |_rows| None;
                ok: Result<&$lent, String> = |rows| Ok(&rows.kept[1]);
                err: Result<&$lent, String> = |_rows| Err("no one".to_owned());
                slice: &[$lent] = |rows| &rows.kept;
                vec: &Vec<$lent> = |rows| &rows.kept;
                each: Vec<&$lent> = |rows| rows.kept.iter().rev().collect();
                empty: &[$lent] = |_rows| &[];
                listed: Option<&[$lent]> = |rows| Some(&rows.kept[1..]);
                unlisted: Option<Vec<&$lent>> = |_rows| None;
                holes: Vec<Option<&$lent>> = |rows| vec![None, Some(&rows.kept[0]), None];
                gaps: Vec<Result<Option<&$lent>, String>> = |rows| vec![Ok(rows.kept.first()), Ok(None), Err("gone".to_owned())];
                lists: Vec<&[$lent]> = |rows| vec![&rows.kept[..1], &[], &rows.kept];
                // By value, for what lives on: an `Arc` is kept by the engine.
                arc: Arc<$kept> = |_rows| Arc::new(rows().kept.remove(0));
                shared: Option<Arc<$kept>> = |_rows| rows().kept.pop().map(Arc::new);
                arcs: Vec<Arc<$kept>> = |_rows| rows().kept.into_iter().rev().map(Arc::new).collect();
                pool: Arc<Vec<$kept>> = |_rows| Arc::new(rows().kept);
                pack: Box<[$kept]> = |_rows| rows().kept.into();
            }

            pub fn check(selection: &str) {
                check_cases(LENT, |document| ask(root(), document), selection);
            }

            /// The same from a pure and an `async` function that are given to the builder.
            #[test]
            fn functions_that_lend() {
                #[allow(clippy::ptr_arg)]
                fn one(rows: &Rows) -> &$lent {
                    &rows.kept[1]
                }
                async fn all(rows: &Rows) -> &[$lent] {
                    Pause(1).await;
                    &rows.kept
                }
                let mut b = Schema::builder();
                let (query, ty) = (b.object::<Rows>("Query"), <$kept as OutputType>::ty(&mut b));
                b.field(query, "one", ty, one);
                b.field(query, "all", ty.list().non_null(), all);
                let service = b.build().unwrap().serve().query(rows()).build().unwrap();
                let document = "{ one { ...f } all { ...f } } fragment f on Post { title }";
                let reply = futures::executor::block_on(service.execute(document, None, None, Request::default()));
                assert_eq!(String::from_utf8(reply.to_json()).unwrap(), r#"{"data":{"one":{"title":"Notes"},"all":[{},{"title":"Notes"}]}}"#);
            }

            /// A struct that keeps one lends it as a field, whatever it is wrapped in.
            #[test]
            fn fields_of_a_struct() {
                fn ada() -> $kept {
                    rows().kept.remove(0)
                }
                fn notes() -> $kept {
                    rows().kept.remove(1)
                }

                #[derive(Object)]
                #[graphql(name = "Query")]
                struct Holder {
                    alone: $kept,
                    list: Vec<$kept>,
                    empty: Vec<$kept>,
                    option: Option<$kept>,
                    none: Option<$kept>,
                    boxed: Box<$kept>,
                    arc: Arc<$kept>,
                    option_box: Option<Box<$kept>>,
                    option_arc: Option<Arc<$kept>>,
                    no_arc: Option<Arc<$kept>>,
                    options: Vec<Option<$kept>>,
                    option_list: Option<Vec<$kept>>,
                    no_list: Option<Vec<$kept>>,
                    lists: Vec<Vec<$kept>>,
                    boxes: Vec<Box<$kept>>,
                    arcs: Vec<Arc<$kept>>,
                    arc_list: Arc<Vec<$kept>>,
                }
                let holder = Holder {
                    alone: notes(),
                    list: vec![ada(), notes()],
                    empty: vec![],
                    option: Some(ada()),
                    none: None,
                    boxed: Box::new(notes()),
                    arc: Arc::new(ada()),
                    option_box: Some(Box::new(ada())),
                    option_arc: Some(Arc::new(notes())),
                    no_arc: None,
                    options: vec![None, Some(notes()), None, Some(ada())],
                    option_list: Some(vec![notes()]),
                    no_list: None,
                    lists: vec![vec![ada()], vec![], vec![notes(), ada()]],
                    boxes: vec![Box::new(notes()), Box::new(ada())],
                    arcs: vec![Arc::new(ada()), Arc::new(notes())],
                    arc_list: Arc::new(vec![ada(), notes()]),
                };
                // Each field, its type with `T` for the name of the enum's, and its value.
                let fields = [
                    ("alone", "T!", "<notes>"),
                    ("list", "[T!]!", "[<ada>,<notes>]"),
                    ("empty", "[T!]!", "[]"),
                    ("option", "T", "<ada>"),
                    ("none", "T", "null"),
                    ("boxed", "T!", "<notes>"),
                    ("arc", "T!", "<ada>"),
                    ("optionBox", "T", "<ada>"),
                    ("optionArc", "T", "<notes>"),
                    ("noArc", "T", "null"),
                    ("options", "[T]!", "[null,<notes>,null,<ada>]"),
                    ("optionList", "[T!]", "[<notes>]"),
                    ("noList", "[T!]", "null"),
                    ("lists", "[[T!]!]!", "[[<ada>],[],[<notes>,<ada>]]"),
                    ("boxes", "[T!]!", "[<notes>,<ada>]"),
                    ("arcs", "[T!]!", "[<ada>,<notes>]"),
                    ("arcList", "[T!]!", "[<ada>,<notes>]"),
                ];
                let mut b = Schema::builder();
                let id = <$kept as OutputType>::ty(&mut b).id();
                let name = b.data().name(id).to_owned();
                let schema = schema::<Holder>();
                let declared = schema.definition().type_named("Query").unwrap().fields();
                let declared: Vec<String> = declared.iter().map(|field| format!("{}: {}", field.name(), schema.definition().written(field.ty()))).collect();
                assert_eq!(declared, fields.map(|(field, ty, _)| format!("{field}: {}", ty.replace('T', &name))));

                let document: String = fields.iter().map(|(field, ..)| format!("{field} {{ __typename ... on User {{ name nap }} ... on Post {{ title }} }} ")).collect();
                let data: Vec<String> = fields.iter().map(|(field, _, value)| format!(r#""{field}":{value}"#)).collect();
                let data = data.join(",").replace("<ada>", r#"{"__typename":"User","name":"Ada","nap":"Ada naps"}"#).replace("<notes>", r#"{"__typename":"Post","title":"Notes"}"#);
                super::check(holder, &format!("{{ {document}}}"), &format!("{{{data}}}"));
            }
        }
    };
}

/// Asks for every field that `forms!` made, of each of its object types. `ask` answers a
/// document. Each is asked twice: for fields that are read where the objects are, and with
/// one that an effect resolves, for which the engine gathers the objects first.
///
/// `selection` is what is selected of every object, for `__typename`, `id` and `name` or
/// `title` in this order, with `NAP` where the effect goes.
#[track_caller]
pub fn check_forms(ask: impl Fn(&str) -> String, selection: &str) {
    check_cases(FORMS, ask, selection);
}

/// The same for the fields of `cases`.
#[track_caller]
pub fn check_cases(cases: &[Case], ask: impl Fn(&str) -> String, selection: &str) {
    for (field, value, errors) in cases {
        for nap in ["", "nap"] {
            let object = |ty: &str, id: i32, name: &str, text: &str, naps: &str| {
                let nap = if nap.is_empty() { String::new() } else { format!(r#","nap":"{text} {naps}""#) };
                format!(r#"{{"__typename":"{ty}","id":{id},"{name}":"{text}"{nap}}}"#)
            };
            let value = value.replace("<ada>", &object("User", 1, "name", "Ada", "naps")).replace("<notes>", &object("Post", 2, "title", "Notes", "does not nap"));
            let selected = selection.replace("NAP", nap);
            for (of, times) in [("pure", 1), ("later", 1), ("batches", 2)] {
                let list = of == "batches";
                let data = if list { format!("[{value},{value}]") } else { value.clone() };
                // The field stands after `{ pure { `, or what is asked in place of `pure`.
                let column = of.len() + 6;
                let mut said = Vec::new();
                for at in 0..times {
                    let at = if list { format!(",{at}") } else { String::new() };
                    said.extend(
                        errors.iter().map(|(message, below)| format!(r#"{{"message":"{message}","locations":[{{"line":1,"column":{column}}}],"path":["{of}"{at},"{field}"{below}]}}"#)),
                    );
                }
                let said = if said.is_empty() { String::new() } else { format!(r#""errors":[{}],"#, said.join(",")) };
                let document = format!("{{ {of} {{ {field} {{ {selected} }} }} }}");
                assert_eq!(ask(&document), format!(r#"{{{said}"data":{{"{of}":{data}}}}}"#), "{document}");
            }
        }
    }
}

// ---- Small programs ---------------------------------------------------------------------

/// What stands before the place in a program where an error has to point.
const HERE: &str = "/*^*/";

/// What every program starts with.
const PRELUDE: &str = "#![allow(dead_code, unused_imports, unused_variables)]
use manifold::*;
use std::sync::Arc;
fn main() {}
#[derive(Object)] struct User { id: i32, name: String }
#[derive(Object)] struct Post { id: i32, title: String }
#[derive(Object)] struct Query { x: i32 }
";

/// A program that does not compile: one of its errors has the text `says`, at the place
/// that follows [`HERE`].
pub struct Refused {
    pub name: &'static str,
    pub source: String,
    pub says: String,
    /// Whether the compiler finds it, in what a macro passed on to it, and may say more than
    /// that. What a macro says it says once, and nothing else fails because of it.
    pub by_the_compiler: bool,
}

/// What a macro refuses.
pub fn by_the_macro(name: &'static str, source: impl Into<String>, says: impl Into<String>) -> Refused {
    Refused { name, source: source.into(), says: says.into(), by_the_compiler: false }
}

/// What the compiler refuses in what a macro wrote.
pub fn by_the_compiler(name: &'static str, source: impl Into<String>, says: impl Into<String>) -> Refused {
    Refused { name, source: source.into(), says: says.into(), by_the_compiler: true }
}

/// The items that both derives refuse. `derive` is the derive, `what` is what it makes in
/// the words of its errors, and `options` is what has to stand on every enum.
pub fn no_such_enum(derive: &str, what: &str, options: &str) -> Vec<Refused> {
    let item = |source: &str| format!("#[derive({derive})] {options} {source}");
    // A value that holds the type `ty`, which the compiler writes `said`.
    let held = |name, ty: &str, said: &str| {
        let others = "#[derive(Union)] enum Other<'a> { User(&'a User) }\n#[derive(Interface)] #[graphql(fields = [\"id\"])] enum Node<'a> { User(&'a User) }";
        let source = format!("{others}\n{}", item(&format!("enum Found<'a> {{ Post(&'a Post), Held(/*^*/{ty}) }}")));
        by_the_compiler(name, source, format!("`{said}` is not a row of an object type"))
    };
    let no_enum = format!("`{derive}` is derived for an `enum` whose values each hold a row of one object type: `enum Found<'a> {{ User(&'a User), Post(&'a Post) }}`");
    let parameters = &format!("{what} has no parameters but lifetimes, and those have no bounds: `enum Found<'a>`");
    let holds = format!("a value of {what} holds a row of one object type: `User(&'a User)`");
    let empty = format!("{what} of a schema has at least one object type");
    let value = |option: &str| format!("`{option}` is not an option here: a value of {what} takes none");
    vec![
        by_the_macro("a_struct", item("/*^*/struct Found { user: User }"), &no_enum),
        by_the_macro("a_tuple_struct", item("pub /*^*/struct Found(User);"), &no_enum),
        by_the_macro("a_union_of_rust", item("/*^*/union Found { user: i32 }"), &no_enum),
        by_the_macro("a_type_parameter", item("enum Found</*^*/T> { User(T) }"), parameters),
        by_the_macro("a_type_parameter_after_a_lifetime", item("enum Found<'a, /*^*/T> { User(&'a User), Other(T) }"), parameters),
        by_the_macro("a_const_parameter", item("enum Found</*^*/const N: usize> { User(User) }"), parameters),
        by_the_macro("a_bound_of_a_lifetime", item("enum Found<'a, 'b/*^*/: 'a> { User(&'a User), Post(&'b Post) }"), parameters),
        by_the_macro("a_value_that_holds_nothing", item("enum Found<'a> { User(&'a User), /*^*/Nothing }"), &holds),
        by_the_macro("a_value_with_empty_parentheses", item("enum Found { /*^*/User(), Post(Post) }"), &holds),
        by_the_macro("a_value_with_named_fields", item("enum Found<'a> { User(&'a User), /*^*/Post { post: &'a Post } }"), &holds),
        by_the_macro("a_value_that_holds_two_things", item("enum Found<'a> { /*^*/Both(&'a User, &'a Post) }"), &holds),
        by_the_macro("no_values", item("enum /*^*/Found {}"), &empty),
        by_the_macro("no_values_under_the_condition", item("enum /*^*/Found { #[cfg(any())] User(User) }"), &empty),
        by_the_macro("a_name_that_is_no_string", item("#[graphql(/*^*/name = 1)] enum Found { User(User) }"), "`name` is given a string: `name = \"...\"`"),
        by_the_macro("a_name_said_twice", item("#[graphql(name = \"A\", /*^*/name = \"B\")] enum Found { User(User) }"), "`name` is said twice"),
        by_the_macro("a_name_of_a_value", item("enum Found { #[graphql(/*^*/name = \"Someone\")] User(User) }"), value("name")),
        by_the_macro("a_description_that_is_no_string", item("#[graphql(/*^*/description = 1)] enum Found { User(User) }"), "`description` is given a string: `description = \"...\"`"),
        by_the_macro("a_description_of_a_value", item("enum Found { #[graphql(/*^*/description = \"Someone.\")] User(User) }"), value("description")),
        by_the_macro("a_skipped_value", item("enum Found { User(User), #[graphql(/*^*/skip)] Post(Post) }"), value("skip")),
        by_the_macro("an_option_of_what_a_value_holds", item("enum Found { User(#[graphql(/*^*/x)] User) }"), format!("`x` is not an option here: what a value of {what} holds takes none")),
        held("a_type_that_is_no_object_type", "&'a std::time::Duration", "&'a Duration"),
        held("a_number", "i32", "i32"),
        held("a_string", "String", "std::string::String"),
        held("a_list", "Vec<User>", "Vec<User>"),
        // An `Arc` and a `Box` hold a row themselves, and nothing around one.
        held("a_row_in_an_rc", "std::rc::Rc<User>", "Rc<User>"),
        held("a_row_in_a_weak_arc", "std::sync::Weak<User>", "std::sync::Weak<User>"),
        held("an_arc_of_no_object_type", "Arc<std::time::Duration>", "Arc<Duration>"),
        held("a_box_of_a_number", "Box<i32>", "Box<i32>"),
        held("an_arc_in_an_arc", "Arc<Arc<User>>", "Arc<Arc<User>>"),
        held("a_box_in_an_arc", "Arc<Box<User>>", "Arc<Box<User>>"),
        held("an_arc_of_a_reference", "Arc<&'a User>", "Arc<&'a User>"),
        held("an_arc_of_a_list", "Arc<Vec<User>>", "Arc<Vec<User>>"),
        held("an_option_of_an_arc", "Option<Arc<User>>", "Option<Arc<User>>"),
        held("an_arc_of_a_union", "Arc<Other<'a>>", "Arc<Other<'a>>"),
        held("a_reference_to_a_number", "&'a i32", "&'a i32"),
        held("a_reference_to_a_list", "&'a Vec<User>", "&'a Vec<User>"),
        held("a_reference_to_an_arc", "&'a Arc<User>", "&'a Arc<User>"),
        held("a_reference_to_a_box", "&'a Box<User>", "&'a Box<User>"),
        held("a_reference_to_an_option", "&'a Option<User>", "&'a Option<User>"),
        held("a_reference_to_a_reference", "&'a &'static User", "&'a &'static User"),
        held("an_option", "Option<&'a User>", "Option<&'a User>"),
        held("a_result", "Result<&'a User, String>", "Result<&'a User, std::string::String>"),
        held("a_union", "Other<'a>", "Other<'a>"),
        held("an_interface", "Node<'a>", "Node<'a>"),
    ]
}

/// Methods of `Query` that use the enum `Found` as what it is not.
pub fn no_such_use(found: &str) -> Vec<Refused> {
    const NO_FIELD: &str = "this does not resolve a field of `Holder` declared as `Member`";
    vec![
        by_the_compiler(
            "an_argument",
            format!("{found}\n#[resolvers] impl Query {{ fn a(&self, found: /*^*/Found<'static>) -> i32 {{ 1 }} }}"),
            "`Found<'static>` has no GraphQL type as an argument",
        ),
        // A struct lends its field, and a reference to a reference is no result: nor is it of an
        // object.
        by_the_compiler("a_static_reference_in_a_struct", format!("{found}\n#[derive(/*^*/Object)] struct Holder {{ x: &'static Found<'static> }}"), NO_FIELD),
        by_the_compiler(
            "static_references_in_a_struct",
            format!("{found}\n#[derive(/*^*/Object)] struct Holder {{ x: Vec<&'static Found<'static>> }}"),
            "this does not resolve a field of `Holder`",
        ),
    ]
}

/// The errors of each program that `cargo check` finds, one a line: `line:column: message`.
/// `None`, with a word about it, if there is no `cargo` to run.
fn errors(crate_name: &str, programs: &[(&str, String)]) -> Option<Vec<Vec<String>>> {
    let library = env!("CARGO_MANIFEST_DIR");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    if Command::new(&cargo).arg("--version").output().is_err() {
        eprintln!("skipped: there is no `cargo` to check the generated programs with");
        return None;
    }
    // Beside the crates of `derive_errors`, with which they share what is built.
    let all: PathBuf = Path::new(library).join("../../target/derive");
    std::fs::create_dir_all(all.join(crate_name).join("src")).unwrap();
    let all = all.canonicalize().unwrap();
    let at = all.join(crate_name);
    let mut manifest =
        format!("[package]\nname = \"{crate_name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobins = false\n\n[dependencies]\nmanifold = {{ path = {library:?} }}\n\n[workspace]\n");
    for (name, source) in programs {
        writeln!(manifest, "[[bin]]\nname = \"{name}\"\npath = \"src/{name}.rs\"").unwrap();
        std::fs::write(at.join(format!("src/{name}.rs")), source).unwrap();
    }
    std::fs::write(at.join("Cargo.toml"), manifest).unwrap();
    std::fs::copy(Path::new(library).join("../../Cargo.lock"), at.join("Cargo.lock")).unwrap();
    let mut command = Command::new(cargo);
    command.args(["check", "--offline", "--bins", "--keep-going", "--message-format=short", "--color=never"]).current_dir(&at).env("CARGO_TARGET_DIR", all.join("target"));
    for name in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        command.env_remove(name);
    }
    let output = command.output().unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    let errors_of = |name: &str| {
        let file = format!("src/{name}.rs:");
        said.lines().filter_map(|line| line.strip_prefix(&file)).filter(|line| line.contains(": error")).map(str::to_owned).collect()
    };
    let errors: Vec<Vec<String>> = programs.iter().map(|(name, _)| errors_of(name)).collect();
    // The errors are of these programs, and the run had no other reason to fail.
    assert_eq!(output.status.success(), errors.iter().all(Vec::is_empty), "{said}");
    Some(errors)
}

/// Checks that each program has the error that its case says, at its place.
#[track_caller]
pub fn check_refused(crate_name: &str, cases: Vec<Refused>) {
    let programs: Vec<_> = cases.iter().map(|case| (case.name, format!("{PRELUDE}{}", case.source))).collect();
    let Some(found) = errors(crate_name, &programs) else { return };
    let mut wrong = String::new();
    for ((case, (_, source)), errors) in cases.iter().zip(&programs).zip(&found) {
        let at = source.find(HERE).unwrap_or_else(|| panic!("`{}` has a place", case.name)) + HERE.len();
        let line = source[..at].matches('\n').count() + 1;
        let column = source[..at].chars().rev().take_while(|c| *c != '\n').count() + 1;
        let place = format!("{line}:{column}: ");
        let is_said = errors.iter().any(|error| error.starts_with(&place) && error.contains(&case.says));
        if !is_said || !case.by_the_compiler && errors.len() != 1 {
            writeln!(wrong, "{}: expected `{}` at {place}found {errors:#?}", case.name, case.says).unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// Checks that each program compiles, and without a warning but for what is not used.
#[track_caller]
pub fn check_accepted(crate_name: &str, programs: &[(&str, &str)]) {
    let programs: Vec<_> = programs.iter().map(|(name, source)| (*name, format!("#![deny(warnings)]\n{PRELUDE}{source}"))).collect();
    let Some(found) = errors(crate_name, &programs) else { return };
    let wrong: Vec<String> = programs.iter().zip(&found).filter(|(_, errors)| !errors.is_empty()).map(|((name, _), errors)| format!("{name}: {errors:#?}")).collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
