//! What must not compile, and how it says so; what must compile, and cannot be tried in a
//! file with other tests, since one error there would fail them all; and what a large schema
//! costs to compile.
//!
//! Each case is a small program, and all of them are the binaries of one crate that is
//! written under the `target` directory and checked with `cargo check`.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

/// What stands before each place in a program where an error has to point.
const HERE: &str = "/*^*/";

/// What every case starts with.
const PRELUDE: &str = "#![allow(dead_code, unused_imports, unused_variables)]
use manifold::*;
fn main() {}
#[derive(Object)] struct Post { title: String }
struct Mark; impl Resource for Mark {}
";

/// A type that has a block in most programs.
const QUERY: &str = "#[derive(Object)] struct Query { title: String }\n";

/// A program that does not compile: it has as many errors as `says` has texts, each with
/// its text, and each at one of the places that follow a [`HERE`], in the same order.
struct Refused {
    name: &'static str,
    source: String,
    says: Vec<&'static str>,
    /// Whether the compiler, which looks at a type once for each place that a macro writes
    /// it to, may say more than that. What a macro says it says once, and nothing else in
    /// the program fails because of it.
    and_more: bool,
}

fn item(name: &'static str, source: &str, says: &'static str) -> Refused {
    Refused { name, source: source.to_owned(), says: vec![says], and_more: false }
}

/// The same for the body of a block of [`QUERY`].
fn block(name: &'static str, body: &str, says: &'static str) -> Refused {
    blocks(name, body, &[says])
}

/// The same for a block with several mistakes.
fn blocks(name: &'static str, body: &str, says: &[&'static str]) -> Refused {
    Refused { name, source: format!("{QUERY}#[resolvers]\nimpl Query {{\n    {body}\n}}"), says: says.to_vec(), and_more: false }
}

/// A mistake that the compiler finds, in what a macro passed on to it.
fn by_the_compiler(case: Refused) -> Refused {
    Refused { and_more: true, ..case }
}

const NO_STRUCT: &str = "`Object` is derived for a struct with named fields, or with nothing in it";
const NO_TYPES: &str = "a method with a type or a constant as a parameter of its own cannot also take arguments by name yet: take them as one value, `Args<A>`";
const DESCRIPTION: &str = "`description` is given a string: `description = \"...\"`";
const NO_LIFETIME: &str = "an object type has no lifetime: its objects are kept as long as a request needs them, and borrow nothing; what is borrowed is what a resolver returns";
const NO_BOUND: &str = "a parameter says what it is to the schema: `T: ObjectType`, `T: UnionType` or `T: InterfaceType`, or a trait of your own that has `Send + Sync + 'static`";
const NO_BLOCK: &str = "`resolvers` is for an `impl` block of a type: `impl User { .. }`";

