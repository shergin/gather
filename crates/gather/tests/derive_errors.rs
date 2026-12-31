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
use gather::*;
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

const NO_STRUCT: &str = "`Object` is derived for a struct with named fields";
const NO_BLOCK: &str = "`resolvers` is for an `impl` block of a type: `impl User { .. }`";

fn refused() -> Vec<Refused> {
    vec![
        // The item that `Object` is derived for.
        item("an_enum", "#[derive(Object)] /*^*/enum Query { A }", NO_STRUCT),
        item("a_union", "#[derive(Object)] /*^*/union Query { a: i32 }", NO_STRUCT),
        item("a_tuple_struct", "#[derive(Object)] struct Query/*^*/(i32);", NO_STRUCT),
        item("a_unit_struct", "#[derive(Object)] struct Query/*^*/;", NO_STRUCT),
        item("a_generic_struct", "#[derive(Object)] struct Query/*^*/<T> { x: T }", "`Object` is not derived for a struct with parameters: an object type is one Rust type"),
        item("a_struct_with_a_lifetime", "#[derive(Object)] struct Query/*^*/<'a> { x: &'a str }", "`Object` is not derived for a struct with parameters"),
        // Options.
        item("an_unknown_option", "#[derive(Object)] struct Query { #[graphql(/*^*/skipped)] x: i32 }", "`skipped` is not an option here: there is `name`, `skip`, `deprecated`"),
        item("an_unknown_option_of_a_type", "#[derive(Object)] #[graphql(/*^*/skip)] struct Query { x: i32 }", "`skip` is not an option here: there is `name`"),
        item("the_option_that_a_block_needed", "#[derive(Object)] #[graphql(/*^*/resolvers)] struct Query { x: i32 }", "`resolvers` is not an option here: there is `name`"),
        item("a_name_said_twice", "#[derive(Object)] struct Query { #[graphql(name = \"a\")] #[graphql(/*^*/name = \"b\")] x: i32 }", "`name` is said twice"),
        item("a_skip_with_a_value", "#[derive(Object)] struct Query { #[graphql(/*^*/skip = \"no\")] x: i32 }", "`skip` is given nothing: `#[graphql(skip)]`"),
        item("a_deprecation_for_a_number", "#[derive(Object)] struct Query { #[graphql(/*^*/deprecated = 1)] x: i32 }", "`deprecated` is given a string"),
        item("a_name_without_a_value", "#[derive(Object)] struct Query { #[graphql(/*^*/name)] x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_a_number", "#[derive(Object)] struct Query { #[graphql(/*^*/name = 1)] x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_a_byte_string", "#[derive(Object)] #[graphql(/*^*/name = b\"q\")] struct Query { x: i32 }", "`name` is given a string: `name = \"...\"`"),
        item("a_name_that_is_left_out", "#[derive(Object)] struct Query { #[graphql(/*^*/name = )] x: i32 }", "`name` is given nothing after its `=`"),
        item("an_option_that_is_no_name", "#[derive(Object)] struct Query { #[graphql(/*^*/\"skip\")] x: i32 }", "the name of an option is expected here"),
        item("options_without_a_comma", "#[derive(Object)] struct Query { #[graphql(skip /*^*/name = \"y\")] x: i32 }", "a comma is expected between options"),
        item("options_without_parentheses", "#[derive(Object)] struct Query { #/*^*/[graphql] x: i32 }", "`graphql` is written with what it says in parentheses: `#[graphql(skip)]`"),
        item("options_after_an_equals_sign", "#[derive(Object)] struct Query { #/*^*/[graphql = \"skip\"] x: i32 }", "`graphql` is written with what it says in parentheses"),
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
        item("a_generic_block", &format!("{QUERY}#[resolvers] impl/*^*/<'a> Query {{}}"), "`resolvers` is not for an `impl` block with parameters: an object type is one Rust type"),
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
        block("an_unknown_option_of_a_method", "#[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 }", "`costs` is not an option here: there is `name`, `skip`, `deprecated`, `cost`"),
        block("a_cost_without_a_value", "#[graphql(/*^*/cost)] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block("a_cost_that_is_a_string", "#[graphql(/*^*/cost = \"1\")] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block("a_cost_below_zero", "#[graphql(/*^*/cost = -1)] async fn a(&self) -> i32 { 1 }", "`cost` is given a number: `cost = 1`"),
        block(
            "a_lifetime_and_named_arguments",
            "fn /*^*/a<'a>(&'a self, n: i32) -> &'a str { \"\" }",
            "a method with parameters of its own in angle brackets cannot also take arguments by name yet: take them as one value, `Args<A>`",
        ),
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
        block("an_unknown_option_of_a_parameter", "fn a(&self, #[graphql(/*^*/skip)] n: i32) -> i32 { 1 }", "`skip` is not an option here: there is `name`, `default`"),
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
        // Options where there is no field.
        block("an_option_of_a_function", "#[graphql(/*^*/name = \"b\")] fn a() -> i32 { 1 }", "`name` is said of a field, and a function that does not take `&self` is none"),
        block("an_option_of_a_method_that_changes", "#[graphql(skip, /*^*/cost = 1)] fn a(&mut self) {}", "`cost` is said of a field, and a function that does not take `&self` is none"),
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
impl ObjectType for Hand { const NAME: &'static str = \"Hand\"; fn fields(schema: &mut SchemaBuilder, this: Type<gather::Object<Self>>) { Hand::resolvers(schema, this) } }
#[resolvers] impl Hand { #[graphql(/*^*/costs = 1)] fn a(&self) -> i32 { 1 } }",
            COSTS,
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
        method("all_arguments_of_a_skipped_method", "#[graphql(skip)] fn a(&self, #[cfg(any())] no: Args<NoSuchType>, #[cfg(all())] args: Args<ArgumentSet>) -> i32 { 1 }"),
        method("all_arguments_of_a_function", "fn a(#[cfg(any())] no: Args<NoSuchType>, #[cfg(all())] args: Args<ArgumentSet>) -> i32 { 1 }"),
        // Lints of what a macro writes, and of what it gives back, are not the user's.
        denied("a_deprecated_type", "#[deprecated] #[derive(Object)] struct Old { x: i32, #[deprecated] y: i32 }\n#[resolvers] #[allow(deprecated)] impl Old { fn a(&self, n: i32) -> i32 { n } }"),
        denied("a_given_sum_in_a_field", "trait Shown: Sync {}\nmacro_rules! object { ($t:ty) => { #[derive(Object)] struct Query { #[graphql(skip)] x: Box<$t>, y: i32 } } }\nobject!(dyn Shown + Send);"),
        denied("a_given_sum_in_brackets", &passed_on("", "#[graphql(skip)] fn a(&self, n: Box<$t>) -> i32 { 1 }", "dyn Shown + Send").1),
        (
            "an_expression_in_a_type",
            format!("{QUERY}macro_rules! block {{ ($e:expr) => {{ #[resolvers] impl Query {{ #[graphql(skip)] fn a(&self, n: [u8; 2 * $e]) {{}} }} }} }}\nblock!(3 - 1);\nconst A: fn(&Query, [u8; 4]) = Query::a;"),
        ),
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

/// The manifest of a crate that has `gather` and nothing else, and is a workspace itself.
fn manifest(name: &str) -> String {
    let gather = env!("CARGO_MANIFEST_DIR");
    format!("[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobins = false\n\n[dependencies]\ngather = {{ path = {gather:?} }}\n\n[workspace]\n")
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
    command.arg("check").arg("--offline").current_dir(at).env("CARGO_TARGET_DIR", at.parent().unwrap().join("target"));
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
fn what_is_rust_compiles() {
    check_accepted("accepted", accepted());
}

#[test]
fn what_is_rust_in_parts_compiles() {
    check_accepted("accepted_in_parts", accepted_in_parts());
}

/// Reports how long a crate of many derived types takes to check. The time is the machine's,
/// so nothing is asserted of it: run this before and after a change, and compare.
///
/// `cargo test -p gather --test derive_errors -- --ignored --nocapture`
#[test]
#[ignore = "it measures time, for someone to look at"]
fn what_many_types_cost_to_check() {
    const TYPES: usize = 300;
    let at = directory("many");
    let mut source = String::from("#![allow(dead_code)]\nuse gather::*;\nfn main() { Schema::builder().register::<Type0>(); }\n");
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