fn refused() -> Vec<Refused> {
    vec![
        // The item that `Object` is derived for.
        item("an_enum", "#[derive(Object)] /*^*/enum Query { A }", NO_STRUCT),
        item("a_union", "#[derive(Object)] /*^*/union Query { a: i32 }", NO_STRUCT),
        item("a_tuple_struct", "#[derive(Object)] struct Query/*^*/(i32);", NO_STRUCT),
        item("a_tuple_struct_with_nothing_in_it", "#[derive(Object)] struct Query/*^*/();", NO_STRUCT),
        item("a_struct_with_a_lifetime", "#[derive(Object)] struct Query</*^*/'a> { x: &'a str }", NO_LIFETIME),
        // Options.
        item(
            "an_unknown_option",
            "#[derive(Object)] struct Query { #[graphql(/*^*/skipped)] x: i32 }",
            "`skipped` is not an option here: there is `name`, `description`, `directives`, `rule`, `skip`, `deprecated`",
        ),
        item(
            "an_unknown_option_of_a_type",
            "#[derive(Object)] #[graphql(/*^*/skip)] struct Query { x: i32 }",
            "`skip` is not an option here: there is `name`, `description`, `directives`, `rule`",
        ),
        item(
            "the_option_that_a_block_needed",
            "#[derive(Object)] #[graphql(/*^*/resolvers)] struct Query { x: i32 }",
            "`resolvers` is not an option here: there is `name`, `description`, `directives`, `rule`",
        ),
        item("a_name_said_twice", "#[derive(Object)] struct Query { #[graphql(name = \"a\")] #[graphql(/*^*/name = \"b\")] x: i32 }", "`name` is said twice"),
        item("a_skip_with_a_value", "#[derive(Object)] struct Query { #[graphql(/*^*/skip = \"no\")] x: i32 }", "`skip` is given nothing: `#[graphql(skip)]`"),
        item(
            "a_name_of_a_skipped_field",
            "#[derive(Object)] struct Query { x: i32, #[graphql(skip, /*^*/name = \"b\")] y: i32 }",
            "`name` is said of a field of the schema, and a field that is skipped is none",
        ),
        item(
            "a_deprecation_of_a_skipped_field",
            "#[derive(Object)] struct Query { x: i32, #[graphql(/*^*/deprecated, skip)] y: i32 }",
            "`deprecated` is said of a field of the schema, and a field that is skipped is none",
        ),
        item("a_deprecation_for_a_number", "#[derive(Object)] struct Query { #[graphql(/*^*/deprecated = 1)] x: i32 }", "`deprecated` is given a string"),
        item("a_name_without_a_value", "#[derive(Object)] struct Query { #[graphql(/*^*/name)] x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_a_number", "#[derive(Object)] struct Query { #[graphql(/*^*/name = 1)] x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_a_byte_string", "#[derive(Object)] #[graphql(/*^*/name = b\"q\")] struct Query { x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_left_out", "#[derive(Object)] struct Query { #[graphql(/*^*/name = )] x: i32 }", "`name` is given nothing after its `=`"),
        item("an_option_that_is_no_name", "#[derive(Object)] struct Query { #[graphql(/*^*/\"skip\")] x: i32 }", "the name of an option is expected here"),
        item("options_without_a_comma", "#[derive(Object)] struct Query { #[graphql(skip /*^*/name = \"y\")] x: i32 }", "a comma is expected between options"),
        item("options_without_parentheses", "#[derive(Object)] struct Query { #/*^*/[graphql] x: i32 }", "`graphql` is written with what it says in parentheses: `#[graphql(skip)]`"),
        item("options_after_an_equals_sign", "#[derive(Object)] struct Query { #/*^*/[graphql = \"skip\"] x: i32 }", "`graphql` is written with what it says in parentheses"),
        item("a_description_that_is_a_number", "#[derive(Object)] #[graphql(/*^*/description = 1)] struct Query { x: i32 }", DESCRIPTION),
        item("a_description_without_a_value", "#[derive(Object)] #[graphql(/*^*/description)] struct Query { x: i32 }", DESCRIPTION),
        item("a_description_of_a_field_that_is_a_constant", "const TEXT: &str = \"\";\n#[derive(Object)] struct Query { #[graphql(/*^*/description = TEXT)] x: i32 }", DESCRIPTION),
        item("a_description_of_a_field_that_is_an_expression", "#[derive(Object)] struct Query { #[graphql(/*^*/description = concat!(\"a\", \"b\"))] x: i32 }", DESCRIPTION),
        item("a_description_said_twice", "#[derive(Object)] struct Query { #[graphql(description = \"a\")] #[graphql(/*^*/description = \"b\")] x: i32 }", "`description` is said twice"),
        item(
            "a_description_of_a_skipped_field",
            "#[derive(Object)] struct Query { x: i32, #[graphql(skip, /*^*/description = \"a\")] y: i32 }",
            "`description` is said of a field of the schema, and a field that is skipped is none",
        ),
        // What a type refers to.
        by_the_compiler(item("a_field_of_no_type", "struct Opaque;\n#[derive(Object)] struct Query { x: /*^*/Opaque }", "`Opaque` has no GraphQL type as the result of a field")),
        // The compiler names the type, and points at the derive.
        by_the_compiler(item("a_list_of_no_type", "struct Opaque;\n#[derive(/*^*/Object)] struct Query { x: Vec<Opaque> }", "`Opaque` has no GraphQL type as the result of a field")),
        by_the_compiler(item("a_result_in_a_field", "#[derive(/*^*/Object)] struct Query { x: Result<i32, String> }", "this does not resolve a field of `Query` declared as `Leaf`")),
        // A struct is lent by reference, and a reference to a reference is not an object.
        by_the_compiler(item("a_static_object", "#[derive(/*^*/Object)] struct Query { x: &'static Post }", "this does not resolve a field of `Query`")),
        by_the_compiler(item("a_list_of_static_objects", "#[derive(/*^*/Object)] struct Query { x: Vec<&'static Post> }", "this does not resolve a field of `Query`")),
        by_the_compiler(item("a_static_slice_of_objects", "#[derive(/*^*/Object)] struct Query { x: &'static [Post] }", "this does not resolve a field of `Query`")),
        // The block that `resolvers` is for.
        item(
            "a_block_with_arguments",
            &format!("{QUERY}#[resolvers(/*^*/Query)] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}"),
            "`resolvers` takes nothing: what a method is to the schema is said on the method",
        ),
        item("a_block_of_a_trait", &format!("{QUERY}trait A {{}}\n#[resolvers] impl A /*^*/for Query {{}}"), "`resolvers` is for an `impl` block of a type itself, not of a trait for it"),
        item("a_block_with_a_lifetime", &format!("{QUERY}#[resolvers] impl</*^*/'a> Query {{}}"), NO_LIFETIME),
        item("a_block_that_is_a_struct", "#[resolvers] /*^*/struct Query { x: i32 }", NO_BLOCK),
        by_the_compiler(item("a_block_of_no_object_type", "struct Query;\n#[resolvers] impl /*^*/Query { fn a(&self) -> i32 { 1 } }", "`Query")),
        by_the_compiler(item(
            "two_blocks",
            &format!("{QUERY}#[resolvers] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}\n/*^*/#[resolvers] impl Query {{ fn b(&self) -> i32 {{ 1 }} }}"),
            "conflicting implementations of trait `Resolvers` for type `Query`",
        )),
        item(
            "options_of_a_block",
            &format!("{QUERY}#[resolvers] #[graphql(/*^*/name = \"Q\")] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}"),
            "`graphql` says nothing of a block: what a method is to the schema is said on the method",
        ),
        // Methods.
        block("a_method_that_returns_nothing", "fn /*^*/a(&self) {}", "a method that resolves a field returns the field's value; one that is no field is marked `#[graphql(skip)]`"),
        by_the_compiler(block("a_method_that_returns_no_type", "fn a(&self) -> /*^*/std::time::Duration { todo!() }", "`Duration` has no GraphQL type as the result of a field")),
        block(
            "an_unknown_option_of_a_method",
            "#[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 }",
            "`costs` is not an option here: there is `name`, `description`, `directives`, `rule`, `skip`, `deprecated`, `cost`",
        ),
        block("a_cost_without_a_value", "#[graphql(/*^*/cost)] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block("a_cost_that_is_a_string", "#[graphql(/*^*/cost = \"1\")] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block("a_cost_below_zero", "#[graphql(/*^*/cost = -1)] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block("a_type_parameter_and_named_arguments", "fn /*^*/a<T>(&self, n: i32) -> i32 { 1 }", NO_TYPES),
        block("a_constant_parameter_and_named_arguments", "fn /*^*/a<const N: usize>(&self, n: i32) -> i32 { 1 }", NO_TYPES),
        block("a_type_parameter_after_a_lifetime", "fn /*^*/a<'a, T: 'a>(&'a self, n: i32) -> &'a str { \"\" }", NO_TYPES),
        block("a_type_parameter_after_two_lifetimes", "async fn /*^*/a<'a, 'b: 'a, T>(&'a self, n: &'b str) -> i32 { 1 }", NO_TYPES),
        // An attribute of a block sees `cfg_attr` before the compiler has read it, and a derive after.
        by_the_compiler(block("an_option_under_a_condition", "#[cfg_attr(all(), /*^*/graphql(name = \"b\"))] fn a(&self) -> i32 { 1 }", "cannot find attribute `graphql` in this scope")),
        // Parameters.
        by_the_compiler(block("a_parameter_of_no_type", "fn a(&self, d: /*^*/std::time::Duration) -> i32 { 1 }", "`Duration` has no GraphQL type as an argument")),
        // The compiler names the type, and points at the attribute.
        by_the_compiler(item(
            "a_reference_to_no_context_value",
            &format!("{QUERY}/*^*/#[resolvers] impl Query {{ fn a(&self, d: &std::time::Duration, n: i32) -> i32 {{ 1 }} }}"),
            "`Duration` is not a context value",
        )),
        block("a_parameter_that_is_a_pattern", "fn a(&self, /*^*/(n, m): (i32, i32)) -> i32 { 1 }", "an argument is a parameter with a name"),
        block(
            "an_unknown_option_of_a_parameter",
            "fn a(&self, #[graphql(/*^*/skip)] n: i32) -> i32 { 1 }",
            "`skip` is not an option here: there is `name`, `description`, `directives`, `default`",
        ),
        block("a_default_of_no_value", "fn a(&self, #[graphql(/*^*/default = )] n: i32) -> i32 { 1 }", "`default` is given nothing after its `=`"),
        block(
            "a_default_that_says_nothing",
            "fn a(&self, #[graphql(/*^*/default)] n: i32) -> i32 { 1 }",
            "`default` is given the value that stands where a request gives none: `default = 1`",
        ),
        block("a_parameter_without_a_name", "fn a(&self, n: i32, /*^*/_: i32) -> i32 { 1 }", "an argument is a parameter with a name, or one that `#[graphql(name = \"..\")]` names"),
        block(
            "a_name_of_a_context_value",
            "fn a(&self, #[graphql(/*^*/name = \"m\")] mark: &Mark) -> i32 { 1 }",
            "`name` is said of an argument, and this parameter is none: the engine hands it over by its type",
        ),
        block("a_default_of_all_arguments", "fn a(&self, #[graphql(/*^*/default = 1)] args: Args<ArgumentSet>) -> i32 { 1 }", "`default` is said of an argument, and this parameter is none"),
        block(
            "all_arguments_and_one_by_name",
            "fn a(&self, n: i32, /*^*/args: Args<ArgumentSet>) -> i32 { 1 }",
            "a method takes its arguments by name, each as a parameter, or all of them as one value, `Args<A>`: not both",
        ),
        block("a_description_of_a_method_that_is_a_number", "#[graphql(/*^*/description = 1)] fn a(&self) -> i32 { 1 }", DESCRIPTION),
        block("a_description_of_an_argument_that_is_a_number", "fn a(&self, #[graphql(/*^*/description = 1)] n: i32) -> i32 { 1 }", DESCRIPTION),
        block(
            "a_description_of_a_context_value",
            "fn a(&self, #[graphql(/*^*/description = \"a\")] mark: &Mark) -> i32 { 1 }",
            "`description` is said of an argument, and this parameter is none: the engine hands it over by its type",
        ),
        block(
            "a_description_of_all_arguments",
            "fn a(&self, #[graphql(/*^*/description = \"a\")] args: Args<ArgumentSet>) -> i32 { 1 }",
            "`description` is said of an argument, and this parameter is none: the engine hands it over by its type",
        ),
        // Options where there is no field.
        block(
            "a_description_of_a_function",
            "#[graphql(/*^*/description = \"a\")] fn a() -> i32 { 1 }",
            "`description` is said of a field, and a function that does not take `&self` is none",
        ),
        block(
            "a_description_of_a_skipped_method",
            "#[graphql(skip, /*^*/description = \"a\")] fn a(&self) -> i32 { 1 }",
            "`description` is said of a field, and a method that is skipped is none",
        ),
        block("an_option_of_a_function", "#[graphql(/*^*/name = \"b\")] fn a() -> i32 { 1 }", "`name` is said of a field, and a function that does not take `&self` is none"),
        block("an_option_of_a_method_that_changes", "#[graphql(skip, /*^*/cost = 1)] fn a(&mut self) {}", "`cost` is said of a field, and a function that does not take `&self` is none"),
        block("a_name_of_a_skipped_method", "#[graphql(skip, /*^*/name = \"b\")] fn a(&self) -> i32 { 1 }", "`name` is said of a field, and a method that is skipped is none"),
        block("a_cost_of_a_skipped_method", "#[graphql(/*^*/cost = 1, skip)] async fn a(&self) -> i32 { 1 }", "`cost` is said of a field, and a method that is skipped is none"),
        block(
            "a_deprecation_of_a_skipped_batch",
            "#[graphql(skip)] #[graphql(/*^*/deprecated)] async fn a(all: Vec<&Self>) -> Vec<i32> { vec![] }",
            "`deprecated` is said of a field, and a method that is skipped is none",
        ),
        block("an_option_of_a_constant", "#[graphql(/*^*/skip)] const A: i32 = 1;", "`skip` is said of a method, and this is none"),
        // Several mistakes of one block come together. The rest of the program uses the
        // block, documentation of parameters and all, and does not fail because of it.
        Refused {
            name: "several_mistakes",
            source: format!(
                "{QUERY}#[resolvers]
impl Query {{
    #[graphql(/*^*/costs = 1)] fn a(&self) -> i32 {{ Self::C }}
    fn b(&self, /** Said. */ #[graphql(/*^*/default)] n: i32) -> i32 {{ n }}
    /// Nothing is wrong with this one.
    #[graphql(name = \"d\")] fn c(&self, /// Said.
        #[graphql(default = 1)] n: i32) -> i32 {{ n }}
    fn /*^*/d(&self) {{}}
    #[graphql(/*^*/name = \"e\")] const C: i32 = 1;
    #[graphql(/*^*/deprecated)] fn new() -> Query {{ Query {{ title: String::new() }} }}
    fn f(&self, /*^*/_: i32) -> i32 {{ 1 }}
}}
fn rest() -> i32 {{ let query = Query::new(); query.d(); query.a() + query.b(1) + query.c(2) + query.f(3) + Query::C }}
fn schema() {{ Schema::builder().register::<Query>(); }}"
            ),
            says: vec![
                "`costs` is not an option here",
                "`default` is given the value that stands where a request gives none",
                "a method that resolves a field returns the field's value",
                "`name` is said of a method, and this is none",
                "`deprecated` is said of a field, and a function that does not take `&self` is none",
                "an argument is a parameter with a name",
            ],
            and_more: false,
        },
    ]
}

/// A type whose block opens subscriptions.
const SUBSCRIPTION: &str = "#[derive(Object)] struct Subscription;\nstruct PostById; impl Loader for PostById { type Key = i32; type Value = Post; async fn load(&self, _: &[i32]) -> Vec<Loaded<Post>> { vec![] } }\n";

/// Methods that open no subscription, or one to events that a field cannot be.
fn refused_subscriptions() -> Vec<Refused> {
    let block = |name, body: &str, says| item(name, &format!("{SUBSCRIPTION}#[resolvers]\nimpl Subscription {{\n    {body}\n}}"), says);
    const RESOLVES: &str = "this does not resolve a field of `Subscription` declared as `manifold::Object<Post>`";
    vec![
        // The macro goes by the name `EventStream`. Under another the method is a resolver of
        // the field's value, which a stream is not.
        by_the_compiler(item(
            "an_alias_of_a_stream",
            &format!("{SUBSCRIPTION}type Posts = EventStream<Post>;\n#[resolvers] impl Subscription {{ fn /*^*/a(&self) -> Posts {{ EventStream::of([]) }} }}"),
            RESOLVES,
        )),
        by_the_compiler(block("a_stream_that_may_not_be_there", "fn /*^*/a(&self) -> Option<EventStream<Post>> { None }", RESOLVES)),
        // The compiler names the type of the event, and points at the attribute.
        by_the_compiler(item(
            "events_of_no_type",
            &format!("{SUBSCRIPTION}/*^*/#[resolvers] impl Subscription {{ fn a(&self) -> EventStream<std::time::Duration> {{ EventStream::of([]) }} }}"),
            "`Duration` has no GraphQL type as the result of a field",
        )),
        by_the_compiler(item(
            "events_that_are_not_sync",
            &format!(
                "{SUBSCRIPTION}#[derive(Object)] struct Held {{ #[graphql(skip)] x: std::cell::Cell<i32>, y: i32 }}\n#[resolvers] impl Subscription {{ fn /*^*/a(&self) -> EventStream<Held> {{ EventStream::of([]) }} }}"
            ),
            "`Cell<i32>` cannot be shared between threads safely",
        )),
        by_the_compiler(block("events_that_borrow", "fn a<'a>(&'a self, posts: &'a Mark) -> EventStream<&'a Post> { /*^*/EventStream::of([]) }", "lifetime may not live long enough")),
        by_the_compiler(block("events_that_are_loads", "fn /*^*/a(&self, posts: Lookup<PostById>) -> EventStream<Load<PostById>> { EventStream::of([]) }", "manifold::Load<PostById>")),
        by_the_compiler(block(
            "a_batch_of_streams",
            "async fn /*^*/a(all: Vec<&Self>) -> Vec<EventStream<Post>> { vec![] }",
            "this does not open a subscription to a field of `Subscription` declared as",
        )),
        Refused {
            and_more: false,
            ..block(
                "a_batch_that_returns_a_stream",
                "async fn /*^*/a(all: Vec<&Self>) -> EventStream<Post> { EventStream::of([]) }",
                "a batch returns one result for each object, in a `Vec`",
            )
        },
        by_the_compiler(block(
            "an_opener_that_is_not_send",
            "async fn /*^*/a(&self) -> EventStream<i32> { let rc = std::rc::Rc::new(1); std::future::ready(()).await; drop(rc); EventStream::of([]) }",
            "this does not open a subscription to a field of `Subscription` declared as `Leaf`",
        )),
    ]
}

/// Blocks with several mistakes, or with one that the rest of a program could fail for.
fn refused_together() -> Vec<Refused> {
    const NOTHING: &str = "`name` is given nothing after its `=`";
    const COSTS: &str = "`costs` is not an option here";
    const CFG_ARGS: &str = "the parameter that takes a field's arguments cannot be under a `cfg`: say the condition of the method";
    const CFG: &str = "a parameter of a method that takes arguments by name cannot be under a `cfg`: say the condition of the method";
    vec![
        blocks(
            "an_attribute_that_ends_the_reading",
            "#[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 }\n    #[graphql(/*^*/name = )] fn b(&self) -> i32 { 1 }\n    #[graphql(/*^*/costs = 1)] fn c(&self) -> i32 { 1 }",
            &[COSTS, NOTHING, COSTS],
        ),
        blocks("a_parameter_that_ends_the_reading", "#[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 }\n    fn b(&self, #[graphql(/*^*/name = )] n: i32) -> i32 { 1 }", &[COSTS, NOTHING]),
        blocks(
            "two_mistakes_in_one_method",
            "#[graphql(/*^*/costs = 1)] fn a(&self, #[graphql(/*^*/costs = 1)] n: i32, #[graphql(/*^*/costs = 1)] m: i32) -> i32 { 1 }",
            &[COSTS, COSTS, COSTS],
        ),
        blocks("an_attribute_of_a_constant_that_is_not_read", "#[graphql(/*^*/name = )] const A: i32 = 1;\n    #[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 }", &[NOTHING, COSTS]),
        item("an_attribute_of_a_block_that_is_not_read", &format!("{QUERY}#[resolvers] #[graphql(/*^*/name = )] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}"), NOTHING),
        blocks("a_mistake_before_another_of_the_same_method", "#[graphql(/*^*/costs = 1)] fn a(&self) {}", &[COSTS]),
        item(
            "a_mistake_in_a_given_method",
            &format!(
                "{QUERY}macro_rules! block {{ ($($method:item)*) => {{ #[resolvers] impl Query {{ $($method)* }} }} }}
block! {{ #[graphql(/*^*/costs = 1)] fn a(&self, #[graphql(default = 1)] n: i32, /** Said. */ m: i32) -> i32 {{ 1 }} }}
fn rest(query: Query) -> i32 {{ query.a(1, 2) }}"
            ),
            COSTS,
        ),
        blocks("a_type_in_a_method", "#[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { struct Opaque; #[derive(Object)] struct In { #[graphql(skip)] x: Opaque, y: i32 } 1 }", &[COSTS]),
        blocks("a_parameter_under_a_condition", "fn a(&self, #[cfg(any())] /*^*/n: i32, m: i32) -> i32 { 1 }", &[CFG]),
        blocks("a_context_value_under_a_condition_among_arguments", "fn a(&self, #[cfg(any())] /*^*/mark: &Mark, m: i32) -> i32 { 1 }", &[CFG]),
        blocks("all_arguments_under_a_condition", "fn a(&self, #[cfg(all())] /*^*/args: Args<ArgumentSet>, mark: &Mark) -> i32 { 1 }", &[CFG_ARGS]),
        blocks("no_arguments_under_a_condition", "fn a(&self, #[cfg(any())] /*^*/args: Args<NoSuchType>, mark: &Mark) -> i32 { 1 }", &[CFG_ARGS]),
        // What is wrong with attributes comes first, all of it. What a method is as a field
        // is looked at if there is nothing of that, and stops at the first mistake.
        blocks(
            "two_mistakes_past_the_attributes",
            "fn a(&self, /*^*/_: i32, #[graphql(default)] n: i32) -> i32 { 1 }\n    fn /*^*/b(&self, _: i32) {}",
            &["an argument is a parameter with a name", "a method that resolves a field returns the field's value"],
        ),
        item(
            "a_block_of_a_type_by_hand",
            "struct Hand;
impl ObjectType for Hand { const NAME: &'static str = \"Hand\"; fn fields(schema: &mut SchemaBuilder, this: Type<manifold::Object<Self>>) { Hand::resolvers(schema, this) } }
impl OutputType for Hand { type Kind = manifold::Object<Self>; fn ty(schema: &mut SchemaBuilder) -> Type<Self::Kind> { object_type::<Self>(schema) } }
#[resolvers] impl Hand { #[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 } }",
            COSTS,
        ),
    ]
}

/// A type with a parameter, which most blocks here are for.
const PAGE: &str = "#[derive(/*^*/Object)] struct Page<T: ObjectType> { items: Vec<T> }\n";

/// What is wrong with the parameters of an object type, with its name, and with its block.
fn refused_parameters() -> Vec<Refused> {
    const IN_BRACES: &str = "and a name has one of those in braces";
    const OTHER_PAGES: &str = "a batch takes the objects of its own block, whatever their parameters are: `Vec<&Self>`; a function that is no field is marked `#[graphql(skip)]`";
    let page = PAGE.replace(HERE, "");
    // What a block leaves out is said at the derive, which looks for the block.
    let of_block = |name, block: &str, says| by_the_compiler(item(name, &format!("{PAGE}#[resolvers] {block}"), says));
    let named = |name, said: &str, says| item(name, &format!("#[derive(Object)] #[graphql(/*^*/name = {said:?})] struct Page<T: ObjectType, const N: usize> {{ items: Vec<T> }}"), says);
    vec![
        // Lifetimes, wherever they are.
        item("a_lifetime_and_a_type", "#[derive(Object)] struct Page</*^*/'a, T: ObjectType> { #[graphql(skip)] of: &'a T, x: i32 }", NO_LIFETIME),
        item(
            "a_lifetime_of_a_macro",
            "macro_rules! object { ($life:lifetime) => { #[derive(Object)] struct Page<$life, T: ObjectType> { #[graphql(skip)] of: &$life T, x: i32 } } }\nobject!(/*^*/'a);",
            NO_LIFETIME,
        ),
        item("a_lifetime_and_a_type_of_a_block", &format!("{page}#[resolvers] impl</*^*/'a, T: ObjectType> Page<T> {{ fn a(&self, mark: &'a Mark) -> i32 {{ 1 }} }}"), NO_LIFETIME),
        // Names.
        named("a_name_of_no_parameter", "PageOf{U}", "`U` is no type parameter of `Page`, and a name has one of those in braces"),
        named("a_name_of_a_constant", "{T}Page{N}", "`N` is no type parameter of `Page`, and a name has one of those in braces"),
        named("a_name_of_nothing", "Page{}", IN_BRACES),
        named("a_name_with_a_blank", "PageOf{ T }", IN_BRACES),
        named("a_name_with_an_open_brace", "PageOf{T", "a name has the name of a type parameter in braces: `name = \"PageOf{T}\"`"),
        named("a_name_with_a_second_open_brace", "{T}Page{", "a name has the name of a type parameter in braces"),
        item("a_name_of_a_type_without_parameters", "#[derive(Object)] #[graphql(/*^*/name = \"PageOf{T}\")] struct Page { x: i32 }", "`T` is no type parameter of `Page`"),
        // The compiler puts the name together where a constant needs it, as one does here, and
        // otherwise once the program is built. It says which type's the name is.
        by_the_compiler(item(
            "a_name_that_is_too_long",
            &format!("{PAGE}#[derive(Object)] #[graphql(name = \"{}\")] struct Long {{ x: i32 }}\nconst NAME: &str = Page::<Long>::NAME;", "L".repeat(253)),
            "the name of this object type, with those of its parameters, is longer than 256 bytes",
        )),
        // A block that is not for every type that the struct is for.
        of_block("a_block_with_a_narrower_bound", "impl<T: ObjectType + Clone> Page<T> { fn a(&self) -> i32 { 1 } }", "the trait bound `T: Clone` is not satisfied"),
        of_block("a_block_with_a_narrower_bound_after_where", "impl<T: ObjectType> Page<T> where T: Clone { fn a(&self) -> i32 { 1 } }", "the trait bound `T: Clone` is not satisfied"),
        of_block("a_block_with_a_bound_of_no_type", "impl<T: ObjectType + Never> Page<T> { fn a(&self) -> i32 { 1 } }\ntrait Never {}", "the trait bound `T: Never` is not satisfied"),
        of_block("a_block_with_a_narrower_bound_of_a_list", "impl<T: ObjectType> Page<T> where Vec<T>: Clone { fn a(&self) -> i32 { 1 } }", "the trait bound `T: Clone` is not satisfied"),
        by_the_compiler(item(
            "a_block_with_a_narrower_bound_of_the_type",
            "#[derive(/*^*/Object, Clone)] struct Page<T: ObjectType> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType> Page<T> where Self: Clone { fn a(&self) -> i32 { 1 } }",
            "the trait bound `T: Clone` is not satisfied",
        )),
        of_block("a_block_for_one_type", "impl Page<Post> { fn a(&self) -> i32 { 1 } }", "expected `Type<Object<Page<Post>>>`, found `Type<Object<Page<T>>>`"),
        of_block("a_block_for_pages_of_pages", "impl<T: ObjectType> Page<Page<T>> { fn a(&self) -> i32 { 1 } }", "expected `Type<Object<Page<Page<_>>>>`, found `Type<Object<Page<T>>>`"),
        of_block(
            "two_blocks_for_one_type_each",
            "impl Page<Post> { fn a(&self) -> i32 { 1 } }\n#[derive(Object)] struct User { x: i32 }\n#[resolvers] impl Page<User> { fn b(&self) -> i32 { 1 } }",
            "`Page<T>` has no `#[resolvers]` block that is for every type it is derived for: a block for some of them is not enough",
        ),
        by_the_compiler(item(
            "a_block_for_one_constant",
            "#[derive(/*^*/Object)] struct Page<T: ObjectType, const N: usize = 3> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType> Page<T> { fn a(&self) -> i32 { 1 } }",
            "expected `3`, found `N`",
        )),
        by_the_compiler(item(
            "two_blocks_for_every_type",
            &format!("{page}#[resolvers] impl<T: ObjectType> Page<T> {{ fn a(&self) -> i32 {{ 1 }} }}\n/*^*/#[resolvers] impl<T: ObjectType> Page<T> {{ fn b(&self) -> i32 {{ 1 }} }}"),
            "conflicting implementations of trait `Resolvers` for type `Page<_>`",
        )),
        by_the_compiler(item(
            "a_block_with_a_wider_bound",
            "#[derive(Object)] struct Page<T: ObjectType + Clone> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType> /*^*/Page<T> { fn a(&self) -> i32 { 1 } }",
            "the trait bound `T: Clone` is not satisfied",
        )),
        // What a method asks for its parameter alone, its field cannot have.
        by_the_compiler(item(
            "a_method_with_a_narrower_bound",
            &format!("{page}/*^*/#[resolvers] impl<T: ObjectType> Page<T> {{ fn a(&self, n: i32) -> Option<T> where T: Clone {{ None }} }}"),
            "the trait bound `T: Clone` is not satisfied",
        )),
        by_the_compiler(item(
            "a_method_that_is_not_send",
            &format!("{page}/*^*/#[resolvers] impl<T: ObjectType> Page<T> {{ async fn a(&self) -> i32 {{ let rc = std::rc::Rc::new(1); std::future::ready(()).await; *rc }} }}"),
            "future returned by `a` is not `Send`",
        )),
        // A batch is lent the objects of its block, and no others.
        item(
            "a_batch_of_pages_of_one_type",
            &format!("{page}#[resolvers] impl<T: ObjectType> Page<T> {{ async fn /*^*/a(all: Vec<&Page<Post>>) -> Vec<i32> {{ vec![1; all.len()] }} }}"),
            OTHER_PAGES,
        ),
        item(
            "a_batch_of_pages_of_pages",
            &format!("{page}#[resolvers] impl<T: ObjectType> crate::Page<T> {{ async fn /*^*/a(all: std::vec::Vec<&Page<Page<T>>>, n: i32) -> Vec<i32> {{ vec![n; all.len()] }} }}"),
            OTHER_PAGES,
        ),
        item(
            "a_batch_of_pages_of_another_length",
            "#[derive(Object)] struct Page<T: ObjectType, const N: usize> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType, const N: usize> Page<T, N> { #[graphql(name = \"b\")] async fn /*^*/a(all: Vec<&Page<T, 1>>) -> Vec<i32> { vec![1; all.len()] } }",
            OTHER_PAGES,
        ),
        item(
            "an_option_of_what_is_no_batch",
            &format!("{page}#[resolvers] impl<T: ObjectType> Page<T> {{ #[graphql(/*^*/name = \"b\")] fn a(all: Vec<&Page<Post>>) -> Vec<i32> {{ vec![1; all.len()] }} }}"),
            "`name` is said of a field, and a function that takes `Vec<&Self>` is one only if it is `async`",
        ),
        // Types that a parameter cannot be.
        by_the_compiler(item("a_page_of_numbers", &format!("{page}#[derive(Object)] struct Query {{ x: /*^*/Page<i32> }}"), "`i32` is not the rows of an object type")),
        by_the_compiler(item(
            "a_page_of_a_union",
            &format!("{page}#[derive(Union)] enum Found {{ Post(Post) }}\n#[derive(Object)] struct Query {{ x: /*^*/Page<Found> }}"),
            "`Found` is not the rows of an object type",
        )),
        item("a_parameter_without_a_bound", "#[derive(Object)] struct Page</*^*/T> { items: Vec<T> }", NO_BOUND),
        item(
            "a_parameter_without_a_bound_among_others",
            "#[derive(Object)] struct Page<T: ObjectType, /*^*/U = Post, const N: usize = 1> where T: Clone, [(); N]: Sized { a: T, b: U }",
            "`U: ObjectType`, `U: UnionType` or `U: InterfaceType`",
        ),
        item("a_skipped_parameter_without_a_bound", "#[derive(Object)] #[graphql(name = \"Page\")] struct Page</*^*/T> { #[graphql(skip)] of: T, x: i32 }", NO_BOUND),
        item("a_parameter_without_a_bound_from_a_macro", "macro_rules! object { ($t:ident) => { #[derive(Object)] struct Page<$t> { items: Vec<$t> } } }\nobject!(/*^*/T);", NO_BOUND),
        by_the_compiler(item(
            "a_parameter_that_is_not_sent",
            "trait Store {}\n#[derive(/*^*/Object)] #[graphql(name = \"Query\")] struct Root<S: Store> { #[graphql(skip)] store: S, x: i32 }",
            "`S` cannot be sent between threads safely",
        )),
        // One mistake in one method is one error, and the types that the struct is used with
        // have none. The rest of the program still has the block.
        item(
            "a_mistake_in_a_block_with_parameters",
            &format!(
                "{page}#[resolvers] impl<T> Page<T> where T: ObjectType, Self: Sized {{
    fn a(&self, n: i32) -> Option<&T> {{ self.items.get(n as usize) }}
    #[graphql(/*^*/costs = 1)] async fn b(&self, #[graphql(default = Self::ONE)] n: i32) -> i32 {{ n }}
    const ONE: i32 = 1;
}}
#[derive(Object)] struct Query {{ x: Page<Post>, y: Vec<Page<Page<Post>>> }}
fn rest(page: &Page<Post>) -> Option<&Post> {{ let _ = page.b(Page::<Post>::ONE); page.a(1) }}
fn schema() {{ Schema::builder().register::<Query>(); }}"
            ),
            "`costs` is not an option here",
        ),
    ]
}

/// What the option `directives` refuses, wherever it is written.
fn refused_directives() -> Vec<Refused> {
    const NO_LIST: &str = "`directives` is given a list of them: `directives = [Directive::new(\"key\").argument(\"fields\", \"id\")]`";
    const TWICE: &str = "`directives` is said twice";
    const SKIPPED: &str = "`directives` is said of a field of the schema, and a field that is skipped is none";
    const NO_ARGUMENT: &str = "`directives` is said of an argument, and this parameter is none: the engine hands it over by its type";
    let list = |name, source: &str, says| item(name, &format!("fn key() -> Directive {{ Directive::new(\"key\") }}\n{source}"), says);
    let of_block = |name, body: &str, says| list(name, &format!("{QUERY}#[resolvers] impl Query {{ {body} }}"), says);
    vec![
        // No list at all, in every place that takes one.
        item("no_directives_of_a_type", "#[derive(Object)] #[graphql(/*^*/directives)] struct Query { x: i32 }", NO_LIST),
        item("no_directives_of_a_field", "#[derive(Object)] struct Query { #[graphql(/*^*/directives, deprecated)] x: i32 }", NO_LIST),
        item("no_directives_of_a_union", "#[derive(Union)] #[graphql(/*^*/directives)] enum Found { Post(Post) }", NO_LIST),
        item("no_directives_of_an_interface", "#[derive(Interface)] #[graphql(fields = [\"title\"], /*^*/directives)] enum Node { Post(Post) }", NO_LIST),
        item("no_directives_of_an_enum", "#[derive(Enum)] #[graphql(/*^*/directives)] enum Color { Red }", NO_LIST),
        item("no_directives_of_a_value", "#[derive(Enum)] enum Color { #[graphql(/*^*/directives)] Red }", NO_LIST),
        item("no_directives_of_an_input", "#[derive(InputObject)] #[graphql(/*^*/directives)] struct Filter { x: i32 }", NO_LIST),
        item("no_directives_of_an_input_field", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/directives)] x: i32 }", NO_LIST),
        item("no_directives_of_an_argument", "#[derive(Arguments)] struct Page { #[graphql(/*^*/directives)] x: i32 }", NO_LIST),
        of_block("no_directives_of_a_method", "#[graphql(/*^*/directives)] fn a(&self) -> i32 { 1 }", NO_LIST),
        of_block("no_directives_of_a_parameter", "fn a(&self, #[graphql(/*^*/directives)] n: i32) -> i32 { 1 }", NO_LIST),
        item("directives_in_parentheses", "#[derive(Object)] struct Query { #[graphql(directives/*^*/(key()))] x: i32 }", "what `directives` is given comes after a `=`: `directives = ..`"),
        item("directives_that_are_left_out", "#[derive(Object)] struct Query { #[graphql(/*^*/directives = )] x: i32 }", "`directives` is given nothing after its `=`"),
        // Two lists, and one where nothing of the schema is.
        list("directives_said_twice", "#[derive(Object)] #[graphql(directives = [key()])] #[graphql(/*^*/directives = [key()])] struct Query { x: i32 }", TWICE),
        list("directives_of_a_value_said_twice", "#[derive(Enum)] enum Color { #[graphql(directives = [key()], /*^*/directives = [key()])] Red }", TWICE),
        of_block("directives_of_a_parameter_said_twice", "fn a(&self, #[graphql(directives = [key()], /*^*/directives = [])] n: i32) -> i32 { 1 }", TWICE),
        list("directives_of_a_skipped_field", "#[derive(Object)] struct Query { x: i32, #[graphql(skip, /*^*/directives = [key()])] y: i32 }", SKIPPED),
        list("directives_of_a_skipped_input_field", "#[derive(InputObject)] struct Filter { x: i32, #[graphql(/*^*/directives = [key()], skip)] y: i32 }", SKIPPED),
        list("directives_of_a_skipped_argument", "#[derive(Arguments)] struct Page { x: i32, #[graphql(skip, /*^*/directives = [key()])] y: i32 }", SKIPPED),
        of_block(
            "directives_of_a_skipped_method",
            "#[graphql(skip, /*^*/directives = [key()])] fn a(&self) -> i32 { 1 }",
            "`directives` is said of a field, and a method that is skipped is none",
        ),
        of_block(
            "directives_of_a_function",
            "#[graphql(/*^*/directives = [key()])] fn a() -> i32 { 1 }",
            "`directives` is said of a field, and a function that does not take `&self` is none",
        ),
        of_block("directives_of_a_constant", "#[graphql(/*^*/directives = [key()])] const A: i32 = 1;", "`directives` is said of a method, and this is none"),
        of_block("directives_of_a_context_value", "fn a(&self, #[graphql(/*^*/directives = [key()])] mark: &Mark, n: i32) -> i32 { 1 }", NO_ARGUMENT),
        of_block("directives_of_all_arguments", "fn a(&self, #[graphql(/*^*/directives = [key()])] args: Args<ArgumentSet>) -> i32 { 1 }", NO_ARGUMENT),
        list(
            "directives_of_a_block",
            &format!("{QUERY}#[resolvers] #[graphql(/*^*/directives = [key()])] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}"),
            "`graphql` says nothing of a block: what a method is to the schema is said on the method",
        ),
        list(
            "directives_of_a_scalar",
            "#[derive(Scalar)] #[graphql(/*^*/directives = [key()])] struct Own(i32);",
            "`directives` is not an option here: `Scalar` takes `description`, and directives are applied to a scalar with `SchemaBuilder::apply`",
        ),
        list("directives_of_arguments", "#[derive(Arguments)] #[graphql(/*^*/directives = [key()])] struct Page { x: i32 }", "`directives` is not an option here: there is none"),
        list(
            "directives_of_a_value_of_a_union",
            "#[derive(Union)] enum Found { #[graphql(/*^*/directives = [key()])] Post(Post) }",
            "`directives` is not an option here: a value of a union takes none",
        ),
        list(
            "directives_of_what_a_value_holds",
            "#[derive(Interface)] #[graphql(fields = [\"title\"])] enum Node { Post(#[graphql(/*^*/directives = [key()])] Post) }",
            "`directives` is not an option here: what a value of an interface holds takes none",
        ),
        // What is no list of directives.
        by_the_compiler(list("a_name_and_no_directive", "#[derive(Object)] struct Query { #[graphql(directives = /*^*/\"key\")] x: i32 }", "`&str` is not an iterator")),
        by_the_compiler(list("a_list_of_names", "#[derive(Object)] struct Query { #[graphql(directives = /*^*/[\"key\"])] x: i32 }", "expected `Directive`, found `&str`")),
        by_the_compiler(list("directives_by_reference", "#[derive(Object)] struct Query { #[graphql(directives = /*^*/&[key()])] x: i32 }", "expected `Directive`, found `&Directive`")),
        by_the_compiler(list("a_directive_of_no_function", "#[derive(Object)] struct Query { #[graphql(directives = [/*^*/lock()])] x: i32 }", "cannot find function `lock` in this scope")),
        by_the_compiler(of_block(
            "a_value_of_no_kind",
            "#[graphql(directives = [key().argument(\"a\", /*^*/std::time::Duration::ZERO)])] fn a(&self) -> i32 { 1 }",
            "the trait bound `manifold::Value: From<Duration>` is not satisfied",
        )),
        by_the_compiler(of_block(
            "the_object_of_a_method",
            "#[graphql(directives = [key().argument(\"a\", /*^*/self.title.clone())])] fn a(&self) -> i32 { 1 }",
            "`self` value is a keyword only available in methods with a `self` parameter",
        )),
    ]
}

/// What the option `rule` refuses, wherever it is written, and what the compiler says of an expression that is
/// no rule there.
fn refused_rules() -> Vec<Refused> {
    const NO_RULE: &str = "`rule` is given a function that says whether a request may read this, or a list of them: `rule = own`, `rule = [signed_in, own]`";
    const TWICE: &str = "`rule` is said twice";
    const ABOUT_QUERY: &str = "this is not a rule about a `Query`";
    let own = |name, source: &str, says| {
        item(
            name,
            &format!(
                "struct Viewer {{ id: i32 }} impl Resource for Viewer {{}}\nfn own(post: &Post, viewer: &Viewer) -> bool {{ true }}\nfn staff(viewer: &Viewer) -> bool {{ true }}\nasync fn later(viewer: &Viewer) -> bool {{ true }}\nfn of<T: Clone>(row: &T, viewer: &Viewer) -> bool {{ true }}\n{source}"
            ),
            says,
        )
    };
    let field = |name, rule: &str, says| by_the_compiler(own(name, &format!("#[derive(Object)] struct Query {{ #[graphql(rule = {rule})] x: Option<i32> }}"), says));
    let of_block = |name, body: &str, says| own(name, &format!("{QUERY}#[resolvers] impl Query {{ {body} }}"), says);
    let built = |name, call: &str, says| by_the_compiler(own(name, &format!("fn build(b: &mut SchemaBuilder, post: Type<manifold::Object<Post>>, found: Type<Member>) {{ {call}; }}"), says));
    vec![
        // Nothing, in every place that takes one.
        own("no_rule_of_a_type", "#[derive(Object)] #[graphql(/*^*/rule)] struct Query { x: i32 }", NO_RULE),
        own("no_rule_of_a_field", "#[derive(Object)] struct Query { #[graphql(/*^*/rule, deprecated)] x: i32 }", NO_RULE),
        own("no_rule_of_an_interface", "#[derive(Interface)] #[graphql(fields = [\"title\"], /*^*/rule)] enum Node { Post(Post) }", NO_RULE),
        of_block("no_rule_of_a_method", "#[graphql(/*^*/rule)] fn a(&self) -> i32 { 1 }", NO_RULE),
        own("an_empty_list_of_rules", "#[derive(Object)] struct Query { #[graphql(/*^*/rule = [])] x: i32 }", NO_RULE),
        own("an_empty_list_of_rules_of_a_type", "#[derive(Object)] #[graphql(/*^*/rule = [])] struct Query { x: i32 }", NO_RULE),
        own("a_list_of_rules_with_a_hole", "#[derive(Object)] struct Query { #[graphql(/*^*/rule = [staff, , staff])] x: i32 }", NO_RULE),
        own("a_rule_that_is_left_out", "#[derive(Object)] struct Query { #[graphql(/*^*/rule = )] x: i32 }", "`rule` is given nothing after its `=`"),
        own("a_rule_in_parentheses", "#[derive(Object)] struct Query { #[graphql(rule/*^*/(staff))] x: i32 }", "what `rule` is given comes after a `=`: `rule = ..`"),
        own("rules_without_a_list", "#[derive(Object)] struct Query { #[graphql(rule = staff, /*^*/own)] x: i32 }", "`own` is not an option here"),
        // Two, and one where nothing of the schema is.
        own("a_rule_said_twice", "#[derive(Object)] struct Query { #[graphql(rule = staff)] #[graphql(/*^*/rule = staff)] x: i32 }", TWICE),
        own("a_rule_of_a_type_said_twice", "#[derive(Object)] #[graphql(rule = staff, /*^*/rule = staff)] struct Query { x: i32 }", TWICE),
        own(
            "a_rule_of_a_skipped_field",
            "#[derive(Object)] struct Query { x: i32, #[graphql(skip, /*^*/rule = staff)] y: i32 }",
            "`rule` is said of a field of the schema, and a field that is skipped is none",
        ),
        of_block("a_rule_of_a_skipped_method", "#[graphql(/*^*/rule = staff, skip)] fn a(&self) -> i32 { 1 }", "`rule` is said of a field, and a method that is skipped is none"),
        of_block("a_rule_of_a_function", "#[graphql(/*^*/rule = staff)] fn a() -> i32 { 1 }", "`rule` is said of a field, and a function that does not take `&self` is none"),
        of_block("a_rule_of_a_constant", "#[graphql(/*^*/rule = staff)] const A: i32 = 1;", "`rule` is said of a method, and this is none"),
        of_block(
            "a_rule_of_an_argument",
            "fn a(&self, #[graphql(/*^*/rule = staff)] n: i32) -> i32 { 1 }",
            "`rule` is not an option here: there is `name`, `description`, `directives`, `default`",
        ),
        own(
            "a_rule_of_a_block",
            &format!("{QUERY}#[resolvers] #[graphql(/*^*/rule = staff)] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}"),
            "`graphql` says nothing of a block: what a method is to the schema is said on the method",
        ),
        own(
            "a_rule_of_a_union",
            "#[derive(Union)] #[graphql(/*^*/rule = staff)] enum Found { Post(Post) }",
            "a union has no rules: they stand before its object types, or before the fields that return it",
        ),
        own("a_rule_of_an_enum", "#[derive(Enum)] #[graphql(/*^*/rule = staff)] enum Color { Red }", "`rule` is not an option here: there is `name`, `description`, `directives`"),
        own(
            "a_rule_of_an_input",
            "#[derive(InputObject)] #[graphql(/*^*/rule = staff)] struct Filter { x: i32 }",
            "`rule` is not an option here: there is `name`, `description`, `directives`",
        ),
        // What is no rule there.
        field("a_rule_about_another_type", "/*^*/own", ABOUT_QUERY),
        field("a_rule_about_another_type_in_a_list", "[staff, /*^*/own]", ABOUT_QUERY),
        field("a_rule_that_is_async", "/*^*/later", ABOUT_QUERY),
        field("a_rule_that_returns_a_number", "/*^*/|viewer: &Viewer| 1", ABOUT_QUERY),
        field("a_rule_that_returns_nothing", "/*^*/|viewer: &Viewer| ()", ABOUT_QUERY),
        field("a_rule_that_takes_nothing", "/*^*/|| true", ABOUT_QUERY),
        field("a_rule_that_takes_a_number", "/*^*/|query: &Query, n: i32| true", "a rule does not take `i32`"),
        field("a_rule_that_takes_no_context_value", "/*^*/|hour: &std::time::Duration| true", ABOUT_QUERY),
        field("a_rule_that_takes_its_object_last", "/*^*/|viewer: &Viewer, query: &Query| true", ABOUT_QUERY),
        field("a_rule_that_takes_a_viewer_by_value", "/*^*/|viewer: Viewer| true", ABOUT_QUERY),
        field("a_rule_that_takes_too_much", "/*^*/|a: &Viewer, b: &Viewer, c: &Viewer, d: &Viewer, e: &Viewer| true", ABOUT_QUERY),
        field("a_rule_that_is_no_function", "/*^*/true", ABOUT_QUERY),
        field("a_rule_that_is_called", "/*^*/staff(todo!())", ABOUT_QUERY),
        field("a_rule_without_types", "|/*^*/viewer| true", "type annotations needed"),
        field("a_rule_that_is_a_batch", "/*^*/|all: Vec<&Query>, viewer: &Viewer| true", ABOUT_QUERY),
        field("a_rule_that_is_not_there", "/*^*/nobody", "cannot find value `nobody` in this scope"),
        by_the_compiler(own(
            "a_rule_about_one_type_of_an_interface",
            "#[derive(Interface)] #[graphql(fields = [\"title\"], rule = /*^*/own)] enum Node { Post(Post) }",
            "this is not a rule about a `()`",
        )),
        // Given to a builder.
        built("a_directive_about_an_object", "b.directive(\"own\", /*^*/own)", "this is not a rule about a `()`"),
        built("a_directive_about_another_object", "b.directive_on(post, \"own\", /*^*/|query: &String| true)", "this is not a rule about a `Post`"),
        built("a_rule_for_a_list", "b.rule(/*^*/post.list(), staff)", "no rule stands before a type of this kind"),
        built("a_rule_for_a_leaf", "b.rule(/*^*/INT, staff)", "no rule stands before a type of this kind"),
        built("a_directive_on_an_interface", "b.directive_on(/*^*/found, \"own\", staff)", "mismatched types"),
        // A type that is the object and a context value.
        by_the_compiler(own(
            "a_rule_of_a_type_that_asks_about_itself",
            "#[derive(/*^*/Object)] struct User { id: i32, #[graphql(rule = same)] x: Option<i32> } impl Resource for User {}\nfn same(user: &User, me: &User) -> bool { user.id == me.id }",
            "type annotations needed",
        )),
        by_the_compiler(own(
            "a_rule_of_a_type_that_is_a_context_value",
            "#[derive(/*^*/Object)] struct User { id: i32, #[graphql(rule = same)] x: Option<i32> } impl Resource for User {}\nfn same(user: &User, me: &Viewer) -> bool { user.id == me.id }",
            "type annotations needed",
        )),
        field("a_generic_rule_without_its_type", "/*^*/of", "type annotations needed"),
    ]
}

/// What makes `$name` a scalar, for a type that derives it.
const SCALAR: &str = "macro_rules! scalar { ($name:ident $value:expr) => { impl ScalarType for $name {
    const NAME: &'static str = \"Own\"; fn read(_: &Value) -> Result<Self, String> { Ok($value) } fn write(&self, sink: &mut Sink) -> Flow { sink.int(1) }
} } }
";

/// What the derives of leaves and of inputs refuse.
fn refused_leaves_and_inputs() -> Vec<Refused> {
    const NO_INPUT: &str = "`InputObject` is derived for a struct with named fields";
    const NO_ARGUMENTS: &str = "`Arguments` is derived for a struct with named fields";
    const HOLDS: &str = "a value of an enum is a name and holds nothing";
    const NAME: &str = "`name` is given a string: `name = \"...\"`";
    const OF_A_FIELD: &str = "is not an option here: there is `name`, `description`, `directives`, `default`, `skip`, `deprecated`";
    let method = |name, items: &str, method: &str, says| item(name, &format!("{items}\n{QUERY}/*^*/#[resolvers] impl Query {{ {method} }}"), says);
    vec![
        // The item that each is derived for.
        item("an_enum_that_is_a_struct", "#[derive(Enum)] /*^*/struct Color { red: i32 }", "`Enum` is derived for an `enum`"),
        item("an_enum_that_is_a_union", "#[derive(Enum)] pub(crate) /*^*/union Color { red: i32 }", "`Enum` is derived for an `enum`"),
        // Rust says something of the parameter as well.
        by_the_compiler(item("a_generic_enum", "#[derive(Enum)] enum Color/*^*/<T> { Red }", "`Enum` is not derived for a type with parameters: a leaf of a schema is one Rust type")),
        item("an_enum_of_a_number", "#[derive(Enum)] enum Color/*^*/<const N: usize> { Red }", "`Enum` is not derived for a type with parameters"),
        item("an_enum_without_values", "#[derive(Enum)] enum /*^*/Color {}", "an enum of a schema has at least one value"),
        item("a_value_with_a_part", "#[derive(Enum)] enum Color { Red, Rgb/*^*/(i32), Blue }", HOLDS),
        item("a_value_with_a_named_part", "#[derive(Enum)] enum Color { Rgb /*^*/{ r: i32 } }", HOLDS),
        item("a_value_with_no_part_in_parentheses", "#[derive(Enum)] enum Color { Red/*^*/() }", HOLDS),
        item("a_scalar_that_is_a_union", "#[derive(Scalar)] /*^*/union Own { a: i32 }", "`Scalar` is derived for a `struct` or `enum`"),
        item("a_generic_scalar", "#[derive(Scalar)] struct Own/*^*/<T>(T);", "`Scalar` is not derived for a type with parameters: a leaf of a schema is one Rust type"),
        by_the_compiler(item("a_scalar_that_does_not_say_what_it_is", "#[derive(Scalar)] struct /*^*/Own(i32);", "the trait bound `Own: ScalarType` is not satisfied")),
        item("an_input_that_is_an_enum", "#[derive(InputObject)] /*^*/enum Filter { A }", NO_INPUT),
        item("an_input_that_is_a_tuple", "#[derive(InputObject)] struct Filter/*^*/(i32);", NO_INPUT),
        item("an_input_that_is_a_unit", "#[derive(InputObject)] struct Filter/*^*/;", NO_INPUT),
        item("a_generic_input", "#[derive(InputObject)] struct Filter/*^*/<T> { x: T }", "`InputObject` is not derived for a struct with parameters"),
        item("an_input_with_a_lifetime", "#[derive(InputObject)] struct Filter/*^*/<'a> { x: &'a str }", "`InputObject` is not derived for a struct with parameters"),
        item("arguments_that_are_an_enum", "#[derive(Arguments)] /*^*/enum Page { A }", NO_ARGUMENTS),
        item("arguments_that_are_a_tuple", "#[derive(Arguments)] struct Page/*^*/(i32);", NO_ARGUMENTS),
        item("arguments_that_are_a_unit", "#[derive(Arguments)] struct Page/*^*/;", NO_ARGUMENTS),
        item("arguments_with_a_lifetime", "#[derive(Arguments)] struct Page/*^*/<'a> { x: &'a str }", "`Arguments` is not derived for a struct with parameters"),
        // Options.
        item("an_unknown_option_of_an_enum", "#[derive(Enum)] #[graphql(/*^*/skip)] enum Color { Red }", "`skip` is not an option here: there is `name`, `description`, `directives`"),
        item(
            "an_unknown_option_of_a_value",
            "#[derive(Enum)] enum Color { Red, #[graphql(/*^*/skip)] Blue }",
            "`skip` is not an option here: there is `name`, `description`, `directives`, `deprecated`",
        ),
        item("a_name_of_an_enum_that_is_a_number", "#[derive(Enum)] #[graphql(/*^*/name = 1)] enum Color { Red }", NAME),
        item("a_name_of_a_value_that_is_a_number", "#[derive(Enum)] enum Color { #[graphql(/*^*/name = 1)] Red }", NAME),
        item("a_name_of_a_value_without_a_value", "#[derive(Enum)] enum Color { #[graphql(/*^*/name)] Red }", NAME),
        item("a_deprecation_of_a_value_for_a_number", "#[derive(Enum)] enum Color { #[graphql(/*^*/deprecated = 1)] Red }", "`deprecated` is given a string"),
        item("a_name_of_a_value_said_twice", "#[derive(Enum)] enum Color { #[graphql(name = \"a\", /*^*/name = \"b\")] Red }", "`name` is said twice"),
        item(
            "an_option_of_a_scalar",
            "#[derive(Scalar)] #[graphql(/*^*/name = \"X\")] struct Own(i32);",
            "`name` is not an option here: `Scalar` takes `description`, and the scalar's name is its `ScalarType`'s to say",
        ),
        item(
            "an_unknown_option_of_an_input",
            "#[derive(InputObject)] #[graphql(/*^*/default = 1)] struct Filter { x: i32 }",
            "`default` is not an option here: there is `name`, `description`, `directives`",
        ),
        item("an_unknown_option_of_an_input_field", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/cost = 1)] x: i32 }", OF_A_FIELD),
        item("a_name_of_an_input_field_that_is_a_number", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/name = 1)] x: i32 }", NAME),
        item("a_default_of_an_input_field_said_twice", "#[derive(InputObject)] struct Filter { #[graphql(default = 1)] #[graphql(/*^*/default = 2)] x: i32 }", "`default` is said twice"),
        item(
            "a_default_of_an_input_field_that_says_nothing",
            "#[derive(InputObject)] struct Filter { #[graphql(/*^*/default)] x: i32 }",
            "`default` is given the value that stands where a request gives none: `default = 1`",
        ),
        item("a_default_of_an_input_field_of_no_value", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/default = )] x: i32 }", "`default` is given nothing after its `=`"),
        item("a_skip_of_an_input_field_with_a_value", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/skip = true)] x: i32 }", "`skip` is given nothing: `#[graphql(skip)]`"),
        item("an_option_of_arguments", "#[derive(Arguments)] #[graphql(/*^*/name = \"P\")] struct Page { x: i32 }", "`name` is not an option here: there is none"),
        item("a_name_of_an_input_that_is_a_number", "#[derive(InputObject)] #[graphql(/*^*/name = 1)] struct Filter { x: i32 }", NAME),
        item("a_name_of_an_input_without_a_value", "#[derive(InputObject)] #[graphql(/*^*/name)] struct Filter { x: i32 }", NAME),
        item(
            "a_deprecated_argument",
            "#[derive(Arguments)] struct Page { #[graphql(/*^*/deprecated)] x: Option<i32> }",
            "`deprecated` is not an option here: there is `name`, `description`, `directives`, `default`, `skip`",
        ),
        item("a_description_of_an_enum_that_is_a_number", "#[derive(Enum)] #[graphql(/*^*/description = 1)] enum Color { Red }", DESCRIPTION),
        item("a_description_of_a_value_that_is_a_number", "#[derive(Enum)] enum Color { #[graphql(/*^*/description = 1)] Red }", DESCRIPTION),
        item("a_description_of_a_scalar_that_is_a_number", &format!("{SCALAR}#[derive(Scalar)] #[graphql(/*^*/description = 1)] struct Own(i32);"), DESCRIPTION),
        item("a_description_of_an_input_that_is_a_number", "#[derive(InputObject)] #[graphql(/*^*/description = 1)] struct Filter { x: i32 }", DESCRIPTION),
        item("a_description_of_an_input_field_that_is_a_number", "#[derive(InputObject)] struct Filter { #[graphql(/*^*/description = 1)] x: i32 }", DESCRIPTION),
        item("a_description_of_an_argument_that_is_a_number", "#[derive(Arguments)] struct Page { #[graphql(/*^*/description = 1)] x: i32 }", DESCRIPTION),
        // A struct of arguments is nothing in the schema that could have one.
        item("a_description_of_arguments", "#[derive(Arguments)] #[graphql(/*^*/description = \"a\")] struct Page { x: i32 }", "`description` is not an option here: there is none"),
        // A field that is skipped has nothing else to say.
        item(
            "a_name_of_a_skipped_input_field",
            "#[derive(InputObject)] struct Filter { x: i32, #[graphql(skip, /*^*/name = \"b\")] y: i32 }",
            "`name` is said of a field of the schema, and a field that is skipped is none",
        ),
        item(
            "a_default_of_a_skipped_input_field",
            "#[derive(InputObject)] struct Filter { x: i32, #[graphql(/*^*/default = 1, skip)] y: i32 }",
            "`default` is said of a field of the schema, and a field that is skipped is none",
        ),
        item(
            "a_default_of_a_skipped_argument",
            "#[derive(Arguments)] struct Page { x: i32, #[graphql(skip)] #[graphql(/*^*/default = 1)] y: i32 }",
            "`default` is said of a field of the schema, and a field that is skipped is none",
        ),
        item(
            "an_unknown_option_of_an_argument",
            "#[derive(Arguments)] struct Page { #[graphql(/*^*/cost = 1)] x: i32 }",
            "`cost` is not an option here: there is `name`, `description`, `directives`, `default`, `skip`",
        ),
        item(
            "a_default_of_an_argument_that_says_nothing",
            "#[derive(Arguments)] struct Page { #[graphql(/*^*/default)] x: i32 }",
            "`default` is given the value that stands where a request gives none: `default = 1`",
        ),
        // What an input refers to. The compiler says it once more at the derive.
        by_the_compiler(item("an_input_field_of_no_type", "struct Opaque;\n#[derive(InputObject)] struct Filter { x: /*^*/Opaque }", "`Opaque` has no GraphQL type as an argument")),
        by_the_compiler(item("an_input_field_that_is_an_object", "#[derive(InputObject)] struct Filter { x: /*^*/Option<Post> }", "has no GraphQL type as an argument")),
        by_the_compiler(item("an_input_field_that_is_a_reference", "#[derive(InputObject)] struct Filter { x: /*^*/&'static str }", "`&'static str` has no GraphQL type as an argument")),
        by_the_compiler(item("an_argument_that_is_a_reference", "#[derive(Arguments)] struct Page { x: /*^*/&'static str }", "`&'static str` has no GraphQL type as an argument")),
        item("an_input_in_itself", "#[derive(InputObject)] /*^*/struct Filter { not: Option<Filter> }", "recursive type `Filter` has infinite size"),
        // The compiler names the type, and points at the derive.
        item(
            "a_skipped_field_without_a_default",
            "struct Opaque;\n#[derive(/*^*/InputObject)] struct Filter { #[graphql(skip)] x: Opaque, y: i32 }",
            "the trait bound `Opaque: Default` is not satisfied",
        ),
        item(
            "a_default_that_is_no_value",
            "struct Opaque;\n#[derive(/*^*/InputObject)] struct Filter { #[graphql(default = Opaque)] x: i32 }",
            "the trait bound `manifold::Value: From<Opaque>` is not satisfied",
        ),
        // Methods that take them.
        by_the_compiler(method(
            "an_enum_that_is_no_clone",
            "#[derive(Enum)] enum Color { Red }",
            "fn a(&self, color: Color) -> i32 { 1 }",
            "the trait bound `Color: Clone` is not satisfied",
        )),
        by_the_compiler(method(
            "an_input_that_is_no_clone",
            "#[derive(InputObject)] struct Filter { x: i32 }",
            "fn a(&self, filter: Filter) -> i32 { 1 }",
            "the trait bound `Filter: Clone` is not satisfied",
        )),
        by_the_compiler(method(
            "arguments_as_an_argument",
            "#[derive(Arguments, Clone)] struct Page { x: i32 }",
            "fn a(&self, page: Page) -> i32 { 1 }",
            "`Page` has no GraphQL type as an argument",
        )),
        by_the_compiler(method(
            "an_input_that_is_returned",
            "#[derive(InputObject)] struct Filter { x: i32 }",
            "fn a(&self) -> Filter { todo!() }",
            "`Filter` has no GraphQL type as the result of a field",
        )),
        block(
            "derived_arguments_and_one_by_name",
            "fn a(&self, /*^*/page: Args<Page>, n: i32) -> i32 { 1 }\n}\n#[derive(Arguments)] struct Page { x: i32 }\nimpl Page {",
            "a method takes its arguments by name, each as a parameter, or all of them as one value, `Args<A>`: not both",
        ),
    ]
}

/// Programs with leaves and inputs that are Rust: each has to compile, and with no warning
/// where it is [`denied`].
fn accepted_leaves_and_inputs() -> Vec<(&'static str, String)> {
    let item = |name, source: &str| (name, source.to_owned());
    vec![
        item("numbers_of_values", "#[derive(Enum)] enum Color { Red = 1, Blue = (1 << 4), Green = { 1 << 5 }, Grey = 256 >> 2, Black = -1 }"),
        item("shifts_as_numbers_of_values", "#[derive(Enum)] enum Color { Red = 1 << 0, Blue = 1 << 1, Green = 1 << 2 }"),
        item("a_shift_of_a_macro", "macro_rules! color { ($e:expr) => { #[derive(Enum)] enum Color { Red = $e, Blue = 2 * $e } } }\ncolor!(1 << 3);"),
        denied("two_values_of_one_name", "#[derive(Enum)] enum Color { DarkBlue, #[graphql(name = \"DARK_BLUE\")] Navy }"),
        denied("a_deprecated_value", "#[derive(Enum)] pub enum Color { Red, #[deprecated] Blue }"),
        denied("a_deprecated_enum", "#[deprecated] #[derive(Enum)] pub enum Color { Red, Blue }"),
        denied("a_deprecated_scalar", &format!("{SCALAR}#[deprecated] #[derive(Scalar)] pub struct Own(i32);\n#[allow(deprecated)] mod of {{ use super::*; scalar!(Own Own(1)); }}")),
        denied("a_deprecated_input", "#[deprecated] #[derive(InputObject)] pub struct Filter { #[deprecated] pub x: i32, #[deprecated] #[graphql(skip)] pub y: i32 }"),
        denied("deprecated_arguments", "#[deprecated] #[derive(Arguments)] pub struct Page { #[deprecated] pub x: i32, #[deprecated] #[graphql(skip)] pub y: i32 }"),
        denied("inputs_without_fields", "#[derive(InputObject)] struct Filter {}\n#[derive(Arguments)] struct Page {}"),
        item(
            "an_alias_of_result",
            "type Result<T> = std::result::Result<T, ()>;\n#[derive(Enum)] enum Color { Red }\n#[derive(InputObject)] struct Filter { x: i32 }\n#[derive(Arguments)] struct Page { x: i32 }",
        ),
        item(
            "types_named_as_those_of_the_language",
            "mod own { pub struct Option; pub struct Result; pub struct Vec; pub struct Some; pub struct Ok; }\nuse own::*;
#[derive(Enum)] enum Color { None, Some, Ok }\n#[derive(InputObject)] struct Filter { x: i32 }\n#[derive(Arguments)] struct Page { x: i32 }",
        ),
        item(
            "constants_in_small_letters_beside_inputs",
            "#[allow(non_upper_case_globals)] mod own { pub const name: i32 = 1; pub const schema: i32 = 1; pub const this: i32 = 1; pub static value: i32 = 1; pub const object: i32 = 1; }
use own::*;\n#[derive(Enum)] enum Color { Red }\n#[derive(InputObject)] struct Filter { x: i32 }\n#[derive(Arguments)] struct Page { x: i32 }",
        ),
        // Of a sum behind a reference the macro has to keep the sum one thing.
        item(
            "a_given_sum_in_an_input",
            "trait Shown {}\nmacro_rules! input { ($t:ty) => { #[derive(InputObject)] struct Filter { #[graphql(skip)] x: Option<&'static $t>, y: i32 } } }\ninput!(dyn Shown + Send);",
        ),
        item(
            "slices_of_inputs",
            &format!(
                "#[derive(Enum, Clone)] enum Color {{ Red }}\n#[derive(InputObject, Clone)] struct Filter {{ x: i32 }}\n{QUERY}#[resolvers] impl Query {{ fn a(&self, colors: &[Color], filters: &[Filter]) -> i32 {{ 1 }} }}"
            ),
        ),
    ]
}

/// Programs that are Rust, and mean what the same without the macros would: each has to
/// compile.
fn accepted() -> Vec<(&'static str, String)> {
    let object = |name, ty: &str| (name, format!("#[derive(Object)] struct Query {{ x: {ty} }}"));
    let method = |name, body: &str| (name, format!("{QUERY}#[resolvers]\nimpl Query {{\n    {body}\n}}"));
    let item = |name, source: &str| (name, source.to_owned());
    vec![
        // Fields of every type that has a GraphQL type.
        object("a_box", "Box<Post>"),
        object("a_maybe_box", "Option<Box<Post>>"),
        object("a_type_in_itself", "Option<Box<Query>>"),
        object("an_arc", "std::sync::Arc<Post>"),
        object("a_list_of_maybe_objects", "Vec<Option<Post>>"),
        object("a_maybe_list_of_maybe_objects", "Option<Vec<Option<Post>>>"),
        object("a_list_of_lists_of_objects", "Vec<Vec<Post>>"),
        object("a_list_of_arcs", "Vec<std::sync::Arc<Post>>"),
        object("a_static_str", "&'static str"),
        object("a_maybe_static_str", "Option<&'static str>"),
        object("an_arc_str", "std::sync::Arc<str>"),
        object("a_boxed_str", "Box<str>"),
        object("self_in_a_field", "Vec<Self>"),
        object("everything_in_everything", "Option<std::sync::Arc<Vec<Option<Box<Vec<std::sync::Arc<Post>>>>>>>"),
        item("an_alias_of_an_option", "type Maybe = Option<Post>;\n#[derive(Object)] struct Query { x: Maybe }"),
        // The struct.
        item("a_where_clause", "#[derive(Object)] struct Query where i32: Copy { x: i32 }"),
        item("a_unit_struct", "#[derive(Object)] struct Query;"),
        item("a_unit_struct_with_a_where_clause", "#[derive(Object)] struct Query where i32: Copy;"),
        item("a_unit_struct_with_a_block", "#[derive(Object)] pub(crate) struct Query;\n#[resolvers] impl Query { fn a(&self) -> i32 { 1 } }"),
        item("a_unit_struct_of_a_macro", "macro_rules! object { ($v:vis $n:ident) => { #[derive(Object)] $v struct $n; } }\nobject!(pub Query);"),
        item("a_deprecation_without_a_reason", "#[derive(Object)] struct Query { #[graphql(deprecated)] x: i32 }"),
        item("an_underscore_in_an_escape", r#"#[derive(Object)] struct Query { #[graphql(deprecated = "\u{1_F980}")] x: i32 }"#),
        // Items that a `macro_rules!` writes, with what it was given as a visibility, a type
        // or a literal.
        item("a_visibility_of_a_macro", "macro_rules! object { ($v:vis $n:ident $f:ident) => { #[derive(Object)] $v struct $n { $v $f: i32 } } }\nobject!(pub Query x);"),
        item("no_visibility_of_a_macro", "macro_rules! object { ($v:vis $n:ident $f:ident) => { #[derive(Object)] $v struct $n { $v $f: i32 } } }\nobject!(Query x);"),
        item("a_type_of_a_macro", "macro_rules! object { ($n:ident $t:ty) => { #[derive(Object)] struct $n { x: $t } } }\nobject!(Query Option<Post>);"),
        item("a_name_of_a_macro", "macro_rules! object { ($n:ident $l:literal) => { #[derive(Object)] struct $n { #[graphql(name = $l)] x: i32 } } }\nobject!(Query \"y\");"),
        item("a_parameter_of_a_macro", &format!("{QUERY}macro_rules! block {{ ($t:ty) => {{ #[resolvers] impl Query {{ fn a(&self, n: $t) -> i32 {{ 1 }} }} }} }}\nblock!(&str);")),
        item(
            "a_sum_behind_a_reference",
            "trait Shown: Sync {}\nmacro_rules! object { ($t:ty) => { #[derive(Object)] struct Query { #[graphql(skip)] x: &'static $t, y: i32 } } }\nobject!(dyn Shown + Send);",
        ),
        // The block.
        item("a_block_before_its_type", &format!("#[resolvers] impl Query {{ fn a(&self) -> i32 {{ 1 }} }}\n{QUERY}")),
        method("a_type_in_the_block", "fn a(&self) -> i32 { struct In<T: Fn() -> i32>(T); 1 }\n    unsafe fn new() -> Query { todo!() }\n    extern \"C\" fn c() {}"),
        item(
            "self_in_a_type_with_a_raw_name",
            "#[allow(non_camel_case_types)] #[derive(Object)] struct r#type { x: i32 }\n#[resolvers] impl r#type { fn a(&self) -> Option<&Self> { None } }",
        ),
        item("a_path_to_the_type", &format!("{QUERY}#[resolvers] impl crate::Query {{ fn a(&self) -> i32 {{ 1 }} }}")),
        method("a_method_that_is_not_there", "#[cfg(any())] fn a(&self) -> i32 { 1 }\n    fn b(&self) -> i32 { 1 }"),
        method("a_constant_that_is_a_function", "const F: fn(i32) -> i32 = std::convert::identity;\n    fn a(&self) -> i32 { 1 }"),
        method(
            "a_constant_with_braces_and_a_function",
            "const F: Option<([i32; { 1 }], [fn(i32) -> i32; { 1 }])> = None;\n    const G: std::mem::ManuallyDrop<[u8; 1]> = std::mem::ManuallyDrop::new([{ 1 }; { 1 }]);\n    const H: bool = { 1 } == { fn one() -> i32 { 1 } 1 };\n    const I: usize = { 1 } + size_of::<fn(i32) -> i32>();\n    fn a(&self) -> i32 { 1 }",
        ),
        method("an_attribute_inside_the_block", "#![allow(unused)]\n    fn a(&self) -> i32 { 1 }"),
        method("a_path_in_a_pattern", "fn a(&self, self::Mark: &Mark) -> i32 { 1 }"),
        method("a_pointer_returned", "fn a(&self) -> Box<Post> { todo!() }\n    fn b(&self) -> std::sync::Arc<str> { todo!() }"),
        ("a_deprecated_method", format!("#![deny(warnings)]\n{PRELUDE}{QUERY}#[resolvers]\nimpl Query {{\n    #[deprecated]\n    fn a(&self) -> i32 {{ 1 }}\n}}")),
        // Names of the user's own that what the macros write could take for its own.
        item("a_type_named_option", "mod own { pub struct Option { pub x: i32 } }\nuse own::Option;\n#[derive(Object)] struct Query { x: std::option::Option<i32> }"),
        item(
            "constants_in_small_letters",
            "#[allow(non_upper_case_globals)] mod own { pub const ty: i32 = 1; pub static row: i32 = 1; }\nuse own::*;\n#[derive(Object)] struct Query { x: i32 }",
        ),
    ]
}

/// More programs that are Rust, with parts of types and expressions that a `macro_rules!`
/// was given.
fn accepted_in_parts() -> Vec<(&'static str, String)> {
    let method = |name, body: &str| (name, format!("{QUERY}#[resolvers]\nimpl Query {{\n    {body}\n}}"));
    vec![
        passed_on("a_reference_to_a_given_str", "fn a(&self, n: &$t) -> i32 { 1 }", "str"),
        passed_on("a_reference_to_a_given_slice", "fn a(&self, n: &$t) -> i32 { 1 }", "[i32]"),
        passed_on("an_option_of_a_given_str", "fn a(&self, n: Option<$t>) -> i32 { 1 }", "&str"),
        passed_on("a_reference_to_a_given_sum", "#[graphql(skip)] fn a(&self, n: &$t, m: &'static $t) -> &$t { m }", "dyn Shown + Send"),
        // A field of the type itself needs a `Kind` for what is in the box.
        (
            "a_field_that_is_a_given_box",
            "trait Shown: Sync {}
impl OutputType for dyn Shown + Send { type Kind = Leaf; fn ty(_: &mut SchemaBuilder) -> Type<Leaf> { INT.non_null() } }
impl OutputRef for dyn Shown + Send { fn emit_ref(&self, sink: &mut Sink) -> Flow { sink.int(1) } }
macro_rules! object { ($t:ty) => { #[derive(Object)] struct Query { x: Box<$t>, y: &'static $t, z: Option<std::sync::Arc<$t>> } } }
object!(dyn Shown + Send);"
                .to_owned(),
        ),
        method("a_shift_before_another_option", "fn a(&self, #[graphql(default = 1 << 4, name = \"m\")] n: i32) -> i32 { 1 }"),
        method("a_comparison_before_another_option", "fn a(&self, #[graphql(default = 1 < 4, name = \"m\")] n: bool) -> i32 { 1 }"),
        method("brackets_before_another_option", "fn a(&self, #[graphql(default = Vec::<i32>::new(), name = \"m\")] n: &[i32], #[graphql(default = <i32 as Default>::default(), name = \"k\")] k: i32) -> i32 { 1 }"),
        (
            "commas_in_brackets_before_another_option",
            format!("{QUERY}struct Of<A, B>(A, B); impl Of<i32, i32> {{ const ONE: i32 = 1; }} fn one<A, B>() -> i32 {{ 1 }}
#[resolvers] impl Query {{ fn a(&self, #[graphql(default = one::<i32, Of<i32, i32>>(), name = \"m\")] n: i32, #[graphql(default = <Of<i32, i32>>::ONE, name = \"k\")] k: i32) -> i32 {{ 1 }} }}"),
        ),
        method("a_constant_of_self_as_a_default", "const N: i32 = 1;\n    fn a(&self, #[graphql(default = Self::N)] n: i32) -> i32 { 1 }"),
        // The method is registered as it is, and has the parameters that are there.
        method("a_context_value_under_a_condition", "fn a(&self, #[cfg(any())] no: &NoSuchType, #[cfg(all())] mark: &Mark) -> i32 { 1 }"),
        // One that is no field may have any parameter under a condition.
        method("a_skipped_method_with_a_condition", "#[graphql(skip)] fn a(&self, #[cfg(any())] n: i32, m: i32) -> i32 { 1 }"),
        // What is no field anyway may say so.
        method(
            "skipped_functions",
            "#[graphql(skip)] fn a() -> i32 { 1 }\n    #[graphql(skip)] fn b(&mut self) {}\n    #[graphql(skip)] fn c(self) {}\n    #[graphql(skip)] fn d(all: Vec<&Self>) {}\n    #[graphql(skip)] async fn e(all: Vec<&mut Self>) {}\n    #[graphql(skip)] async fn f(all: Vec<&Self>) -> i32 { 1 }",
        ),
        method("all_arguments_of_a_skipped_method", "#[graphql(skip)] fn a(&self, #[cfg(any())] no: Args<NoSuchType>, #[cfg(all())] args: Args<ArgumentSet>) -> i32 { 1 }"),
        method("all_arguments_of_a_function", "fn a(#[cfg(any())] no: Args<NoSuchType>, #[cfg(all())] args: Args<ArgumentSet>) -> i32 { 1 }"),
        denied(
            "directives_everywhere",
            "fn key() -> Directive { Directive::new(\"key\") }
#[derive(Object)] #[graphql(directives = [key()])] struct Page<T: ObjectType> { #[graphql(directives = [key()])] of: T, #[graphql(directives = [])] x: i32 }
#[resolvers] impl<T: ObjectType> Page<T> {
    #[graphql(directives = [key()])] fn a(&self, #[graphql(directives = [key()])] color: Color, #[graphql(directives = [])] filter: Filter) -> i32 { 1 }
    #[graphql(directives = (0..2).map(|_| key()))] async fn b(all: Vec<&Self>, args: Args<'_, Given>) -> Vec<i32> { vec![1; all.len()] }
}
#[derive(Enum, Clone)] #[graphql(directives = [key()])] enum Color { #[graphql(directives = [key()], deprecated)] Red, #[graphql(directives = [])] Blue }
#[derive(InputObject, Clone)] #[graphql(directives = [key()])] struct Filter { #[graphql(directives = [key()], default = 1)] x: i32, #[graphql(directives = [])] y: i32 }
#[derive(Arguments)] struct Given { #[graphql(directives = [key()], default = 1)] x: i32, #[graphql(directives = [])] y: i32 }
#[derive(Union)] #[graphql(directives = [key()])] enum Found<'a> { Post(&'a Post) }
#[derive(Interface)] #[graphql(directives = [key()], fields = [\"title\"])] enum Node<'a> { Post(&'a Post) }
fn rest(found: Found<'_>, node: Node<'_>) { Schema::builder().register::<Page<Post>>(); }",
        ),
        // Lints of what a macro writes, and of what it gives back, are not the user's.
        denied("a_deprecated_type", "#[deprecated] #[derive(Object)] struct Old { x: i32, #[deprecated] y: i32 }\n#[resolvers] #[allow(deprecated)] impl Old { fn a(&self, n: i32) -> i32 { n } }"),
        // That a future is `Send` is asked for in a function that nothing calls.
        denied(
            "methods_that_are_async",
            &format!("{QUERY}#[resolvers] impl Query {{
    async fn a(&self) -> i32 {{ 1 }}
    async fn b(&self, n: i32, mark: &Mark, text: &str, numbers: &[i32]) -> i32 {{ n }}
    async fn c<'a>(&self, n: i32, mark: &'a Mark) -> Option<&'a str> {{ None }}
    async fn d(all: Vec<&Self>, mark: &Mark) -> Vec<i32> {{ vec![1; all.len()] }}
    async fn e(all: Vec<&Self>, n: Option<&str>, mark: &Mark) -> Vec<i32> {{ vec![1; all.len()] }}
    async fn f<'p, 'c>(all: Vec<&'p Self>, n: i32, mark: &'c Mark) -> Vec<(Option<&'p str>)> {{ vec![None; all.len()] }}
    #[deprecated] async fn g(&self) -> i32 {{ 1 }}
    #[deprecated] async fn h(all: Vec<&Self>, n: i32) -> Vec<i32> {{ vec![n; all.len()] }}
    async fn i(&self, args: Args<'_, ArgumentSet>, cx: FieldCx<'_>) -> i32 {{ 1 }}
    async fn r#type(&self, r#in: i32) -> i32 {{ r#in }}
}}").replace("(Option<&'p str>)", "Option<&'p str>"),
        ),
        denied("a_given_sum_in_a_field", "trait Shown: Sync {}\nmacro_rules! object { ($t:ty) => { #[derive(Object)] struct Query { #[graphql(skip)] x: Box<$t>, y: i32 } } }\nobject!(dyn Shown + Send);"),
        denied("a_given_sum_in_brackets", &passed_on("", "#[graphql(skip)] fn a(&self, n: Box<$t>) -> i32 { 1 }", "dyn Shown + Send").1),
        (
            "an_expression_in_a_type",
            format!("{QUERY}macro_rules! block {{ ($e:expr) => {{ #[resolvers] impl Query {{ #[graphql(skip)] fn a(&self, n: [u8; 2 * $e]) {{}} }} }} }}\nblock!(3 - 1);\nconst A: fn(&Query, [u8; 4]) = Query::a;"),
        ),
    ]
}

/// What the programs with rules share.
const RULES: &str = "struct Viewer { id: i32 } impl Resource for Viewer {}
fn staff(viewer: &Viewer) -> Result<(), &'static str> { Ok(()) }
fn own(post: &Post, viewer: &Viewer) -> bool { true }
";

/// Rules everywhere, with no warning of anything.
fn accepted_rules() -> Vec<(&'static str, String)> {
    vec![
        denied(
            "rules_everywhere",
            &format!(
                "{RULES}#[derive(Object)] #[graphql(rule = staff)] struct Page<T: ObjectType> {{ #[graphql(rule = staff)] of: T, #[graphql(rule = [staff, Self::is_open])] x: i32 }}
impl<T: ObjectType> Page<T> {{ fn is_open(&self) -> bool {{ self.x > 0 }} }}
#[resolvers] impl<T: ObjectType> Page<T> {{
    #[graphql(rule = Self::is_open)] fn a(&self, n: i32) -> i32 {{ 1 }}
    #[graphql(rule = [staff, Page::<T>::is_open,])] async fn b(all: Vec<&Self>, args: Args<'_, ArgumentSet>) -> Vec<i32> {{ vec![1; all.len()] }}
    #[deprecated] #[graphql(rule = |page: &Page<T>, viewer: &Viewer| page.x == viewer.id)] fn c(&self) -> i32 {{ 1 }}
}}
#[derive(Interface)] #[graphql(rule = [staff, |viewer: &Viewer| viewer.id > 0], fields = [\"title\"])] enum Node<'a> {{ Post(&'a Post) }}
fn rest(node: Node<'_>) {{ Schema::builder().register::<Page<Post>>(); }}"
            ),
        ),
        // Whatever the compiler would say of it elsewhere.
        denied(
            "a_deprecated_rule",
            &format!(
                "{RULES}#[deprecated] fn old(viewer: &Viewer) -> bool {{ true }}\n#[allow(deprecated)] mod of {{ use super::*; #[derive(Object)] pub struct Query {{ #[graphql(rule = old)] x: i32 }} }}\nfn rest(query: of::Query) {{}}"
            ),
        ),
        (
            "rules_for_a_builder",
            format!(
                "{RULES}fn build(b: &mut SchemaBuilder, post: Type<manifold::Object<Post>>, node: Type<Member>) {{
    b.rule(post, own).rule(post, staff).rule(node, staff).directive(\"a\", staff).directive_on(post, \"b\", own).directive_on(post, \"c\", staff);
}}
fn of<P, Form>(field: FieldBuilder<'_, P>, rule: impl Rule<P, Form>) {{ field.rule(rule); }}"
            ),
        ),
    ]
}

/// Types with parameters that are Rust, and cannot be tried in a file with other tests.
fn accepted_parameters() -> Vec<(&'static str, String)> {
    let item = |name, source: &str| (name, source.to_owned());
    vec![
        // Names of the user's own that what the macros write could take for its own.
        denied(
            "parameters_named_as_types_of_the_language",
            "#[derive(Object)] struct Page<String: ObjectType, Option: ObjectType, Vec: ObjectType, Result: ObjectType> { a: String, b: std::option::Option<Option>, c: std::vec::Vec<Vec>, d: Result }
#[resolvers] impl<String: ObjectType, Option: ObjectType, Vec: ObjectType, Result: ObjectType> Page<String, Option, Vec, Result> {
    fn e(&self, text: &str, numbers: &[i32]) -> &String { &self.a }
    async fn f(&self, n: i32) -> std::option::Option<&Vec> { self.c.first() }
}
#[derive(Object)] struct Query { x: Page<Post, Post, Post, Post> }",
        ),
        item(
            "parameters_named_as_the_traits",
            "#[derive(manifold::Object)] struct Page<Object: manifold::ObjectType, OutputType: manifold::ObjectType> { a: Object, b: OutputType }
#[resolvers] impl<Object: manifold::ObjectType, OutputType: manifold::ObjectType> Page<Object, OutputType> { fn c(&self, n: i32) -> &Object { &self.a } }",
        ),
        // Lints of what a macro writes are not the user's.
        denied(
            "a_deprecated_type_with_parameters",
            "#[deprecated] #[derive(Object)] struct Page<T: ObjectType> { #[deprecated] items: Vec<T> }
#[resolvers] #[allow(deprecated)] impl<T: ObjectType> Page<T> { #[deprecated] fn a(&self, n: i32) -> Option<&T> { self.items.first() } async fn b(all: Vec<&Self>) -> Vec<i32> { vec![] } }",
        ),
        // Everything that can stand in angle brackets and after `where`.
        denied(
            "bounds_of_every_form",
            "use std::{fmt::Debug, marker::PhantomData};
trait Of<A, const N: usize> { type It; }
#[derive(Object)] #[graphql(name = \"{T}Page\")]
struct Page<T: ObjectType + ?Sized + for<'a> Of<&'a [i32; 2], { 1 + 1 }, It = Vec<Option<i32>>>, F: 'static + Send + Sync + Fn(&T) -> Vec<Vec<i32>> = fn(&T) -> Vec<Vec<i32>>, const N: usize = { 1 + 1 }, const C: char = '>'>
where F: Clone, for<'a> &'a T: Send, [T; N]: Send, fn(T) -> Vec<T>: Copy, <T as Of<&'static [i32; 2], 2>>::It: Debug,
{ #[graphql(skip)] of: PhantomData<(T, F)>, x: i32 }
#[resolvers]
impl<T: ObjectType + ?Sized + for<'a> Of<&'a [i32; 2], { 1 + 1 }, It = Vec<Option<i32>>>, F: 'static + Send + Sync + Fn(&T) -> Vec<Vec<i32>>, const N: usize, const C: char> Page<T, F, N, C>
where F: Clone, for<'a> &'a T: Send, [T; N]: Send, fn(T) -> Vec<T>: Copy, <T as Of<&'static [i32; 2], 2>>::It: Debug,
{ fn a(&self, n: i32) -> i32 { n } async fn b(all: Vec<&Page<T, F, N, C>>, n: i32) -> Vec<i32> { vec![n; all.len()] } }",
        ),
        item("a_type_that_two_structs_have_as_a_parameter", "#[derive(Object)] struct A<T: ObjectType> { b: Option<Box<B<T>>> }\n#[derive(Object)] struct B<T: ObjectType> { a: Option<Box<A<T>>>, t: T }\n#[derive(Object)] struct Query { a: A<Post> }"),
        // A parameter of which something is said after `where` alone, or only through a type that
        // it is in.
        denied(
            "bounds_after_where_alone",
            "trait Kept: Send + Sync + 'static {} impl<T: ObjectType> Kept for Vec<T> {}
#[derive(Object)] struct Page<T> where T: ObjectType { items: Vec<T> }
#[derive(Object)] #[graphql(name = \"Shelf\")] struct Shelf<T> where Vec<T>: Kept { #[graphql(skip)] items: Vec<T>, x: i32 }
#[resolvers] impl<T: 'static> Shelf<T> where Vec<T>: Kept { fn a(&self, n: i32) -> i32 { n } }
#[derive(Object)] struct Query { x: Page<Post>, y: Shelf<Post> }",
        ),
        // A batch is one with a comma after the last parameter too. What takes other objects may
        // be there as no field: marked so if it is `async`.
        denied(
            "functions_of_other_pages",
            &format!("{}#[resolvers] impl<T: ObjectType> Page<T> {{
    async fn a(all: Vec<&Page<T,>>) -> Vec<i32> {{ vec![1; all.len()] }}
    #[graphql(skip)] async fn b(all: Vec<&Page<Post>>) -> i32 {{ 1 }}
    fn c(all: Vec<&Page<Post>>) -> i32 {{ 1 }}
    async fn d(all: Vec<Page<Post>>, page: &Page<Post>) -> i32 {{ 1 }}
}}", PAGE.replace(HERE, "")),
        ),
        item("a_bound_of_a_trait_that_asks_for_an_object", "trait Entity: ObjectType + Clone {}\n#[derive(Object)] struct Page<T: Entity> { items: Vec<T> }\n#[resolvers] impl<T: Entity> Page<T> { fn a(&self) -> Option<T> { self.items.first().cloned() } }"),
    ]
}

/// A block that a `macro_rules!` writes with the type `$t`.
fn passed_on(name: &'static str, body: &str, given: &str) -> (&'static str, String) {
    (name, format!("{QUERY}trait Shown {{}}\nmacro_rules! block {{ ($t:ty) => {{ #[resolvers] impl Query {{ {body} }} }} }}\nblock!({given});"))
}

/// A program that may have no warning, but for what is not used.
fn denied(name: &'static str, source: &str) -> (&'static str, String) {
    (name, format!("#![deny(warnings)]\n{PRELUDE}{source}"))
}

/// The directory that generated crates are written to.
fn directory(name: &str) -> PathBuf {
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/derive");
    std::fs::create_dir_all(target.join(name).join("src")).unwrap();
    target.canonicalize().unwrap().join(name)
}

/// The manifest of a crate that has `manifold` and nothing else, and is a workspace itself.
fn manifest(name: &str) -> String {
    let manifold = env!("CARGO_MANIFEST_DIR");
    format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobins = false\n\n[dependencies]\nmanifold = {{ path = {manifold:?} }}\n\n[workspace]\n")
}

/// `cargo` for the crate in `at`, which finds the versions of the repository's own lock file
/// and downloads nothing. `None`, with a word about it, if there is no `cargo` to run.
fn cargo(at: &Path) -> Option<Command> {
    let program = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    if Command::new(&program).arg("--version").output().is_err() {
        eprintln!("skipped: there is no `cargo` to check the generated programs with");
        return None;
    }
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock"), at.join("Cargo.lock")).unwrap();
    let mut command = Command::new(program);
    command.arg("check").args(["--offline", "--color", "never"]).current_dir(at).env("CARGO_TARGET_DIR", at.parent().unwrap().join("target"));
    // What a run of the tests is told by its own `cargo`, or by the user, is not for these.
    for name in ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        command.env_remove(name);
    }
    Some(command)
}

/// Checks each program, and returns the errors of each, one a line: `line:column: message`.
fn check(crate_name: &str, programs: &[(&str, String)]) -> Option<Vec<Vec<String>>> {
    let at = directory(crate_name);
    let mut toml = manifest(crate_name);
    for (name, source) in programs {
        writeln!(toml, "[[bin]]\nname = \"{name}\"\npath = \"src/{name}.rs\"").unwrap();
        std::fs::write(at.join(format!("src/{name}.rs")), source).unwrap();
    }
    std::fs::write(at.join("Cargo.toml"), toml).unwrap();
    let output = cargo(&at)?.args(["--bins", "--keep-going", "--message-format=short"]).output().unwrap();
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

/// The line and the column of what follows each [`HERE`].
fn places(source: &str) -> Vec<String> {
    let place = |(at, _): (usize, &str)| {
        let before = &source[..at + HERE.len()];
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|c| *c != '\n').count() + 1;
        format!("{line}:{column}: ")
    };
    source.match_indices(HERE).map(place).collect()
}

/// Checks that each program has the errors that its case says, and no others.
#[track_caller]
fn check_refused(crate_name: &str, cases: Vec<Refused>) {
    let programs: Vec<_> = cases.iter().map(|case| (case.name, format!("{PRELUDE}{}", case.source))).collect();
    let Some(found) = check(crate_name, &programs) else { return };
    let mut wrong = String::new();
    for ((case, (_, source)), errors) in cases.iter().zip(&programs).zip(&found) {
        let places = places(source);
        assert_eq!(places.len(), case.says.len(), "`{}` has a place for each thing it says", case.name);
        let expected: Vec<_> = places.iter().zip(&case.says).collect();
        let is_there = |(at, says): &(&String, &&str)| errors.iter().any(|error| error.starts_with(*at) && error.contains(**says));
        if !expected.iter().all(is_there) || !case.and_more && errors.len() != expected.len() {
            writeln!(wrong, "{}: expected {expected:#?}, found {errors:#?}", case.name).unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

/// Checks that each program compiles.
#[track_caller]
fn check_accepted(crate_name: &str, programs: Vec<(&'static str, String)>) {
    let programs: Vec<_> = programs.into_iter().map(|(name, source)| (name, if source.contains(PRELUDE) { source } else { format!("{PRELUDE}{source}") })).collect();
    let Some(found) = check(crate_name, &programs) else { return };
    let mut wrong = String::new();
    for ((name, _), errors) in programs.iter().zip(&found) {
        if let Some(first) = errors.first() {
            writeln!(wrong, "{name}: {first}").unwrap();
        }
    }
    assert!(wrong.is_empty(), "\n{wrong}");
}

#[test]
fn what_does_not_compile_says_why_and_where() {
    check_refused("refused", refused());
}

#[test]
fn every_mistake_of_a_block_is_said_and_nothing_else() {
    check_refused("refused_together", refused_together());
}

#[test]
fn what_opens_no_subscription_says_so_and_where() {
    check_refused("refused_subscriptions", refused_subscriptions());
}

#[test]
fn what_is_wrong_with_parameters_says_so_and_where() {
    check_refused("refused_parameters", refused_parameters());
}

/// A block that no type can have, for a bound that is wrong whatever the parameter is, is an
/// error as well, and not fields that are missing from the schema.
#[test]
fn a_block_that_no_type_has_is_an_error() {
    let of_block = |name, block: &str, says| by_the_compiler(item(name, &format!("trait Is {{}} struct Of<T>(T);\n{PAGE}#[resolvers] {block}"), says));
    check_refused(
        "refused_blocks_of_no_type",
        vec![
            of_block("a_bound_of_the_type", "impl<T: ObjectType> Page<T> where Self: Clone { fn a(&self) -> i32 { 1 } }", "the trait bound `Page<T>: Clone` is not satisfied"),
            of_block("a_bound_of_the_type_by_its_name", "impl<T: ObjectType> Page<T> where Page<T>: Is { fn a(&self) -> i32 { 1 } }", "the trait bound `Page<T>: Is` is not satisfied"),
            of_block("a_bound_of_another_type", "impl<T: ObjectType> Page<T> where Of<T>: Is { fn a(&self) -> i32 { 1 } }", "the trait bound `Of<T>: Is` is not satisfied"),
        ],
    );
}

#[test]
fn directives_that_do_not_compile_say_why_and_where() {
    check_refused("refused_directives", refused_directives());
}

#[test]
fn rules_that_do_not_compile_say_why_and_where() {
    check_refused("refused_rules", refused_rules());
}

#[test]
fn rules_that_are_rust_compile() {
    check_accepted("accepted_rules", accepted_rules());
}

/// The comma in what a closure says that it returns is not one between options.
#[test]
fn a_closure_that_says_what_it_returns_compiles() {
    check_accepted(
        "accepted_closures",
        vec![
            denied(
                "a_rule_that_returns_a_result",
                &format!("{RULES}#[derive(Object)] pub struct Query {{ #[graphql(rule = |viewer: &Viewer| -> Result<(), String> {{ Ok(()) }})] pub x: i32 }}"),
            ),
            denied(
                "a_list_of_rules_that_return_results",
                &format!(
                    "{RULES}#[derive(Object)] pub struct Query {{ #[graphql(rule = [|query: &Query, viewer: &Viewer| -> Result<bool, String> {{ Ok(true) }}, staff], name = \"y\")] pub x: i32 }}"
                ),
            ),
        ],
    );
}

#[test]
fn parameters_that_are_rust_compile() {
    check_accepted("accepted_parameters", accepted_parameters());
}

/// The same bound on the struct and on its block, where only what is said of a list says that
/// what is in it borrows nothing.
#[test]
fn a_block_bounded_through_another_type_compiles() {
    let source = "trait Kept: Send + Sync + 'static {}
#[derive(Object)] #[graphql(name = \"Shelf\")] struct Shelf<T> where Vec<T>: Kept { #[graphql(skip)] items: Vec<T>, x: i32 }
#[resolvers] impl<T> Shelf<T> where Vec<T>: Kept { fn a(&self) -> i32 { 1 } }";
    check_accepted("accepted_bounds_of_others", vec![("a_block_bounded_through_a_list", source.to_owned())]);
}

/// `Self` in a bound in the angle brackets, which is a bound like any other.
#[test]
fn self_in_a_bound_compiles() {
    let item = |name, source: &str| (name, format!("trait Of<P> {{}}\n{source}"));
    check_accepted(
        "accepted_self_in_bounds",
        vec![
            item("self_in_a_bound_of_a_struct", "#[derive(Object)] struct Page<T: ObjectType + Of<Self>> { items: Vec<T> }"),
            item(
                "self_in_a_bound_of_a_block",
                "#[derive(Object)] struct Page<T: ObjectType + Of<Page<T>>> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType + Of<Self>> Page<T> { fn a(&self, n: i32) -> i32 { n } }",
            ),
        ],
    );
}

/// A constant with the name of a type that is there: a parameter all the same.
#[test]
fn a_constant_named_as_a_type_compiles() {
    let source = "struct N;\n#[derive(Object)] struct Page<T: ObjectType, const N: usize> { items: Vec<T>, me: Option<Box<Self>> }
#[resolvers] impl<T: ObjectType, const N: usize> Page<T, { N }> { fn a(&self, n: i32) -> Option<&Self> { None } async fn b(all: Vec<&Self>, n: i32) -> Vec<i32> { vec![n; all.len()] } }";
    check_accepted("accepted_constants", vec![denied("a_constant_named_as_a_type", source)]);
}

/// Braces after `where` that are an expression in angle brackets, and not the item's.
#[test]
fn braces_in_a_where_compile() {
    let item = |name, source: &str| (name, format!("trait Is {{}} struct Of<const N: usize>; impl<const N: usize> Is for Of<N> {{}}\n{source}"));
    check_accepted(
        "accepted_braces_in_bounds",
        vec![
            item("braces_in_a_bound_of_a_struct", "#[derive(Object)] struct Page<T: ObjectType, const N: usize> where Of<{ N }>: Is { items: Vec<T> }"),
            item(
                "braces_in_a_bound_of_a_block",
                "#[derive(Object)] struct Page<T: ObjectType, const N: usize> { items: Vec<T> }\n#[resolvers] impl<T: ObjectType, const N: usize> Page<T, N> where Of<{ N }>: Is { fn a(&self) -> i32 { 1 } }",
            ),
        ],
    );
}

#[test]
fn what_is_rust_compiles() {
    check_accepted("accepted", accepted());
}

#[test]
fn what_is_rust_in_parts_compiles() {
    check_accepted("accepted_in_parts", accepted_in_parts());
}

#[test]
fn leaves_and_inputs_that_do_not_compile_say_why_and_where() {
    check_refused("refused_leaves_and_inputs", refused_leaves_and_inputs());
}

#[test]
fn leaves_and_inputs_that_are_rust_compile() {
    check_accepted("accepted_leaves_and_inputs", accepted_leaves_and_inputs());
}

/// The examples in the readme of `manifold-macros`, as they are written there.
#[test]
fn the_examples_of_the_readme_compile() {
    let readme = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../manifold-macros/README.md")).unwrap();
    let examples = readme.split("```rust\n").skip(1).map(|rest| rest.split("```").next().unwrap());
    let programs: Vec<_> = ["object", "methods", "subscriptions", "parameters", "leaves_and_inputs", "unions", "directives"]
        .into_iter()
        .zip(examples.map(|example| format!("#![allow(dead_code)]\n{example}\nfn main() {{}}\n")))
        .collect();
    assert_eq!((programs.len(), readme.matches("```rust\n").count()), (7, 7));
    let Some(found) = check("readme", &programs) else { return };
    assert_eq!(found, [[""; 0]; 7]);
}

/// Reports how long a crate of many derived types takes to check. The time is the machine's,
/// so nothing is asserted of it: run this before and after a change, and compare.
///
/// `cargo test -p manifold --test derive_errors -- --ignored --nocapture`
#[test]
#[ignore = "it measures time, for someone to look at"]
fn what_many_types_cost_to_check() {
    const TYPES: usize = 300;
    let at = directory("many");
    let mut source = String::from("#![allow(dead_code)]\nuse manifold::*;\nfn main() { Schema::builder().register::<Type0>(); }\n");
    for n in 0..TYPES {
        // Types refer to others in groups of ten: the compiler follows what a type owns.
        let next = if n % 10 == 9 { "title: String".to_owned() } else { format!("next: Vec<Type{}>", n + 1) };
        writeln!(
            source,
            "/// A type.
#[derive(Object)] pub struct Type{n} {{ id: Id, name: String, size: i32, score: Option<f64>, tags: Vec<String>, {next} }}
#[resolvers] impl Type{n} {{
    /// A method.
    fn double(&self) -> i32 {{ self.size * 2 }}
    fn scaled(&self, by: i32, #[graphql(default = 1)] plus: i32) -> i32 {{ self.size * by + plus }}
    async fn greeting(&self, word: &str) -> String {{ format!(\"{{word}} {{}}\", self.name) }}
}}"
        )
        .unwrap();
    }
    std::fs::write(at.join("Cargo.toml"), format!("{}[[bin]]\nname = \"many\"\npath = \"src/main.rs\"\n", manifest("many"))).unwrap();
    std::fs::write(at.join("src/main.rs"), "fn main() {}").unwrap();
    let Some(mut first) = cargo(&at) else { return };
    assert!(first.status().unwrap().success(), "the dependencies are built before anything is timed");

    std::fs::write(at.join("src/main.rs"), source).unwrap();
    let start = Instant::now();
    let status = cargo(&at).unwrap().status().unwrap();
    let took = start.elapsed();
    assert!(status.success());
    eprintln!("{TYPES} types with {} fields: `cargo check` took {took:.2?}, {:.2?} for a type", TYPES * 9, took / TYPES as u32);
}
